use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use primitives::network::Network;

use crate::network::jobs::{JobResult, NetworkJob, PeerMessage, WorkerCommand};
use crate::network::packet::Packet;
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
    let version_message = MessageCommand::Version(primitives::messages::VersionMessage::new(network.clone()));
    let version_packet = version_message.encode()?;
    stream.write_all(&version_packet.encode(network.clone())).await?;

    let mut buffer = [0u8; 4096];
    let mut pending_bytes = Vec::new();
    let mut target_height = 0;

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
                                target_height = v.start_height as u32;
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
                            MessageCommand::Tx(tx) => {
                                let _ = manager_tx.send(PeerMessage::NewTransaction { tx });
                            }
                            MessageCommand::Header(msg) => {
                                if let Some(NetworkJob::FetchHeaders { .. }) = current_job {
                                    let headers = msg.headers;
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id,
                                        job: current_job.take().unwrap(),
                                        result: JobResult::HeadersFetched { headers },
                                    });
                                }
                            }
                            MessageCommand::Block(msg) => {
                                if let Some(NetworkJob::FetchBlock { .. }) = current_job {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id,
                                        job: current_job.take().unwrap(),
                                        result: JobResult::BlockFetched { block: msg },
                                    });
                                }
                            }
                            MessageCommand::CFHeaders(msg) => {
                                if let Some(NetworkJob::FetchCFHeaders { start_height, .. }) = current_job {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id,
                                        job: current_job.take().unwrap(),
                                        result: JobResult::CFHeadersFetched { filter_hashes: msg.filter_hashes, start_height },
                                    });
                                }
                            }
                            MessageCommand::CFilter(msg) => {
                                if let Some(NetworkJob::FetchCFilters { stop_hash, .. }) = current_job.clone() {
                                    let is_last = msg.block_hash == stop_hash;
                                    
                                    if is_last {
                                        let _ = manager_tx.send(PeerMessage::JobCompleted {
                                            peer_id,
                                            job: current_job.take().unwrap(),
                                            result: JobResult::CFilterFetched { block_hash: msg.block_hash, filter_bytes: msg.filter_bytes },
                                        });
                                    } else {
                                        // Intermediate filter result, keep job active
                                        let _ = manager_tx.send(PeerMessage::IntermediateResult {
                                            peer_id,
                                            result: JobResult::CFilterFetched { block_hash: msg.block_hash, filter_bytes: msg.filter_bytes },
                                        });
                                    }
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
                        current_job = Some(job.clone());
                        match &job {
                            NetworkJob::FetchHeaders { locator_hash } => {
                                let getheaders = MessageCommand::GetHeaders(primitives::messages::GetHeadersMessage::new(locator_hash.clone()));
                                if let Err(e) = stream.write_all(&getheaders.encode()?.encode(network.clone())).await {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id, job, result: JobResult::Failed(e.to_string())
                                    });
                                    break;
                                }
                            }
                            NetworkJob::FetchBlock { hash } => {
                                let getdata = MessageCommand::GetData(primitives::messages::GetDataMessage {
                                    inventory: vec![primitives::messages::InventoryVector {
                                        inv_type: primitives::messages::ObjectType::MsgBlock,
                                        hash: hash.clone(),
                                    }],
                                });
                                if let Err(e) = stream.write_all(&getdata.encode()?.encode(network.clone())).await {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id, job, result: JobResult::Failed(e.to_string())
                                    });
                                    break;
                                }
                            }
                            NetworkJob::BroadcastTx { tx } => {
                                let tx_msg = MessageCommand::Tx(tx.clone());
                                if let Err(e) = stream.write_all(&tx_msg.encode()?.encode(network.clone())).await {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id, job, result: JobResult::Failed(e.to_string())
                                    });
                                    break;
                                } else {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id, job, result: JobResult::TxBroadcasted
                                    });
                                }
                            }
                            NetworkJob::FetchCFHeaders { start_height, stop_hash } => {
                                let req = MessageCommand::GetCFHeaders(primitives::messages::GetCFHeadersMessage {
                                    filter_type: 0x00,
                                    start_height: *start_height,
                                    stop_hash: stop_hash.clone(),
                                });
                                if let Err(e) = stream.write_all(&req.encode()?.encode(network.clone())).await {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id, job, result: JobResult::Failed(e.to_string())
                                    });
                                    break;
                                }
                            }
                            NetworkJob::FetchCFilters { start_height, stop_hash } => {
                                let req = MessageCommand::GetCFilters(primitives::messages::GetCFiltersMessage {
                                    filter_type: 0x00,
                                    start_height: *start_height,
                                    stop_hash: stop_hash.clone(),
                                });
                                if let Err(e) = stream.write_all(&req.encode()?.encode(network.clone())).await {
                                    let _ = manager_tx.send(PeerMessage::JobCompleted {
                                        peer_id, job, result: JobResult::Failed(e.to_string())
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Cleanup
    if let Some(job) = current_job {
        let _ = manager_tx.send(PeerMessage::JobCompleted {
            peer_id,
            job,
            result: JobResult::Failed("Connection closed".to_string()),
        });
    }

    Ok(())
}
