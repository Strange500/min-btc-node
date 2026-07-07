use primitives::messages::BlockHeader;

#[derive(Debug)]
pub enum NodeEvent {
    LogInfo(String),
    LogError(String),
    LogWarn(String),
    PeerConnected { idx: usize, addr: String },
    PeerDisconnected { idx: usize },
    PeerStatusUpdate { idx: usize, status: String },
    NewTransaction(String),
    ChainUpdated { height: u32, target: u32, best_hash: [u8; 32] },
}
