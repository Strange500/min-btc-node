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
use crate::language::Language;
use crate::network::jobs::{JobResult, NetworkJob, PeerMessage, WorkerCommand};
use crate::tui::TuiState;
use crate::wallet::{ScanStore, WalletState};

const FILTER_BATCH_SIZE: u32 = 1000;
const FILTER_BATCHES_PER_PEER: usize = 3;

struct FilterBatch {
    end_height: u32,
    next_filter_height: u32,
    matches: VecDeque<(u32, [u8; 32])>,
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
    peer_limit: usize,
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
        peer_limit: usize,
        language: Language,
    ) -> Self {
        let tui_state = TuiState {
            language,
            network: match network {
                Network::Mainnet => "Mainnet",
                Network::Signet => "Signet",
                Network::Regtest => "Regtest",
            },
            tracking: !tracked_scripts.is_empty(),
            scan_from: scan_from_height,
            peer_limit,
            best_height: chain_state.best_block_height,
            target_height: chain_state.target_height,
            ..TuiState::default()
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
            peer_limit,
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
        let mut display_tick = tokio::time::interval(Duration::from_millis(250));
        display_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let refresh_delay = Duration::from_secs(30);
        let mut refresh = tokio::time::interval_at(Instant::now() + refresh_delay, refresh_delay);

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
                _ = display_tick.tick() => {
                    self.publish_wallet_progress();
                    continue;
                }
                _ = refresh.tick() => {
                    self.refresh_headers();
                }
            }

            self.assign_jobs();
            self.publish_wallet_progress();
        }
    }

    fn refresh_headers(&mut self) {
        let header_job_pending = self.job_queue.iter().chain(self.in_flight.values().map(|(job, _)| job))
            .any(|job| matches!(job, NetworkJob::FetchHeaders { .. }));
        if !self.batches.is_empty() || header_job_pending {
            return;
        }

        self.job_queue.push_back(NetworkJob::FetchHeaders {
            locator_hash: self.chain_state.get_locator_hash(self.network),
        });
    }

    fn publish_wallet_progress(&mut self) {
        let committed = self.tui_state.scanned_through
            .map_or(0, |height| height.saturating_sub(self.scan_from_height - 1));
        self.tui_state.filters_checked = committed + self.batches.iter()
            .map(|(&start, batch)| batch.next_filter_height - start)
            .sum::<u32>();
        self.tui_state.verifying_blocks = self.batches.first_key_value()
            .is_some_and(|(_, batch)| batch.block_pending);
        self.tui_state.filter_peers = self.peer_services.values()
            .filter(|&&services| services & primitives::network::NODE_COMPACT_FILTERS != 0)
            .count();
        let _ = self.tui_tx.send_if_modified(|previous| {
            if *previous == self.tui_state {
                return false;
            }
            previous.clone_from(&self.tui_state);
            true
        });
    }

    // Returns whether the event may need job dispatch or a TUI update.
    fn handle_peer_message(&mut self, msg: PeerMessage) -> bool {
        let lang = self.tui_state.language;
        match msg {
            PeerMessage::Connected { peer_id, address, target_height, services, worker_tx } => {
                self.tui_state.network_error = None;
                self.register_worker(peer_id, worker_tx);
                self.peer_services.insert(peer_id, services);
                if target_height > self.chain_state.target_height {
                    self.chain_state.target_height = target_height;
                    self.tui_state.target_height = target_height;
                }
                self.tui_state.connected_peers.push((
                    peer_id,
                    address,
                    lang.text("Connected", "Connecté").to_string(),
                ));
                self.log(match lang {
                    Language::En => format!("Peer {peer_id} connected"),
                    Language::Fr => format!("Pair {peer_id} connecté"),
                });
            }
            PeerMessage::Disconnected { peer_id } => {
                self.idle_peers.retain(|&id| id != peer_id);
                self.worker_txs.remove(&peer_id);
                self.peer_services.remove(&peer_id);
                self.tui_state.connected_peers.retain(|(id, _, _)| *id != peer_id);
                
                self.requeue_job(peer_id);
                self.log(match lang {
                    Language::En => format!("Peer {peer_id} disconnected"),
                    Language::Fr => format!("Pair {peer_id} déconnecté"),
                });
            }
            PeerMessage::Idle { peer_id } => self.mark_idle(peer_id),
            PeerMessage::JobCompleted { peer_id, result } => {
                let Some((job, _)) = self.in_flight.get(&peer_id) else {
                    return false;
                };
                if let (NetworkJob::FetchBlock { hash, .. }, JobResult::BlockFetched { block }) =
                    (job, &result)
                {
                    let merkle_root = bitcoin::merkle_tree::calculate_root(
                        block.transactions.iter().map(|tx| bitcoin::TxMerkleNode::from_byte_array(tx.txid())),
                    );
                    if block.header.get_hash() != *hash
                        || merkle_root.map(|root| root.to_byte_array()) != Some(block.header.merkle_root)
                    {
                        self.reject_peer(
                            peer_id,
                            lang.text(
                                "Unexpected block or invalid Merkle root",
                                "Bloc inattendu ou racine de Merkle invalide",
                            ),
                        );
                        return true;
                    }
                }
                let (job, _) = self.in_flight.remove(&peer_id).expect("peer had a job");
                self.mark_idle(peer_id);
                self.process_job_result(peer_id, job, result);
            }
            PeerMessage::FilterReceived { peer_id, block_hash, filter_bytes } => {
                return self.receive_filter(peer_id, block_hash, &filter_bytes);
            }
            PeerMessage::LogInfo(info) => self.log(info),
            PeerMessage::LogError(err) => self.log(err),
            PeerMessage::DiscoveryFailed(error) => {
                self.tui_state.network_error = Some(error.clone());
                self.log(error);
            }
        }
        true
    }

    fn process_job_result(&mut self, peer_id: usize, job: NetworkJob, result: JobResult) {
        let lang = self.tui_state.language;
        match result {
            JobResult::HeadersFetched { headers } => {
                let len = headers.len();
                let added = match self.chain_state.save_new_headers(&headers) {
                    Ok(added) => added,
                    Err(error) => {
                        self.tui_state.headers_ready = false;
                        self.log(format!(
                            "{} ({error})",
                            lang.text(
                                "Could not sync block headers",
                                "Échec de la synchronisation des en-têtes"
                            )
                        ));
                        return;
                    }
                };
                self.tui_state.best_height = self.chain_state.best_block_height;
                if added > 0 {
                    self.log(match lang {
                        Language::En => format!("Received {added} header(s) from peer {peer_id}"),
                        Language::Fr => format!("{added} en-tête(s) reçu(s) du pair {peer_id}"),
                    });
                }

                self.tui_state.headers_ready = added == 0 || len < 2000;
                if !self.tui_state.headers_ready {
                    self.refresh_headers();
                } else if !self.tui_state.scan_started {
                    self.start_filter_scan(Path::new("wallet_scan.sqlite3"));
                } else if self.tui_state.tracking {
                    self.queue_filter_batches();
                }
            }
            JobResult::BlockFetched { block } => {
                let NetworkJob::FetchBlock { height, .. } = job else {
                    return;
                };
                let Some(mut batch) = self.batches.first_entry() else {
                    return;
                };
                batch.get_mut().block_pending = false;
                self.wallet.apply_block(height, block, &self.tracked_scripts);
                self.update_wallet_view();
                self.advance_filter_scan();
            }
            JobResult::CFHeadersFetched { filter_hashes, start_height } => {
                let count = filter_hashes.len();
                self.log(match lang {
                    Language::En => format!("Received {count} filter hashes from peer {peer_id} starting at block {start_height}"),
                    Language::Fr => format!("{count} empreintes de filtres reçues du pair {peer_id} à partir du bloc {start_height}"),
                });
            }
            JobResult::TxBroadcasted => {}
        }
    }

    fn start_filter_scan(&mut self, path: &Path) {
        let lang = self.tui_state.language;
        if self.tracked_scripts.is_empty() {
            return;
        }

        self.tui_state.scan_started = true;
        match ScanStore::open(path, self.network, &self.tracked_scripts, self.scan_from_height) {
            Ok(store) => {
                match store.load(&self.chain_state.block_hashes) {
                    Ok(Some((height, wallet))) => {
                        self.next_batch_height = height + 1;
                        self.tui_state.scanned_through = Some(height);
                        self.wallet = wallet;
                        self.update_wallet_view();
                        self.log(format!(
                            "{} {height}",
                            lang.text("Resuming scan after block", "Analyse reprise après le bloc")
                        ));
                    }
                    Ok(None) => {}
                    Err(error) => self.persistence_failed(format!(
                        "{} ({error})",
                        lang.text(
                            "Could not resume the wallet scan",
                            "Reprise du portefeuille impossible"
                        )
                    )),
                }
                self.scan_store = Some(store);
            }
            Err(error) => self.persistence_failed(format!(
                "{} ({error})",
                lang.text(
                    "Wallet checkpoint unavailable",
                    "Sauvegarde du portefeuille indisponible"
                )
            )),
        }
        self.queue_filter_batches();
    }

    fn update_wallet_view(&mut self) {
        self.tui_state.balance_sats = Some(self.wallet.utxos.iter().map(|utxo| utxo.value).sum());
        self.tui_state.wallet_tx_count = self.wallet.tx_count;
        self.tui_state.activity.clone_from(&self.wallet.recent_transactions);
        self.tui_state.last_received.clone_from(&self.wallet.last_received);
    }

    fn persistence_failed(&mut self, message: String) {
        self.tui_state.persistence_issue = true;
        self.log(message);
    }

    fn queue_filter_batches(&mut self) {
        // Keep work queued while completed batches wait for an earlier wallet checkpoint.
        // The worker pool still limits the number of simultaneous requests.
        let window = self.peer_limit * FILTER_BATCHES_PER_PEER;
        while self.batches.len() < window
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
        let lang = self.tui_state.language;
        let Some((NetworkJob::FetchCFilters { start_height, .. }, activity)) =
            self.in_flight.get_mut(&peer_id)
        else {
            return false;
        };
        let batch = self.batches.get_mut(start_height).expect("an in-flight scan has a batch");
        let height = batch.next_filter_height;
        if self.chain_state.block_hashes[height as usize - 1] != hash {
            self.reject_peer(
                peer_id,
                lang.text(
                    "Compact filter arrived out of order",
                    "Filtre compact reçu dans le désordre",
                ),
            );
            return true;
        }

        let Some(matched) = GCSFilter::new(bytes)
            .ok()
            .and_then(|filter| filter.checked_match_any(&hash, &self.tracked_scripts))
        else {
            self.reject_peer(
                peer_id,
                lang.text("Malformed compact filter", "Filtre compact mal formé"),
            );
            return true;
        };

        if matched {
            batch.matches.push_back((height, hash));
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
        let lang = self.tui_state.language;
        while let Some(mut entry) = self.batches.first_entry() {
            let batch = entry.get_mut();
            if batch.next_filter_height <= batch.end_height || batch.block_pending {
                break;
            }
            // Only download matched blocks for the oldest batch, one at a time.
            // Applying them in height order also keeps the block buffer bounded.
            if let Some((height, hash)) = batch.matches.pop_front() {
                batch.block_pending = true;
                self.job_queue.push_front(NetworkJob::FetchBlock { height, hash });
                break;
            }

            let height = entry.remove().end_height;
            self.tui_state.scanned_through = Some(height);
            if self.tui_state.balance_sats.is_none() {
                self.update_wallet_view();
            }
            let hash = self.chain_state.block_hashes[height as usize - 1];
            if let Some(store) = &mut self.scan_store {
                if let Err(error) = store.save(height, hash, &self.wallet) {
                    self.persistence_failed(format!(
                        "{} {height} ({error})",
                        lang.text(
                            "Could not save checkpoint at block",
                            "Sauvegarde impossible au bloc"
                        )
                    ));
                } else {
                    self.tui_state.persistence_issue = false;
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
            self.update_peer_status(
                peer_id,
                self.tui_state
                    .language
                    .text("Available", "Disponible")
                    .to_string(),
            );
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
        let lang = self.tui_state.language;
        self.log(match lang {
            Language::En => format!("Peer {peer_id} · {reason}. Retrying the request."),
            Language::Fr => format!("Pair {peer_id} · {reason}. Nouvelle tentative."),
        });
        self.requeue_job(peer_id);
        self.idle_peers.retain(|&id| id != peer_id);
        if let Some(tx) = self.worker_txs.remove(&peer_id) {
            let _ = tx.send(WorkerCommand::Disconnect);
        }
    }

    fn assign_jobs(&mut self) {
        let lang = self.tui_state.language;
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
                            NetworkJob::FetchHeaders { .. } => {
                                lang.text("Headers", "En-têtes").to_string()
                            }
                            NetworkJob::FetchBlock { .. } => lang
                                .text("Verifying a block", "Vérification d’un bloc")
                                .to_string(),
                            NetworkJob::BroadcastTx { .. } => lang
                                .text("Broadcasting a transaction", "Diffusion d’une transaction")
                                .to_string(),
                            NetworkJob::FetchCFHeaders { .. } => lang
                                .text("Filter headers", "En-têtes des filtres")
                                .to_string(),
                            NetworkJob::FetchCFilters { .. } => lang
                                .text("Scanning compact filters", "Analyse des filtres")
                                .to_string(),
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
        let lang = self.tui_state.language;
        let now = Instant::now();
        let mut timed_out = Vec::new();

        for (&peer_id, (_, start_time)) in self.in_flight.iter() {
            if now.duration_since(*start_time) > Duration::from_secs(5) {
                timed_out.push(peer_id);
            }
        }

        for peer_id in timed_out {
            self.reject_peer(
                peer_id,
                lang.text("Request timed out", "Délai de réponse dépassé"),
            );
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

    fn scan_manager(best_height: u32, scan_from_height: u32, tracked_scripts: Vec<Vec<u8>>, peers: usize) -> PeerManager {
        let mut chain = ChainState::new();
        chain.best_block_height = best_height;
        chain.block_hashes = (1..=chain.best_block_height)
            .map(|height| {
                let mut hash = [0; 32];
                hash[..4].copy_from_slice(&height.to_le_bytes());
                hash
            })
            .collect();
        let (_, peer_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tui_tx, _) = watch::channel(TuiState::default());
        PeerManager::new(
            chain,
            Network::Mainnet,
            peer_rx,
            tui_tx,
            tracked_scripts,
            scan_from_height,
            peers,
            Language::En,
        )
    }

    #[test]
    fn scan_skips_empty_scripts_and_heights_past_the_tip() {
        for mut manager in [scan_manager(1002, 1, vec![], 3), scan_manager(1002, 1003, vec![vec![0x51]], 3)] {
            manager.start_filter_scan(Path::new(":memory:"));
            assert!(manager.job_queue.is_empty());
        }
    }

    #[test]
    fn idle_peer_can_scan_ahead_within_the_window() {
        let mut manager = scan_manager(7000, 1, vec![vec![0x51]], 2);
        manager.start_filter_scan(Path::new(":memory:"));
        assert_eq!(manager.batches.len(), 6);

        let mut workers = Vec::new();
        for peer_id in 0..2 {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            manager.register_worker(peer_id, tx);
            manager.peer_services.insert(peer_id, primitives::network::NODE_COMPACT_FILTERS);
            manager.mark_idle(peer_id);
            workers.push(rx);
        }
        manager.assign_jobs();
        assert!(matches!(workers[0].try_recv(), Ok(WorkerCommand::ExecuteJob(
            NetworkJob::FetchCFilters { start_height: 1, .. }
        ))));

        let hashes = manager.chain_state.block_hashes.clone();
        for start_height in (1001..=5001).step_by(1000) {
            assert!(matches!(workers[1].try_recv(), Ok(WorkerCommand::ExecuteJob(
                NetworkJob::FetchCFilters { start_height: start, .. }
            )) if start == start_height));
            let offset = start_height as usize - 1;
            for hash in &hashes[offset..offset + 1000] {
                manager.receive_filter(1, *hash, &[0]);
            }
            manager.assign_jobs();
        }

        assert_eq!(manager.tui_state.scanned_through, None);
        assert_eq!(manager.batches.len(), 6);
        assert!(workers[1].try_recv().is_err());

        for hash in &hashes[..1000] {
            manager.receive_filter(0, *hash, &[0]);
        }
        manager.assign_jobs();
        assert_eq!(manager.tui_state.scanned_through, Some(6000));
        assert!(matches!(workers[1].try_recv(), Ok(WorkerCommand::ExecuteJob(
            NetworkJob::FetchCFilters { start_height: 6001, .. }
        ))));
    }

    #[test]
    fn scan_checkpoints_only_consecutive_complete_batches() {
        let mut manager = scan_manager(1002, 2, vec![vec![0x51]], 3);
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
