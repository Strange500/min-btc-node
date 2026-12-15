use std::path::Path;

use bitcoin::hashes::{Hash, sha256};
use primitives::messages::BlockMessage;
use primitives::network::Network;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

const RETAINED_CHECKPOINTS: u32 = 16;
const RECENT_TRANSACTIONS: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Utxo {
    pub txid: [u8; 32],
    pub index: u32,
    pub value: u64,
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct WalletState {
    pub utxos: Vec<Utxo>,
    pub recent_transactions: Vec<String>,
    pub tx_count: u64,
}

impl WalletState {
    pub fn apply_block(&mut self, block: BlockMessage, scripts: &[Vec<u8>]) -> Vec<String> {
        let mut matches = Vec::new();
        for tx in block.transactions {
            let mut matched = false;
            for input in &tx.tx_in {
                if let Some(position) = self.utxos.iter().position(|utxo| {
                    utxo.txid == input.prev_txid.hash && utxo.index == input.prev_txid.index
                }) {
                    self.utxos.remove(position);
                    matched = true;
                }
            }

            let txid = tx.txid();
            for (index, output) in tx.tx_out.iter().enumerate() {
                if scripts.contains(&output.pk_script) {
                    self.utxos.push(Utxo { txid, index: index as u32, value: output.value as u64 });
                    matched = true;
                }
            }

            if matched {
                matches.push(format!("TX MATCH: {}", bitcoin::Txid::from_byte_array(txid)));
            }
        }

        self.tx_count += matches.len() as u64;
        self.recent_transactions.extend(matches.iter().cloned());
        let excess = self.recent_transactions.len().saturating_sub(RECENT_TRANSACTIONS);
        self.recent_transactions.drain(..excess);
        matches
    }
}

type StoreResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct ScanStore {
    connection: Connection,
    scan_id: [u8; 32],
}

impl ScanStore {
    pub fn open(path: &Path, network: Network, scripts: &[Vec<u8>], start_height: u32) -> StoreResult<Self> {
        let mut canonical_scripts: Vec<&[u8]> = scripts.iter().map(Vec::as_slice).collect();
        canonical_scripts.sort_unstable();
        canonical_scripts.dedup();
        let mut identity = network.genesis_hash().to_vec();
        identity.extend_from_slice(&start_height.to_le_bytes());
        for script in canonical_scripts {
            identity.extend_from_slice(&(script.len() as u64).to_le_bytes());
            identity.extend_from_slice(script);
        }
        let scan_id = sha256::Hash::hash(&identity).to_byte_array();

        let connection = Connection::open(path)?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS wallet_checkpoints (
                scan_id BLOB NOT NULL,
                height INTEGER NOT NULL,
                block_hash BLOB NOT NULL,
                wallet BLOB NOT NULL,
                UNIQUE(scan_id, height, block_hash)
            );
            CREATE INDEX IF NOT EXISTS wallet_checkpoints_scan ON wallet_checkpoints(scan_id);",
        )?;
        Ok(Self { connection, scan_id })
    }

    pub fn load(&self, block_hashes: &[[u8; 32]]) -> StoreResult<Option<(u32, WalletState)>> {
        let mut query = self.connection.prepare(
            "SELECT height, block_hash, wallet FROM wallet_checkpoints
             WHERE scan_id = ?1 ORDER BY height DESC",
        )?;
        let mut rows = query.query(params![self.scan_id])?;
        while let Some(row) = rows.next()? {
            let height: u32 = row.get(0)?;
            let hash: [u8; 32] = row.get(1)?;
            if height > 0 && block_hashes.get(height as usize - 1) == Some(&hash) {
                return Ok(Some((height, serde_json::from_slice(row.get_ref(2)?.as_blob()?)?)));
            }
        }
        Ok(None)
    }

    pub fn save(&mut self, height: u32, hash: [u8; 32], wallet: &WalletState) -> StoreResult<()> {
        let wallet = serde_json::to_vec(wallet)?;
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT OR REPLACE INTO wallet_checkpoints (scan_id, height, block_hash, wallet)
             VALUES (?1, ?2, ?3, ?4)",
            params![self.scan_id, height, hash, wallet],
        )?;
        transaction.execute(
            "DELETE FROM wallet_checkpoints WHERE scan_id = ?1 AND rowid NOT IN (
                SELECT rowid FROM wallet_checkpoints WHERE scan_id = ?1 ORDER BY rowid DESC LIMIT ?2
            )",
            params![self.scan_id, RETAINED_CHECKPOINTS],
        )?;
        transaction.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_latest_wallet_state_on_the_current_chain() {
        let mut store = ScanStore::open(Path::new(":memory:"), Network::Regtest, &[vec![1]], 1).unwrap();
        let wallet = WalletState {
            utxos: vec![Utxo { txid: [42; 32], index: 0, value: 100 }],
            recent_transactions: vec!["received".into()],
            tx_count: 1,
        };
        store.save(1, [1; 32], &wallet).unwrap();
        store.save(2, [2; 32], &WalletState::default()).unwrap();

        assert_eq!(store.load(&[[1; 32], [2; 32]]).unwrap(), Some((2, WalletState::default())));
        assert_eq!(store.load(&[[1; 32], [3; 32]]).unwrap(), Some((1, wallet)));
        assert_eq!(store.load(&[[4; 32], [3; 32]]).unwrap(), None);
    }

    #[test]
    fn scan_identity_normalizes_scripts_and_includes_network_and_start_height() {
        let path = Path::new(":memory:");
        let open = |network, scripts: &[Vec<u8>], height| {
            ScanStore::open(path, network, scripts, height).unwrap().scan_id
        };
        let base = open(Network::Regtest, &[vec![1], vec![2]], 1);
        assert_eq!(base, open(Network::Regtest, &[vec![2], vec![1], vec![2]], 1));
        assert_ne!(base, open(Network::Regtest, &[vec![1]], 1));
        assert_ne!(base, open(Network::Regtest, &[vec![1], vec![2]], 2));
        assert_ne!(base, open(Network::Signet, &[vec![1], vec![2]], 1));
    }
}
