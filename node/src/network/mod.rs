pub mod packet;
pub mod protocol;
pub mod display;

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::sleep;
use tokio::sync::mpsc::UnboundedSender;

use primitives::network::Network;
use crate::chain::ChainState;
use crate::events::NodeEvent;
use self::packet::Packet;
use self::protocol::{MessageCommand, PeerAction};

pub fn discover_peers(network: Network, event_tx: &UnboundedSender<NodeEvent>) -> Vec<SocketAddr> {
    let _ = event_tx.send(NodeEvent::LogInfo(format!("🔍 Recherche de nœuds via DNS Seeds pour {:?}...", network)));
    let mut peers = Vec::new();
    for seed in network.dns_seeds() {
        let address = format!("{}:{}", seed, network.default_port());
        if let Ok(addrs) = address.to_socket_addrs() {
            peers.extend(addrs);
        }
    }
    peers
}

pub struct SyncNodeGuard {
    pub has_sync_node: Arc<AtomicBool>,
    pub is_sync_node: bool,
    pub peer_idx: usize,
    pub event_tx: UnboundedSender<NodeEvent>,
}

impl Drop for SyncNodeGuard {
    fn drop(&mut self) {
        if self.is_sync_node {
            self.has_sync_node.store(false, Ordering::SeqCst);
        }
        let _ = self.event_tx.send(NodeEvent::PeerStatusUpdate {
            idx: self.peer_idx,
            status: "Déconnecté ❌".to_string(),
        });
    }
}

pub async fn handle_connection(
    stream: &mut TcpStream,
    network: Network,
    peer_idx: usize,
    target_peer: SocketAddr,
    has_sync_node: Arc<AtomicBool>,
    filter_hashes: Arc<Vec<Vec<u8>>>,
    chain_state: Arc<Mutex<ChainState>>,
    event_tx: UnboundedSender<NodeEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    let version_message = MessageCommand::Version(primitives::messages::VersionMessage::new(network));
    let version_packet = version_message.encode()?;
    stream.write_all(&version_packet.encode(network)).await?;

    if !filter_hashes.is_empty() {
        let _ = event_tx.send(NodeEvent::LogInfo(format!("🛡️  Filtrage Client-Side activé pour {} adresses sur le nœud {}.", filter_hashes.len(), target_peer)));
    }

    let mut buffer = [0u8; 1024];
    let mut pending = Vec::new();
    let mut guard = SyncNodeGuard {
        has_sync_node,
        is_sync_node: false,
        peer_idx,
        event_tx: event_tx.clone(),
    };
    
    loop {
        let n = stream.read(&mut buffer).await?;
        if n == 0 {
            let _ = event_tx.send(NodeEvent::LogInfo(format!("🔌 Le nœud {} a fermé la connexion proprement.", target_peer)));
            break;
        }
        
        pending.extend_from_slice(&buffer[..n]);

        while let Some((packet, consumed)) = Packet::parse(&pending, network) {
            pending.drain(0..consumed);
            
            if let Some(message) = MessageCommand::from_packet(&packet) {
                if message.matches_filter(&filter_hashes) {
                    let _ = event_tx.send(NodeEvent::LogInfo(format!("📥 {}", message)));
                }

                let actions = message.process();
                handle_peer_actions(
                    stream,
                    actions,
                    network,
                    peer_idx,
                    target_peer,
                    &mut guard,
                    chain_state.clone(),
                    event_tx.clone(),
                ).await?;
            } else {
                let _ = event_tx.send(NodeEvent::LogWarn(format!("⚠️ Received invalid message payload for command: {}", packet.command)));
            }
        }
    }

    Ok(())
}

async fn handle_peer_actions(
    stream: &mut TcpStream,
    actions: Vec<PeerAction>,
    network: Network,
    peer_idx: usize,
    target_peer: SocketAddr,
    guard: &mut SyncNodeGuard,
    chain_state: Arc<Mutex<ChainState>>,
    event_tx: UnboundedSender<NodeEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    for action in actions {
        match action {
            PeerAction::Reply(reply) => {
                let _ = event_tx.send(NodeEvent::LogInfo(format!("📤 {}", reply)));
                let packet = reply.encode()?;
                stream.write_all(&packet.encode(network)).await?;
            }
            PeerAction::UpdateTargetHeight(height) => {
                let mut chain = chain_state.lock().unwrap();
                if height > chain.target_height {
                    chain.target_height = height;
                    let _ = event_tx.send(NodeEvent::ChainUpdated {
                        height: chain.best_block_height,
                        target: chain.target_height,
                        best_hash: chain.best_block_hash,
                    });
                }
            }
            PeerAction::SaveHeaders(headers) => {
                let headers_len = headers.len();
                let chain_clone = chain_state.clone();
                let added = tokio::task::spawn_blocking(move || chain_clone.lock().unwrap().save_new_headers(&headers)).await??;

                if guard.is_sync_node && added > 0 && headers_len == 2000 {
                    sleep(Duration::from_millis(50)).await;
                    request_headers(stream, network, chain_state.clone()).await?;
                }
            }
            PeerAction::TryBecomeSyncNode => {
                if !guard.has_sync_node.swap(true, Ordering::SeqCst) {
                    guard.is_sync_node = true;
                    let _ = event_tx.send(NodeEvent::PeerStatusUpdate {
                        idx: peer_idx,
                        status: "Sync Node 👑".to_string(),
                    });
                    let _ = event_tx.send(NodeEvent::LogInfo(format!("👑 {} devient le Sync Node. Envoi de 'getheaders'...", target_peer)));
                    request_headers(stream, network, chain_state.clone()).await?;
                } else if !guard.is_sync_node {
                    let _ = event_tx.send(NodeEvent::PeerStatusUpdate {
                        idx: peer_idx,
                        status: "Standby 🎧".to_string(),
                    });
                    let _ = event_tx.send(NodeEvent::LogInfo(format!("🎧 {} est en Standby (Listener).", target_peer)));
                }
            }
            PeerAction::SaveBlock(block) => {
                let hash_str = block.header.get_hash().iter().rev().map(|b| format!("{:02x}", b)).collect::<String>();
                let chain_clone = chain_state.clone();
                let tx = event_tx.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || chain_clone.lock().unwrap().save_block(&block, network)).await? {
                    let _ = tx.send(NodeEvent::LogError(format!("❌ Erreur lors de l'enregistrement du bloc : {}", e)));
                } else {
                    let _ = tx.send(NodeEvent::LogInfo(format!("📦 Bloc {} sauvegardé !", hash_str)));
                }
            }
            PeerAction::NewTransaction(tx_str) => {
                let _ = event_tx.send(NodeEvent::NewTransaction(tx_str));
            }
        }
    }
    Ok(())
}

async fn request_headers(
    stream: &mut TcpStream,
    network: Network,
    chain_state: Arc<Mutex<ChainState>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let locator_hash = chain_state.lock().unwrap().get_locator_hash(network);
    let getheaders = MessageCommand::GetHeaders(primitives::messages::GetHeadersMessage::new(locator_hash));
    let packet = getheaders.encode()?;
    stream.write_all(&packet.encode(network)).await?;
    Ok(())
}
