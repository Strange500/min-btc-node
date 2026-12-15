use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use primitives::network::Network;

use crate::network::jobs::{JobResult, NetworkJob, PeerMessage, WorkerCommand};
use crate::network::packet::{MAX_PAYLOAD_BYTES, Packet};
use crate::network::protocol::MessageCommand;

pub async fn run_worker(
    mut stream: TcpStream,
    network: Network,
    peer_id: usize,
    target_peer: SocketAddr,
    manager_tx: UnboundedSender<PeerMessage>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (worker_tx, mut worker_rx) = unbounded_channel();

    // Initial Handshake: Send Version
    let version_message =
        MessageCommand::Version(primitives::messages::VersionMessage::new(network.clone()));
    let version_packet = version_message.encode()?;
    stream
        .write_all(&version_packet.encode(network.clone()))
        .await?;

    let mut buffer = [0u8; 4096];
    let mut pending_bytes = Vec::new();

    let mut current_job: Option<NetworkJob> = None;

    loop {
        tokio::select! {
            n_res = stream.read(&mut buffer) => {
                let n = match n_res {
                    Ok(0) => break, // Connection closed
                    Ok(n) => n,
                    Err(e) => return Err(e.into()),
                };

                pending_bytes.extend_from_slice(&buffer[..n]);

                while let Some((packet, consumed)) = Packet::parse(&pending_bytes, network.clone()) {
                    pending_bytes.drain(0..consumed);

                    if let Some(message) = MessageCommand::from_packet(&packet) {
                        match message {
                            MessageCommand::Version(v) => {
                                let target_height = v.start_height.max(0) as u32;
                                let _ = manager_tx.send(PeerMessage::Connected {
                                    peer_id,
                                    address: target_peer.to_string(),
                                    target_height,
                                    services: v.services,
                                    worker_tx: worker_tx.clone(),
                                });
                                let verack = MessageCommand::Verack;
                                stream.write_all(&verack.encode()?.encode(network.clone())).await?;
                            }
                            MessageCommand::Ping(nonce) => {
                                let pong = MessageCommand::Pong(nonce);
                                stream.write_all(&pong.encode()?.encode(network.clone())).await?;
                            }
                            MessageCommand::Header(msg) => {
                                if let Some(NetworkJob::FetchHeaders { .. }) = current_job {
                                    current_job = None;
                                    let headers = msg.headers;
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id,
                                        result: JobResult::HeadersFetched { headers },
                                    });
                                }
                            }
                            MessageCommand::Block(msg) => {
                                if let Some(NetworkJob::FetchBlock { .. }) = current_job {
                                    current_job = None;
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id,
                                        result: JobResult::BlockFetched { block: msg },
                                    });
                                }
                            }
                            MessageCommand::CFHeaders(msg) => {
                                if let Some(NetworkJob::FetchCFHeaders { .. }) = current_job {
                                    current_job = None;
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id,
                                        result: JobResult::CFHeadersFetched(msg),
                                    });
                                }
                            }
                            MessageCommand::CFilter(msg) => {
                                if let Some(NetworkJob::FetchCFilters { stop_hash, .. }) = current_job.as_ref() {
                                    if msg.filter_type != 0 {
                                        continue;
                                    }
                                    if msg.block_hash == *stop_hash {
                                        current_job = None;
                                    }
                                    let _ = manager_tx.send(PeerMessage::FilterReceived {
                                        peer_id,
                                        block_hash: msg.block_hash,
                                        filter_bytes: msg.filter_bytes,
                                    });
                                }
                            }
                            MessageCommand::Verack => {
                                let _ = manager_tx.send(PeerMessage::Idle { peer_id });
                            }
                            MessageCommand::Inv(_msg) => {
                                // SPV nodes shouldn't blindly auto-respond to Inv with GetData.
                                // It causes us to download all unconfirmed transactions and disconnects us for spam.
                            }
                            _ => {}
                        }
                    }
                }
                if pending_bytes.len() > MAX_PAYLOAD_BYTES + 24 {
                    return Err("Bitcoin P2P receive buffer limit exceeded".into());
                }
            }
            cmd_opt = worker_rx.recv() => {
                let cmd = match cmd_opt {
                    Some(c) => c,
                    None => break, // Channel closed
                };

                match cmd {
                    WorkerCommand::Disconnect => {
                        break;
                    }
                    WorkerCommand::ExecuteJob(job) => {
                        let request = match &job {
                            NetworkJob::FetchHeaders { locator } => {
                                MessageCommand::GetHeaders(primitives::messages::GetHeadersMessage {
                                    version: primitives::network::PROTOCOL_VERSION as u32,
                                    hash_count: locator.len() as u64,
                                    block_locator_hashes: locator.clone(),
                                    stop_hash: [0; 32],
                                })
                            }
                            NetworkJob::FetchBlock { hash, .. } => {
                                MessageCommand::GetData(primitives::messages::GetDataMessage {
                                    inventory: vec![primitives::messages::InventoryVector {
                                        inv_type: primitives::messages::ObjectType::MsgBlock,
                                        hash: *hash,
                                    }],
                                })
                            }
                            NetworkJob::BroadcastTx { tx } => MessageCommand::Tx(tx.clone()),
                            NetworkJob::FetchCFHeaders { start_height, stop_hash } => {
                                MessageCommand::GetCFHeaders(primitives::messages::GetCFHeadersMessage {
                                    filter_type: 0,
                                    start_height: *start_height,
                                    stop_hash: *stop_hash,
                                })
                            }
                            NetworkJob::FetchCFilters { start_height, stop_hash } => {
                                MessageCommand::GetCFilters(primitives::messages::GetCFiltersMessage {
                                    filter_type: 0,
                                    start_height: *start_height,
                                    stop_hash: *stop_hash,
                                })
                            }
                        };
                        stream.write_all(&request.encode()?.encode(network)).await?;
                        if matches!(job, NetworkJob::BroadcastTx { .. }) {
                            let _ = manager_tx.send(PeerMessage::JobCompleted {
                                peer_id,
                                result: JobResult::TxBroadcasted,
                            });
                        } else {
                            current_job = Some(job);
                        }
                    }
                }
            }
        }
    }

    Ok(())
}
