//! A lightweight, interactive Bitcoin SPV (Simplified Payment Verification) mini-node.
//!
//! This application connects to the Bitcoin peer-to-peer network, discovers peers
//! via DNS seeds, and maintains an asynchronous connection pool. It uses a terminal
//! user interface (TUI) to visualize the real-time status of connections and network activity.
//!
//! # Terminal Usage
//!
//! ```sh
//! $ btc-new --network mainnet
//! $ btc-new --network testnet
//! $ btc-new --network signet
//! ```

mod chain;
mod events;
mod network;
mod tui;

use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio::sync::mpsc;
use primitives::network::Network;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use clap::{Parser, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliNetwork {
    Mainnet,
    Signet,
    Regtest,
}

impl Into<Network> for CliNetwork {
    fn into(self) -> Network {
        match self {
            CliNetwork::Mainnet => Network::Mainnet,
            CliNetwork::Signet => Network::Signet,
            CliNetwork::Regtest => Network::Regtest,
        }
    }
}

/// Command-line arguments for the Bitcoin mini-node.
#[derive(Parser, Debug)]
#[command(author, version, about = "Mini-nœud SPV Bitcoin interactif", long_about = None)]
struct Args {
    /// The Bitcoin network to join (mainnet, signet, testnet, regtest).
    #[arg(short, long, default_value = "mainnet")]
    network: CliNetwork,

    /// Specific Bitcoin addresses to track locally (Client-Side Filtering).
    #[arg(short, long)]
    address: Vec<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let network: Network = args.network.into();
    let pool_size = 3;

    // Setup events channel
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    
    // Setup ChainState
    let chain_state = Arc::new(Mutex::new(chain::ChainState::new()));

    let mut filter_hashes = Vec::new();
    for addr_str in &args.address {
        if let Some(decoded) = primitives::codec::decode_base58(addr_str) {
            if decoded.len() >= 25 {
                let hash_only = &decoded[1..21];
                filter_hashes.push(hash_only.to_vec());
                let _ = event_tx.send(events::NodeEvent::LogInfo(format!("🔍 Tracking address {} (Hash: {:x?})", addr_str, hash_only)));
            } else {
                let _ = event_tx.send(events::NodeEvent::LogWarn(format!("⚠️ Invalid address length for {}. Skipping.", addr_str)));
            }
        } else {
            let _ = event_tx.send(events::NodeEvent::LogWarn(format!("⚠️ Failed to decode Base58 address: {}. Skipping.", addr_str)));
        }
    }
    
    let filter_hashes = Arc::new(filter_hashes);
    let network_clone = network.clone();
    let filter_hashes_clone = filter_hashes.clone();
    let chain_state_clone = chain_state.clone();
    let tx_clone = event_tx.clone();

    // Spawn heavy lifting into a background task so TUI boots immediately
    tokio::spawn(async move {
        let _ = tx_clone.send(events::NodeEvent::LogInfo("Chargement des en-têtes depuis le disque... ⏳".to_string()));
        let chain_state_inner = chain_state_clone.clone();
        
        let header_result = tokio::task::spawn_blocking(move || {
            chain_state_inner.lock().unwrap().load_headers()
        }).await.unwrap();

        match header_result {
            Ok(count) if count > 0 => {
                let chain = chain_state_clone.lock().unwrap();
                let _ = tx_clone.send(events::NodeEvent::LogInfo(format!("💾 {} en-têtes chargés. Reprise au bloc {}", count, chain.best_block_height)));
            }
            Ok(_) => {
                let _ = tx_clone.send(events::NodeEvent::LogInfo("💾 Aucun en-tête trouvé, on part de zéro !".to_string()));
            }
            Err(e) => {
                let _ = tx_clone.send(events::NodeEvent::LogError(format!("❌ Erreur chargement des en-têtes : {}", e)));
            }
        }

        let _ = tx_clone.send(events::NodeEvent::LogInfo(format!("Démarrage sur {:?} avec un pool de {} pairs...", network_clone, pool_size)));
        
        // Blocking DNS lookup
        let dns_tx = tx_clone.clone();
        let peer_pool = tokio::task::spawn_blocking(move || network::discover_peers(network_clone, &dns_tx)).await.unwrap();
        if peer_pool.is_empty() {
            let _ = tx_clone.send(events::NodeEvent::LogError("Impossible de trouver des nœuds via DNS !".to_string()));
            return;
        }
        let _ = tx_clone.send(events::NodeEvent::LogInfo(format!("📍 {} adresses récupérées.", peer_pool.len())));

        let peer_pool = Arc::new(peer_pool);
        let peer_index = Arc::new(AtomicUsize::new(0));
        let has_sync_node = Arc::new(AtomicBool::new(false));

        for peer_idx in 0..pool_size {
            let has_sync_node = has_sync_node.clone();
            let peer_pool = peer_pool.clone();
            let peer_index = peer_index.clone();
            let filter_hashes = filter_hashes_clone.clone();
            let chain_state = chain_state_clone.clone();
            let event_tx = tx_clone.clone();
            
            tokio::spawn(async move {
                loop {
                    let idx = peer_index.fetch_add(1, Ordering::SeqCst) % peer_pool.len();
                    let target_peer = peer_pool[idx];

                    let _ = event_tx.send(events::NodeEvent::PeerStatusUpdate {
                        idx: peer_idx,
                        status: "Connexion... ⏳".to_string(),
                    });
                    
                    let connect_result = timeout(Duration::from_secs(5), TcpStream::connect(&target_peer)).await;
                    match connect_result {
                        Ok(Ok(mut stream)) => {
                            let _ = event_tx.send(events::NodeEvent::PeerConnected {
                                idx: peer_idx,
                                addr: target_peer.to_string(),
                            });
                            
                            if let Err(e) = network::handle_connection(
                                &mut stream,
                                network_clone,
                                peer_idx,
                                target_peer,
                                has_sync_node.clone(),
                                filter_hashes.clone(),
                                chain_state.clone(),
                                event_tx.clone()
                            ).await {
                                let _ = event_tx.send(events::NodeEvent::LogError(format!("❌ Erreur {} : {}", target_peer, e)));
                            }
                        }
                        Ok(Err(_)) => { /* ignore silent failure */ }
                        Err(_) => { /* timeout */ }
                    }
                    
                    let _ = event_tx.send(events::NodeEvent::PeerDisconnected {
                        idx: peer_idx,
                    });
                    sleep(Duration::from_secs(5)).await;
                }
            });
        }
    });

    // Run TUI on the main thread
    tui::run_tui(chain_state, event_rx).await?;

    Ok(())
}
