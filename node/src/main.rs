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
//! $ btc-new --network regtest
//! $ btc-new --network signet
//! ```

mod chain;
mod language;
mod network;
mod pico_usb;
mod tui;
mod wallet;
mod watch_profile;

use primitives::network::Network;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};

use clap::{Parser, ValueEnum};

use crate::language::Language;
use crate::network::jobs::PeerMessage;
use crate::network::manager::PeerManager;
use crate::watch_profile::{WatchProfile, WatchRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliNetwork {
    Mainnet,
    Testnet4,
    Signet,
    Regtest,
}

impl Into<Network> for CliNetwork {
    fn into(self) -> Network {
        match self {
            CliNetwork::Mainnet => Network::Mainnet,
            CliNetwork::Testnet4 => Network::Testnet4,
            CliNetwork::Signet => Network::Signet,
            CliNetwork::Regtest => Network::Regtest,
        }
    }
}

/// Command-line arguments for the Bitcoin mini-node.
#[derive(Parser, Debug)]
#[command(author, version, about = "Interactive Bitcoin SPV wallet", long_about = None)]
struct Args {
    /// The Bitcoin network to join (mainnet, testnet4, signet, regtest).
    #[arg(short, long, default_value = "mainnet")]
    network: CliNetwork,

    /// Add a Bitcoin address, bitcoin: URI or extended public key to the saved watch list.
    #[arg(short, long)]
    address: Vec<String>,

    /// Add a public output descriptor, including a ranged or multipath descriptor.
    #[arg(long)]
    descriptor: Vec<String>,

    /// First block height to scan for wallet activity (inclusive).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    scan_from_height: Option<u32>,

    /// Maximum peer connections and concurrent compact-filter batches.
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u8).range(1..=16))]
    peers: u8,

    /// Wallet interface language.
    #[arg(long, value_enum, default_value_t)]
    lang: Language,

    /// Suppress the terminal bell for newly confirmed payments.
    #[arg(long)]
    no_bell: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args = Args::parse();
    let lang = args.lang;
    let network: Network = args.network.into();
    let pool_size = usize::from(args.peers);
    let wallet_lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open("wallet.lock")?;
    wallet_lock.try_lock().map_err(|error| {
        std::io::Error::other(format!(
            "{} ({error})",
            lang.text(
                "Could not lock this wallet directory",
                "Impossible de verrouiller ce dossier de portefeuille",
            )
        ))
    })?;

    // Load chain state and recover headers
    let mut chain_state = chain::ChainState::new(network, "headers.dat");
    let count = chain_state.load_headers()?;
    let initial_msg = match count {
        count if count > 0 => {
            let height = chain_state.best_block_height;
            match lang {
                Language::En => format!("Loaded {count} headers. Resuming at block {height}"),
                Language::Fr => format!("{count} en-tête(s) chargé(s). Reprise au bloc {height}"),
            }
        }
        _ => lang
            .text(
                "Starting with no saved headers",
                "Démarrage sans en-tête sauvegardé",
            )
            .to_string(),
    };

    // Setup channels
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (tui_tx, tui_rx) = watch::channel(tui::TuiState {
        language: lang,
        ..tui::TuiState::default()
    });

    let path = Path::new("wallet_scan.sqlite3");
    let mut profile = WatchProfile::load(path, network)?;
    let mut changed = false;
    for source in args.address.into_iter().chain(args.descriptor) {
        changed |= profile.add(
            WatchRequest {
                source,
                label: String::new(),
                start_height: args.scan_from_height,
            },
            network,
        )?;
    }
    let watch = profile.scripts(network)?;
    if changed {
        profile.save(path, network)?;
    }
    let scan_from_height = profile.start_height().unwrap_or(1);

    let _ = event_tx.send(PeerMessage::LogInfo(initial_msg));

    // Spawn Manager Actor
    let manager = PeerManager::new(
        chain_state,
        network.clone(),
        event_rx,
        tui_tx,
        watch.scripts.clone(),
        scan_from_height,
        pool_size,
        lang,
    )
    .with_watch_profile(profile, watch);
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

                        let connect_result =
                            timeout(Duration::from_secs(5), TcpStream::connect(&target_peer)).await;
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

                        let _ =
                            manager_tx_inner.send(PeerMessage::Disconnected { peer_id: peer_idx });
                        sleep(Duration::from_secs(5)).await;
                    }
                });
            }
        }
    });

    // Run TUI on the main thread
    tui::run_tui(tui_rx, event_tx, !args.no_bell).await?;

    Ok(())
}
