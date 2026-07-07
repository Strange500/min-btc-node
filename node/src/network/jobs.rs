use primitives::messages::{BlockHeader, BlockMessage, TxMessage};

#[derive(Debug, Clone)]
pub enum NetworkJob {
    FetchHeaders { locator_hash: [u8; 32] },
    FetchBlock { hash: [u8; 32] },
    BroadcastTx { tx: TxMessage },
}

#[derive(Debug)]
pub enum JobResult {
    HeadersFetched { headers: Vec<BlockHeader> },
    BlockFetched { block: BlockMessage },
    TxBroadcasted,
    Failed(String),
}

#[derive(Debug)]
pub enum PeerMessage {
    Connected {
        peer_id: usize,
        address: String,
        target_height: u32,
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
        job: NetworkJob,
        result: JobResult,
    },
    NewTransaction {
        tx: TxMessage,
    },
    LogInfo(String),
    LogError(String),
}

#[derive(Debug, Clone)]
pub enum WorkerCommand {
    ExecuteJob(NetworkJob),
    Disconnect,
}
