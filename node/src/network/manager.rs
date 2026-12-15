use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::time::Instant;

use bitcoin::hashes::Hash;
use primitives::gcs::GCSFilter;
use primitives::network::Network;

use crate::chain::ChainState;
use crate::network::jobs::{JobResult, NetworkJob, PeerMessage, WorkerCommand};
use crate::tui::TuiState;
use crate::wallet::{ScanStore, WalletState};

const FILTER_BATCH_SIZE: u32 = 1000;
const FILTER_BATCH_WINDOW: usize = 3;

struct FilterBatch {
    end_height: u32,
    next_filter_height: u32,
    matches: VecDeque<[u8; 32]>,
    block_pending: bool,
}

impl FilterBatch {
    fn new(start_height: u32, end_height: u32) -> Self {
        Self {
            end_height,
            next_filter_height: start_height,
            matches: VecDeque::new(),
            block_pending: false,
        }
    }
}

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
    scan_from_height: u32,
    next_batch_height: u32,
    batches: BTreeMap<u32, FilterBatch>,
    wallet: WalletState,
    scan_store: Option<ScanStore>,
}

impl PeerManager {
    pub fn new(
        chain_state: ChainState,
        network: Network,
        peer_rx: UnboundedReceiver<PeerMessage>,
        tui_tx: watch::Sender<TuiState>,
        tracked_scripts: Vec<Vec<u8>>,
        scan_from_height: u32,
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
            scan_from_height,
            next_batch_height: scan_from_height,
            batches: BTreeMap::new(),
            wallet: WalletState::default(),
            scan_store: None,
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
                    if !self.handle_peer_message(msg) {
                        continue;
                    }
                }
                _ = watchdog.tick() => {
                    self.check_timeouts();
                }
            }

            self.assign_jobs();
            let _ = self.tui_tx.send(self.tui_state.clone());
        }
    }

    // Returns whether the event may need job dispatch or a TUI update.
    fn handle_peer_message(&mut self, msg: PeerMessage) -> bool {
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
                
                self.requeue_job(peer_id);
                self.log(format!("Peer {} disconnected", peer_id));
            }
            PeerMessage::Idle { peer_id } => self.mark_idle(peer_id),
            PeerMessage::JobCompleted { peer_id, result } => {
                let Some((job, _)) = self.in_flight.get(&peer_id) else {
                    return false;
                };
                if let (NetworkJob::FetchBlock { hash }, JobResult::BlockFetched { block }) =
                    (job, &result)
                {
                    let merkle_root = bitcoin::merkle_tree::calculate_root(
                        block.transactions.iter().map(|tx| bitcoin::TxMerkleNode::from_byte_array(tx.txid())),
                    );
                    if block.header.get_hash() != *hash
                        || merkle_root.map(|root| root.to_byte_array()) != Some(block.header.merkle_root)
                    {
                        self.reject_peer(peer_id, "unexpected block or invalid Merkle root");
                        return true;
                    }
                }
                self.in_flight.remove(&peer_id);
                self.mark_idle(peer_id);
                self.process_job_result(peer_id, result);
            }
            PeerMessage::FilterReceived { peer_id, block_hash, filter_bytes } => {
                return self.receive_filter(peer_id, block_hash, &filter_bytes);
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
        true
    }

    fn process_job_result(&mut self, peer_id: usize, result: JobResult) {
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
                        self.start_filter_scan(Path::new("wallet_scan.sqlite3"));
                    }
                }
            }
            JobResult::BlockFetched { block } => {
                let Some(mut batch) = self.batches.first_entry() else {
                    return;
                };
                batch.get_mut().block_pending = false;
                let matches = self.wallet.apply_block(block, &self.tracked_scripts);
                self.tui_state.tx_count += matches.len() as u64;
                self.tui_state.txs.extend(matches);
                let excess = self.tui_state.txs.len().saturating_sub(100);
                self.tui_state.txs.drain(..excess);
                self.tui_state.utxos.clone_from(&self.wallet.utxos);
                self.advance_filter_scan();
            }
            JobResult::CFHeadersFetched { filter_hashes, start_height } => {
                self.log(format!(
                    "Fetched {} filter hashes from height {} from peer {}",
                    filter_hashes.len(), start_height, peer_id,
                ));
            }
            JobResult::TxBroadcasted => {}
        }
    }

    fn start_filter_scan(&mut self, path: &Path) {
        if self.tracked_scripts.is_empty() {
            return;
        }

        match ScanStore::open(path, self.network, &self.tracked_scripts, self.scan_from_height) {
            Ok(store) => {
                match store.load(&self.chain_state.block_hashes) {
                    Ok(Some((height, wallet))) => {
                        self.next_batch_height = height + 1;
                        self.tui_state.tx_count += wallet.tx_count;
                        let live_txs = std::mem::take(&mut self.tui_state.txs);
                        self.tui_state.txs.clone_from(&wallet.recent_transactions);
                        self.tui_state.txs.extend(live_txs);
                        let excess = self.tui_state.txs.len().saturating_sub(100);
                        self.tui_state.txs.drain(..excess);
                        self.tui_state.utxos.clone_from(&wallet.utxos);
                        self.wallet = wallet;
                        self.log(format!("Restored wallet scan through block {}", height));
                    }
                    Ok(None) => {}
                    Err(error) => self.log(format!("Cannot restore wallet scan: {}", error)),
                }
                self.scan_store = Some(store);
            }
            Err(error) => self.log(format!("Wallet scan persistence unavailable: {}", error)),
        }
        self.queue_filter_batches();
    }

    fn queue_filter_batches(&mut self) {
        while self.batches.len() < FILTER_BATCH_WINDOW
            && self.next_batch_height <= self.chain_state.best_block_height
        {
            let start_height = self.next_batch_height;
            let end_height = start_height
                .saturating_add(FILTER_BATCH_SIZE - 1)
                .min(self.chain_state.best_block_height);
            let stop_hash = self.chain_state.block_hashes[end_height as usize - 1];
            self.batches.insert(start_height, FilterBatch::new(start_height, end_height));
            self.job_queue.push_back(NetworkJob::FetchCFilters { start_height, stop_hash });
            self.next_batch_height = end_height + 1;
        }
    }

    fn receive_filter(&mut self, peer_id: usize, hash: [u8; 32], bytes: &[u8]) -> bool {
        let Some((NetworkJob::FetchCFilters { start_height, .. }, activity)) =
            self.in_flight.get_mut(&peer_id)
        else {
            return false;
        };
        let batch = self.batches.get_mut(start_height).expect("an in-flight scan has a batch");
        let height = batch.next_filter_height;
        if self.chain_state.block_hashes[height as usize - 1] != hash {
            self.reject_peer(peer_id, "compact filter arrived out of order");
            return true;
        }

        let Some(matched) = GCSFilter::new(bytes)
            .ok()
            .and_then(|filter| filter.checked_match_any(&hash, &self.tracked_scripts))
        else {
            self.reject_peer(peer_id, "malformed compact filter");
            return true;
        };

        if matched {
            batch.matches.push_back(hash);
        }
        batch.next_filter_height += 1;
        *activity = Instant::now();
        if height < batch.end_height {
            return false;
        }

        self.in_flight.remove(&peer_id);
        self.mark_idle(peer_id);
        self.advance_filter_scan();
        true
    }

    fn advance_filter_scan(&mut self) {
        while let Some(mut entry) = self.batches.first_entry() {
            let batch = entry.get_mut();
            if batch.next_filter_height <= batch.end_height || batch.block_pending {
                break;
            }
            // Only download matched blocks for the oldest batch, one at a time.
            // Applying them in height order also keeps the block buffer bounded.
            if let Some(hash) = batch.matches.pop_front() {
                batch.block_pending = true;
                self.job_queue.push_front(NetworkJob::FetchBlock { hash });
                break;
            }

            let height = entry.remove().end_height;
            let hash = self.chain_state.block_hashes[height as usize - 1];
            if let Some(store) = &mut self.scan_store {
                if let Err(error) = store.save(height, hash, &self.wallet) {
                    self.log(format!("Cannot save wallet scan at block {}: {}", height, error));
                }
            }
        }
        self.queue_filter_batches();
    }

    fn mark_idle(&mut self, peer_id: usize) {
        if self.worker_txs.contains_key(&peer_id)
            && !self.in_flight.contains_key(&peer_id)
            && !self.idle_peers.contains(&peer_id)
        {
            self.idle_peers.push(peer_id);
            self.update_peer_status(peer_id, "Standby 🎧".to_string());
        }
    }

    fn requeue_job(&mut self, peer_id: usize) {
        let Some((job, _)) = self.in_flight.remove(&peer_id) else {
            return;
        };
        if let NetworkJob::FetchCFilters { start_height, .. } = job {
            let batch = self.batches.get_mut(&start_height).expect("an in-flight scan has a batch");
            *batch = FilterBatch::new(start_height, batch.end_height);
        }
        self.job_queue.push_front(job);
    }

    fn reject_peer(&mut self, peer_id: usize, reason: &str) {
        self.log(format!("Peer {}: {}. Requeueing job.", peer_id, reason));
        self.requeue_job(peer_id);
        self.idle_peers.retain(|&id| id != peer_id);
        if let Some(tx) = self.worker_txs.remove(&peer_id) {
            let _ = tx.send(WorkerCommand::Disconnect);
        }
    }

    fn assign_jobs(&mut self) {
        if self.idle_peers.is_empty() {
            return;
        }
        let mut unassigned = VecDeque::new();
        while !self.idle_peers.is_empty() {
            let Some(job) = self.job_queue.pop_front() else {
                break;
            };
            let mut assigned = false;
            let requires_cf = matches!(&job, NetworkJob::FetchCFHeaders { .. } | NetworkJob::FetchCFilters { .. });
            
            let mut i = 0;
            while i < self.idle_peers.len() {
                let peer_id = self.idle_peers[i];
                let services = self.peer_services.get(&peer_id).copied().unwrap_or(0);
                
                if requires_cf && (services & primitives::network::NODE_COMPACT_FILTERS) == 0 {
                    i += 1;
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
            self.reject_peer(peer_id, "job timed out");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_manager(scan_from_height: u32, tracked_scripts: Vec<Vec<u8>>) -> PeerManager {
        let mut chain = ChainState::new();
        chain.best_block_height = 1002;
        chain.block_hashes = (1..=chain.best_block_height)
            .map(|height| {
                let mut hash = [0; 32];
                hash[..4].copy_from_slice(&height.to_le_bytes());
                hash
            })
            .collect();
        let (_, peer_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tui_tx, _) = watch::channel(TuiState::default());
        PeerManager::new(chain, Network::Mainnet, peer_rx, tui_tx, tracked_scripts, scan_from_height)
    }

    #[test]
    fn scan_skips_empty_scripts_and_heights_past_the_tip() {
        for mut manager in [scan_manager(1, vec![]), scan_manager(1003, vec![vec![0x51]])] {
            manager.start_filter_scan(Path::new(":memory:"));
            assert!(manager.job_queue.is_empty());
        }
    }

    #[test]
    fn scan_checkpoints_only_consecutive_complete_batches() {
        let mut manager = scan_manager(2, vec![vec![0x51]]);
        manager.start_filter_scan(Path::new(":memory:"));
        let hashes = manager.chain_state.block_hashes.clone();
        for (peer, first_height, last_height) in [(0, 2, 1001), (1, 1002, 1002)] {
            let job = manager.job_queue.pop_front().unwrap();
            assert!(matches!(
                job,
                NetworkJob::FetchCFilters { start_height, stop_hash }
                    if start_height == first_height && stop_hash == hashes[last_height - 1]
            ));
            manager.in_flight.insert(peer, (job, Instant::now()));
        }

        assert!(manager.receive_filter(1, hashes[1001], &[0]));
        assert!(manager.scan_store.as_ref().unwrap().load(&hashes).unwrap().is_none());
        // A peer that jumps straight to the stop hash must not finish the batch.
        assert!(manager.receive_filter(0, hashes[1000], &[0]));
        let retry = manager.job_queue.pop_front().unwrap();
        manager.in_flight.insert(2, (retry, Instant::now()));
        for hash in &hashes[1..1001] {
            manager.receive_filter(2, *hash, &[0]);
        }

        let (height, wallet) = manager.scan_store.as_ref().unwrap().load(&hashes).unwrap().unwrap();
        assert_eq!(height, 1002);
        assert_eq!(wallet, WalletState::default());
        assert!(manager.job_queue.is_empty());
    }
}
