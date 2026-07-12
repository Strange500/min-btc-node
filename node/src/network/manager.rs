use std::collections::{HashMap, VecDeque};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::time::Instant;

use primitives::network::Network;

use crate::chain::ChainState;
use crate::network::jobs::{JobResult, NetworkJob, PeerMessage, WorkerCommand};
use crate::tui::TuiState;

pub struct PeerManager {
    chain_state: ChainState,
    network: Network,
    peer_rx: UnboundedReceiver<PeerMessage>,
    worker_txs: HashMap<usize, UnboundedSender<WorkerCommand>>,
    peer_services: HashMap<usize, u64>,
    
    idle_peers: Vec<usize>,
    job_queue: VecDeque<NetworkJob>,
    in_flight: HashMap<usize, (NetworkJob, Instant)>,
    
    tui_tx: watch::Sender<TuiState>,
    tui_state: TuiState,
    tracked_scripts: Vec<Vec<u8>>,
}

impl PeerManager {
    pub fn new(
        chain_state: ChainState,
        network: Network,
        peer_rx: UnboundedReceiver<PeerMessage>,
        tui_tx: watch::Sender<TuiState>,
        tracked_scripts: Vec<Vec<u8>>,
    ) -> Self {
        let tui_state = TuiState {
            best_height: chain_state.best_block_height,
            target_height: chain_state.target_height,
            best_hash: chain_state.best_block_hash,
            tx_count: 0,
            connected_peers: Vec::new(),
            logs: Vec::new(),
            txs: Vec::new(),
            utxos: Vec::new(),
        };

        Self {
            chain_state,
            network,
            peer_rx,
            worker_txs: HashMap::new(),
            peer_services: HashMap::new(),
            idle_peers: Vec::new(),
            job_queue: VecDeque::new(),
            in_flight: HashMap::new(),
            tui_tx,
            tui_state,
            tracked_scripts,
        }
    }

    pub fn register_worker(&mut self, peer_id: usize, tx: UnboundedSender<WorkerCommand>) {
        self.worker_txs.insert(peer_id, tx);
    }

    pub async fn run(mut self) {
        let mut watchdog = tokio::time::interval(Duration::from_secs(5));

        // Initial sync request
        self.job_queue.push_back(NetworkJob::FetchHeaders {
            locator_hash: self.chain_state.get_locator_hash(self.network.clone()),
        });

        loop {
            tokio::select! {
                Some(msg) = self.peer_rx.recv() => {
                    self.handle_peer_message(msg);
                }
                _ = watchdog.tick() => {
                    self.check_timeouts();
                }
            }

            self.assign_jobs();
            let _ = self.tui_tx.send(self.tui_state.clone());
        }
    }

    fn handle_peer_message(&mut self, msg: PeerMessage) {
        match msg {
            PeerMessage::Connected { peer_id, address, target_height, services, worker_tx } => {
                self.register_worker(peer_id, worker_tx);
                self.peer_services.insert(peer_id, services);
                if target_height > self.chain_state.target_height {
                    self.chain_state.target_height = target_height;
                    self.tui_state.target_height = target_height;
                }
                self.tui_state.connected_peers.push((peer_id, address, "Connecté 🤝".to_string()));
                self.log(format!("Peer {} connected", peer_id));
            }
            PeerMessage::Disconnected { peer_id } => {
                self.idle_peers.retain(|&id| id != peer_id);
                self.worker_txs.remove(&peer_id);
                self.peer_services.remove(&peer_id);
                self.tui_state.connected_peers.retain(|(id, _, _)| *id != peer_id);
                
                if let Some((job, _)) = self.in_flight.remove(&peer_id) {
                    self.log(format!("Peer {} disconnected. Requeueing job.", peer_id));
                    self.job_queue.push_front(job);
                }
                self.log(format!("Peer {} disconnected", peer_id));
            }
            PeerMessage::Idle { peer_id } => {
                if !self.idle_peers.contains(&peer_id) {
                    self.idle_peers.push(peer_id);
                    self.update_peer_status(peer_id, "Standby 🎧".to_string());
                }
            }
            PeerMessage::JobCompleted { peer_id, job, result } => {
                self.in_flight.remove(&peer_id);
                
                self.process_job_result(peer_id, result, Some(job));
                
                // Peer is idle again
                if !self.idle_peers.contains(&peer_id) {
                    self.idle_peers.push(peer_id);
                    self.update_peer_status(peer_id, "Standby 🎧".to_string());
                }
            }
            PeerMessage::IntermediateResult { peer_id, result } => {
                // Update in_flight timestamp so watchdog doesn't kill active stream
                if let Some((_, start_time)) = self.in_flight.get_mut(&peer_id) {
                    *start_time = Instant::now();
                }
                self.process_job_result(peer_id, result, None);
            }
            PeerMessage::NewTransaction { tx } => {
                self.tui_state.tx_count += 1;
                let tx_str = format!("TX: {:?}", tx); // Very simplified for now, will map properly later
                self.tui_state.txs.push(tx_str);
                if self.tui_state.txs.len() > 100 {
                    self.tui_state.txs.remove(0);
                }
            }
            PeerMessage::LogInfo(info) => self.log(info),
            PeerMessage::LogError(err) => self.log(err),
        }
    }

