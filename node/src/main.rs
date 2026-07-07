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
use tokio::sync::{mpsc, watch};
use primitives::network::Network;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use clap::{Parser, ValueEnum};

use crate::network::manager::PeerManager;
use crate::network::jobs::PeerMessage;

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

    // Load chain state and recover headers
    let mut chain_state = chain::ChainState::new();
    let header_result = chain_state.load_headers();
    let initial_msg = match header_result {
        Ok(count) if count > 0 => format!("💾 {} en-têtes chargés. Reprise au bloc {}", count, chain_state.best_block_height),
        Ok(_) => "💾 Aucun en-tête trouvé, on part de zéro !".to_string(),
        Err(e) => format!("❌ Erreur chargement des en-têtes : {}", e),
    };

    // Setup channels
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (tui_tx, tui_rx) = watch::channel(tui::TuiState::default());

    let _ = event_tx.send(PeerMessage::LogInfo(initial_msg));
    
    // Spawn Manager Actor
    let mut manager = PeerManager::new(chain_state, network.clone(), event_rx, tui_tx);
    let manager_tx = event_tx.clone();
    
    tokio::spawn(async move {
        manager.run().await;
    });

    let network_clone = network.clone();
    let _ = manager_tx.send(PeerMessage::LogInfo(format!("Démarrage sur {:?} avec un pool de {} pairs...", network_clone, pool_size)));
    
    // Blocking DNS lookup
    let dns_tx = manager_tx.clone();
    let peer_pool = tokio::task::spawn_blocking(move || network::discover_peers(network_clone, &dns_tx)).await.unwrap();
    if peer_pool.is_empty() {
        let _ = manager_tx.send(PeerMessage::LogError("Impossible de trouver des nœuds via DNS !".to_string()));
    } else {
        let _ = manager_tx.send(PeerMessage::LogInfo(format!("📍 {} adresses récupérées.", peer_pool.len())));
    }

    let peer_pool = Arc::new(peer_pool);
    let peer_index = Arc::new(AtomicUsize::new(0));

    if !peer_pool.is_empty() {
        for peer_idx in 0..pool_size {
            let peer_pool = peer_pool.clone();
            let peer_index = peer_index.clone();
            let network_inner = network.clone();
            let manager_tx_inner = manager_tx.clone();
            
            tokio::spawn(async move {
                loop {
                    let idx = peer_index.fetch_add(1, Ordering::SeqCst) % peer_pool.len();
                    let target_peer = peer_pool[idx];

                    let connect_result = timeout(Duration::from_secs(5), TcpStream::connect(&target_peer)).await;
                    match connect_result {
                        Ok(Ok(stream)) => {
                            if let Err(e) = network::peer::run_worker(
                                stream,
                                network_inner.clone(),
                                peer_idx,
                                target_peer,
                                manager_tx_inner.clone(),
                            ).await {
                                let _ = manager_tx_inner.send(PeerMessage::LogError(format!("❌ Erreur {} : {}", target_peer, e)));
                            }
                        }
                        Ok(Err(_)) => { /* ignore silent failure */ }
                        Err(_) => { /* timeout */ }
                    }
                    
                    let _ = manager_tx_inner.send(PeerMessage::Disconnected {
                        peer_id: peer_idx,
                    });
                    sleep(Duration::from_secs(5)).await;
                }
            });
        }
    }

    // Run TUI on the main thread
    tui::run_tui(tui_rx).await?;

    Ok(())
}
