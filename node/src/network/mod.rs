pub mod display;
pub mod jobs;
pub mod manager;
pub mod packet;
pub mod peer;
pub mod protocol;

use std::collections::HashSet;
use std::net::{SocketAddr, ToSocketAddrs};

use primitives::network::Network;
use tokio::sync::mpsc::UnboundedSender;

use crate::language::Language;
use crate::network::jobs::PeerMessage;

pub fn discover_peers(
    network: Network,
    event_tx: &UnboundedSender<PeerMessage>,
    lang: Language,
) -> Vec<SocketAddr> {
    let _ = event_tx.send(PeerMessage::LogInfo(format!(
        "{} {network:?}",
        lang.text(
            "Discovering peers via DNS for",
            "Recherche de pairs via DNS pour"
        )
    )));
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