    fn process_job_result(&mut self, peer_id: usize, result: JobResult, job_opt: Option<NetworkJob>) {
        match result {
            JobResult::HeadersFetched { headers } => {
                let len = headers.len();
                if let Ok(added) = self.chain_state.save_new_headers(&headers) {
                    self.tui_state.best_height = self.chain_state.best_block_height;
                    self.tui_state.best_hash = self.chain_state.best_block_hash;
                    self.log(format!("Saved {} new headers from peer {}", added, peer_id));
                    
                    // Continue syncing if we received a full batch
                    if added > 0 && len == 2000 {
                        self.job_queue.push_front(NetworkJob::FetchHeaders {
                            locator_hash: self.chain_state.get_locator_hash(self.network.clone()),
                        });
                    } else {
                        // Sync is caught up, start fetching filters directly
                        let mut current_height = 1;
                        for chunk in self.chain_state.block_hashes.chunks(1000) {
                            if let Some(last_hash) = chunk.last() {
                                self.job_queue.push_back(NetworkJob::FetchCFilters {
                                    start_height: current_height,
                                    stop_hash: last_hash.clone(),
                                });
                            }
                            current_height += chunk.len() as u32;
                        }
                    }
                }
            }
            JobResult::BlockFetched { block } => {
                let hash = block.header.get_hash();
                self.log(format!("Fetched block {:x?} from peer {}", hash, peer_id));
                for tx in block.transactions {
                    let mut is_ours = false;
                    
                    // 1. Remove spent UTXOs
                    for input in &tx.tx_in {
                        let prev_txid = input.prev_txid.hash;
                        let prev_index = input.prev_txid.index;
                        if let Some(pos) = self.tui_state.utxos.iter().position(|u| u.txid == prev_txid && u.index == prev_index) {
                            self.tui_state.utxos.remove(pos);
                            is_ours = true;
                        }
                    }

                    // 2. Add new UTXOs
                    let txid = tx.txid();
                    for (index, out) in tx.tx_out.iter().enumerate() {
                        if self.tracked_scripts.contains(&out.pk_script) {
                            is_ours = true;
                            self.tui_state.utxos.push(crate::tui::Utxo {
                                txid,
                                index: index as u32,
                                value: out.value as u64,
                            });
                        }
                    }

                    if is_ours {
                        self.tui_state.tx_count += 1;
                        let mut txid_hex = String::with_capacity(64);
                        for byte in txid.iter().rev() {
                            txid_hex.push_str(&format!("{:02x}", byte));
                        }
                        self.tui_state.txs.push(format!("TX MATCH: {}", txid_hex));
                        if self.tui_state.txs.len() > 100 {
                            self.tui_state.txs.remove(0);
                        }
                    }
                }
            }
            JobResult::CFHeadersFetched { filter_hashes, start_height } => {
                self.log(format!("Fetched {} CFHeaders from peer {}", filter_hashes.len(), peer_id));
                let mut current_height = start_height;
                for chunk in filter_hashes.chunks(1000) {
                    if let Some(last_hash) = chunk.last() {
                        self.job_queue.push_back(NetworkJob::FetchCFilters {
                            start_height: current_height,
                            stop_hash: last_hash.clone(),
                        });
                    }
                    current_height += chunk.len() as u32;
                }
            }
            JobResult::CFilterFetched { block_hash, filter_bytes } => {
                // self.log(format!("Fetched CFilter for block {:x?} from peer {}", block_hash, peer_id)); // Removed to avoid spam
                if let Ok(filter) = primitives::gcs::GCSFilter::new(&filter_bytes) {
                    if filter.match_any(&block_hash, &self.tracked_scripts) {
                        self.log(format!("Filter MATCH for block {:x?}! Fetching block...", block_hash));
                        self.job_queue.push_back(NetworkJob::FetchBlock { hash: block_hash });
                    }
                }
            }
            JobResult::TxBroadcasted => {
                // Successfully broadcast
            }
            JobResult::Failed(err) => {
                self.log(format!("Job failed on peer {}: {}", peer_id, err));
                if let Some(job) = job_opt {
                    self.job_queue.push_back(job); // Requeue at the end
                }
            }
        }
    }

