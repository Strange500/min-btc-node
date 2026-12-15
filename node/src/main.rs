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
mod language;
mod network;
mod tui;
mod wallet;

use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio::sync::{mpsc, watch};
use primitives::network::Network;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use clap::{Parser, ValueEnum};

use crate::language::Language;
use crate::network::jobs::PeerMessage;
use crate::network::manager::PeerManager;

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
#[command(author, version, about = "Interactive Bitcoin SPV wallet", long_about = None)]
struct Args {
    /// The Bitcoin network to join (mainnet, signet, regtest).
    #[arg(short, long, default_value = "mainnet")]
    network: CliNetwork,

    /// Specific Bitcoin addresses to track locally (Client-Side Filtering).
    #[arg(short, long)]
    address: Vec<String>,

    /// First block height to scan for wallet activity (inclusive).
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    scan_from_height: u32,

    /// Maximum peer connections and concurrent compact-filter batches.
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u8).range(1..=16))]
    peers: u8,

    /// Wallet interface language.
    #[arg(long, value_enum, default_value_t)]
    lang: Language,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let lang = args.lang;
    let network: Network = args.network.into();
    let pool_size = usize::from(args.peers);

    // Load chain state and recover headers
    let mut chain_state = chain::ChainState::new();
    let header_result = chain_state.load_headers();
    let initial_msg = match header_result {
        Ok(count) if count > 0 => {
            let height = chain_state.best_block_height;
            match lang {
                Language::En => format!("Loaded {count} headers. Resuming at block {height}"),
                Language::Fr => format!("{count} en-tête(s) chargé(s). Reprise au bloc {height}"),
            }
        }
        Ok(_) => lang
            .text(
                "Starting with no saved headers",
                "Démarrage sans en-tête sauvegardé",
            )
            .to_string(),
        Err(e) => format!(
            "{} ({e})",
            lang.text(
                "Could not load headers",
                "Impossible de charger les en-têtes"
            )
        ),
    };

    // Setup channels
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (tui_tx, tui_rx) = watch::channel(tui::TuiState {
        language: lang,
        ..tui::TuiState::default()
    });

    use bitcoin::bip32::{Xpub, DerivationPath};
    use bitcoin::secp256k1::Secp256k1;
    use bitcoin::{Address, Network as BtcNetwork, CompressedPublicKey};
    use std::str::FromStr;

    let secp = Secp256k1::new();
    let btc_network = match args.network {
        CliNetwork::Mainnet => BtcNetwork::Bitcoin,
        CliNetwork::Signet => BtcNetwork::Signet,
        CliNetwork::Regtest => BtcNetwork::Regtest,
    };

    let mut tracked_scripts = Vec::new();
    for mut addr_str in args.address {
        let mut addr_str = addr_str.replace("$", "s");

        let mut xpub_str = addr_str.clone();
        if addr_str.starts_with("zpub") || addr_str.starts_with("ypub") || addr_str.starts_with("vpub") || addr_str.starts_with("upub") {
            if let Ok(decoded) = bs58::decode(&addr_str).with_check(None).into_vec() {
                if decoded.len() == 78 {
                    let mut xpub_bytes = decoded.clone();
                    // Replace version bytes with standard mainnet xpub (0x0488B21E)
                    xpub_bytes[0] = 0x04;
                    xpub_bytes[1] = 0x88;
                    xpub_bytes[2] = 0xB2;
                    xpub_bytes[3] = 0x1E;
                    xpub_str = bs58::encode(xpub_bytes).with_check().into_string();
                }
            }
        }

        // Try to parse as Xpub/Ypub/Zpub
        if let Ok(xpub) = Xpub::from_str(&xpub_str) {
            let _ = event_tx.send(PeerMessage::LogInfo(match lang {
                Language::En => format!("Tracking {addr_str} (first 20 addresses per branch)"),
                Language::Fr => format!("Suivi de {addr_str} (20 premières adresses par branche)"),
            }));
            // Derive the first 20 receive addresses: m/0/i
            for i in 0..20 {
                let path = DerivationPath::from_str(&format!("m/0/{}", i)).unwrap();
                if let Ok(child) = xpub.derive_pub(&secp, &path) {
                    if let Ok(compressed) = CompressedPublicKey::from_slice(&child.public_key.serialize()) {
                        // zpub implies Native Segwit P2WPKH
                        let addr = Address::p2wpkh(&compressed, btc_network);
                        tracked_scripts.push(addr.script_pubkey().to_bytes());
                    }
                }
            }
            // Derive the first 20 change addresses: m/1/i
            for i in 0..20 {
                let path = DerivationPath::from_str(&format!("m/1/{}", i)).unwrap();
                if let Ok(child) = xpub.derive_pub(&secp, &path) {
                    if let Ok(compressed) = CompressedPublicKey::from_slice(&child.public_key.serialize()) {
                        let addr = Address::p2wpkh(&compressed, btc_network);
                        tracked_scripts.push(addr.script_pubkey().to_bytes());
                    }
                }
            }
        } 
        // Try to parse as single standard address
        else if let Ok(address) = Address::from_str(&addr_str) {
            if let Ok(checked) = address.require_network(btc_network) {
                tracked_scripts.push(checked.script_pubkey().to_bytes());
                let _ = event_tx.send(PeerMessage::LogInfo(format!(
                    "{} {addr_str}",
                    lang.text("Tracking address", "Suivi de l’adresse")
                )));
            } else {
                let _ = event_tx.send(PeerMessage::LogError(format!(
                    "{} {addr_str}",
                    lang.text(
                        "Address network mismatch",
                        "Adresse incompatible avec ce réseau"
                    )
                )));
            }
        } 
        // Fallback to our custom parser (if any)
        else if let Some(script) = primitives::address::address_to_script(&addr_str) {
            tracked_scripts.push(script);
            let _ = event_tx.send(PeerMessage::LogInfo(format!(
                "{} {addr_str}",
                lang.text("Tracking legacy address", "Suivi de l’adresse legacy")
            )));
        } else {
            let _ = event_tx.send(PeerMessage::LogError(format!(
                "{} {addr_str}",
                lang.text(
                    "Invalid or unsupported address",
                    "Adresse invalide ou non prise en charge"
                )
            )));
        }
    }

    let _ = event_tx.send(PeerMessage::LogInfo(initial_msg));
    
    // Spawn Manager Actor
    let manager = PeerManager::new(
        chain_state,
        network.clone(),
        event_rx,
        tui_tx,
        tracked_scripts,
        args.scan_from_height,
        pool_size,
        lang,
    );
    let manager_tx = event_tx.clone();
    
    tokio::spawn(async move {
        manager.run().await;
    });

    tokio::spawn(async move {
        let network_clone = network.clone();
        let _ = manager_tx.send(PeerMessage::LogInfo(match lang {
            Language::En => format!("Starting on {network_clone:?} with up to {pool_size} peers"),
            Language::Fr => {
                format!("Démarrage sur {network_clone:?} avec jusqu’à {pool_size} pairs")
            }
        }));

        // Blocking DNS lookup
        let dns_tx = manager_tx.clone();
        let peer_pool = tokio::task::spawn_blocking(move || {
            network::discover_peers(network_clone, &dns_tx, lang)
        })
        .await
        .unwrap();
        if peer_pool.is_empty() {
            let _ = manager_tx.send(PeerMessage::DiscoveryFailed(
                lang.text(
                    "DNS discovery found no peers.",
                    "Aucun pair trouvé via DNS.",
                )
                .to_string(),
            ));
        } else {
            let _ = manager_tx.send(PeerMessage::LogInfo(match lang {
                Language::En => format!("Found {} peer address(es)", peer_pool.len()),
                Language::Fr => format!("{} adresse(s) de pairs trouvée(s)", peer_pool.len()),
            }));
        }

        let peer_pool = Arc::new(peer_pool);
        let peer_index = Arc::new(AtomicUsize::new(0));

        if !peer_pool.is_empty() {
            for peer_idx in 0..pool_size.min(peer_pool.len()) {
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
                                )
                                .await
                                {
                                    let _ = manager_tx_inner.send(PeerMessage::LogError(format!(
                                        "{} {target_peer} ({e})",
                                        lang.text(
                                            "Connection error for",
                                            "Erreur de connexion avec"
                                        )
                                    )));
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
    });

    // Run TUI on the main thread
    tui::run_tui(tui_rx).await?;

    Ok(())
}
