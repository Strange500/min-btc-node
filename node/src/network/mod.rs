pub mod display;
pub mod jobs;
pub mod manager;
pub mod packet;
pub mod peer;
pub mod protocol;

use std::collections::HashSet;
use std::net::{SocketAddr, ToSocketAddrs};
use tokio::sync::mpsc::UnboundedSender;
use primitives::network::Network;
use crate::network::jobs::PeerMessage;

pub fn discover_peers(network: Network, event_tx: &UnboundedSender<PeerMessage>) -> Vec<SocketAddr> {
    let _ = event_tx.send(PeerMessage::LogInfo(format!("🔍 Recherche de nœuds via DNS Seeds pour {:?}...", network)));
    let mut peers = Vec::new();
    let mut seen = HashSet::new();
    for seed in network.dns_seeds() {
        let address = format!("{}:{}", seed, network.default_port());
        if let Ok(addrs) = address.to_socket_addrs() {
            peers.extend(addrs.filter(|address| seen.insert(*address)));
        }
    }
    peers
}