    fn assign_jobs(&mut self) {
        let mut unassigned = VecDeque::new();
        while let Some(job) = self.job_queue.pop_front() {
            let mut assigned = false;
            let requires_cf = matches!(&job, NetworkJob::FetchCFHeaders { .. } | NetworkJob::FetchCFilters { .. });
            
            for i in 0..self.idle_peers.len() {
                let peer_id = self.idle_peers[i];
                let services = self.peer_services.get(&peer_id).copied().unwrap_or(0);
                
                if requires_cf && (services & primitives::network::NODE_COMPACT_FILTERS) == 0 {
                    continue;
                }
                
                self.idle_peers.remove(i);
                
                if let Some(tx) = self.worker_txs.get(&peer_id) {
                    if tx.send(WorkerCommand::ExecuteJob(job.clone())).is_ok() {
                        self.in_flight.insert(peer_id, (job.clone(), Instant::now()));
                        let status = match job {
                            NetworkJob::FetchHeaders { .. } => "Syncing 👑".to_string(),
                            NetworkJob::FetchBlock { .. } => "Fetching Block 📦".to_string(),
                            NetworkJob::BroadcastTx { .. } => "Broadcasting Tx 📤".to_string(),
                            NetworkJob::FetchCFHeaders { .. } => "Syncing Filters 🗃️".to_string(),
                            NetworkJob::FetchCFilters { .. } => "Checking Filter 🔎".to_string(),
                        };
                        self.update_peer_status(peer_id, status);
                        assigned = true;
                        break;
                    }
                }
            }
            
            if !assigned {
                unassigned.push_back(job);
            }
        }
        
        while let Some(job) = unassigned.pop_back() {
            self.job_queue.push_front(job);
        }
    }

    fn check_timeouts(&mut self) {
        let now = Instant::now();
        let mut timed_out = Vec::new();

        for (&peer_id, (_, start_time)) in self.in_flight.iter() {
            if now.duration_since(*start_time) > Duration::from_secs(5) {
                timed_out.push(peer_id);
            }
        }

        for peer_id in timed_out {
            self.log(format!("Peer {} timed out on job.", peer_id));
            if let Some((job, _)) = self.in_flight.remove(&peer_id) {
                self.job_queue.push_front(job);
            }
            if let Some(tx) = self.worker_txs.get(&peer_id) {
                let _ = tx.send(WorkerCommand::Disconnect);
            }
        }
    }

    fn update_peer_status(&mut self, peer_id: usize, status: String) {
        if let Some(p) = self.tui_state.connected_peers.iter_mut().find(|(id, _, _)| *id == peer_id) {
            p.2 = status;
        }
    }

    fn log(&mut self, msg: String) {
        self.tui_state.logs.push(msg);
        if self.tui_state.logs.len() > 100 {
            self.tui_state.logs.remove(0);
        }
    }
}
