use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::io::{self, BufReader, BufWriter, Write};

use primitives::messages::{BlockHeader, BlockMessage};
use primitives::network::Network;

/// Represents the global state of the downloaded blockchain.
///
/// This state is kept entirely in memory and is backed periodically to disk 
/// via `headers.dat`. It tracks the best known block hash and the target height 
/// of the chain.
pub struct ChainState {
    pub best_block_hash: [u8; 32],
    pub best_block_height: u32,
    pub target_height: u32,
    pub header_cache: HashMap<[u8; 32], BlockHeader>,
}

impl ChainState {
    pub fn new() -> Self {
        ChainState {
            best_block_hash: [0u8; 32],
            best_block_height: 0,
            target_height: 0,
            header_cache: HashMap::new(),
        }
    }

    pub fn load_headers(&mut self) -> io::Result<usize> {
        let file = match std::fs::File::open("headers.dat") {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut reader = BufReader::new(file);
        
        let mut loaded = 0;
        
        loop {
            match BlockHeader::read_from_disk(&mut reader) {
                Ok(header) => {
                    let hash = header.get_hash();
                    self.header_cache.insert(hash, header);
                    self.best_block_hash = hash;
                    loaded += 1;
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e),
            }
        }
        
        self.best_block_height = loaded;
        Ok(loaded as usize)
    }

    pub fn save_new_headers(&mut self, headers: &[BlockHeader]) -> io::Result<usize> {
        let mut added = 0;
        
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("headers.dat")?;
        let mut writer = BufWriter::new(file);

        // verify and save the new headers to the chain state
        for header in headers {
            let hash = header.get_hash();
            if self.header_cache.contains_key(&hash) {
                continue;
            }

            let prev_header = self.header_cache.get(&header.prev_block);
            if !self.verify_block_header(header, prev_header) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid block header"));
            }
            
            header.write_to_disk(&mut writer)?;
            
            self.header_cache.insert(hash, header.clone());
            self.best_block_hash = hash;
            self.best_block_height += 1;
            added += 1;
        }
        
        writer.flush()?;
        Ok(added)
    }

    pub fn save_block(&self, block: &BlockMessage, net: Network) -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("blocks.dat")?;
            
        let mut payload = Vec::new();
        block.write_to_disk(&mut payload)?;
        
        file.write_all(&net.magic())?;
        file.write_all(&(payload.len() as u32).to_le_bytes())?;
        file.write_all(&payload)?;
        
        Ok(())
    }

    fn verify_block_header(&self, header: &BlockHeader, prev_header: Option<&BlockHeader>) -> bool {
        // Check proof of work
        if !header.check_proof_of_work() {
            return false;
        }

        // If there's a previous header, check the linkage
        if let Some(prev) = prev_header {
            if header.prev_block != prev.get_hash() {
                return false;
            }
        }

        true
    }

    pub fn get_locator_hash(&self, network: Network) -> [u8; 32] {
        if self.best_block_hash == [0u8; 32] {
            network.genesis_hash()
        } else {
            self.best_block_hash
        }
    }
}

/// Global thread-safe singleton representing the node's blockchain state.
pub static CHAIN_STATE: LazyLock<Mutex<ChainState>> = LazyLock::new(|| {
    Mutex::new(ChainState::new())
});
