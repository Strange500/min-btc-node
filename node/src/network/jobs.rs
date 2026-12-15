use crate::watch_profile::WatchRequest;
use primitives::messages::{BlockHeader, BlockMessage, CFHeadersMessage, TxMessage};

#[derive(Debug, Clone)]
pub enum NetworkJob {
    FetchHeaders {
        locator: Vec<[u8; 32]>,
    },
    FetchBlock {
        height: u32,
        hash: [u8; 32],
    },
    BroadcastTx {
        tx: TxMessage,
    },
    FetchCFHeaders {
        start_height: u32,
        stop_hash: [u8; 32],
    },
    FetchCFilters {
        start_height: u32,
        stop_hash: [u8; 32],
    },
}

#[derive(Debug)]
pub enum JobResult {
    HeadersFetched { headers: Vec<BlockHeader> },
    BlockFetched { block: BlockMessage },
    CFHeadersFetched(CFHeadersMessage),
    TxBroadcasted,
}

#[derive(Debug)]
pub enum PeerMessage {
    Connected {
        peer_id: usize,
        address: String,
        target_height: u32,
        services: u64,
        worker_tx: tokio::sync::mpsc::UnboundedSender<WorkerCommand>,
    },
    Disconnected {
        peer_id: usize,
    },
    Idle {
        peer_id: usize,
    },
    JobCompleted {
        peer_id: usize,
        result: JobResult,
    },
    FilterReceived {
        peer_id: usize,
        block_hash: [u8; 32],
        filter_bytes: Vec<u8>,
    },
    WatchRequested(WatchRequest),
    DiscoveryFailed(String),
    LogInfo(String),
    LogError(String),
}

#[derive(Debug, Clone)]
pub enum WorkerCommand {
    ExecuteJob(NetworkJob),
    Disconnect,
}
