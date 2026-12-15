use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use bitcoin::{
    block::Header,
    blockdata::constants::genesis_block,
    consensus::{deserialize, params::Params, serialize},
    hashes::Hash,
    pow::{CompactTarget, Work},
};
use primitives::{messages::BlockHeader, network::Network};

use crate::watch_profile::bitcoin_network;

const HEADERS_PER_REPLY: usize = 2000;
const HEADER_SIZE: u64 = 80;

pub struct ChainState {
    path: PathBuf,
    params: Params,
    genesis: Header,
    headers: Vec<Header>,
    heights: HashMap<[u8; 32], usize>,
    candidate: Option<Branch>,
    pub best_block_height: u32,
    pub target_height: u32,
    pub block_hashes: Vec<[u8; 32]>,
}

struct Branch {
    fork_height: usize,
    headers: Vec<Header>,
}

#[derive(Default)]
pub struct HeaderUpdate {
    pub added: usize,
    pub reorganized: bool,
    pub more: bool,
}

impl ChainState {
    pub fn new(network: Network, path: impl Into<PathBuf>) -> Self {
        let params = Params::new(bitcoin_network(network));
        let genesis = genesis_block(&params).header;
        Self {
            path: path.into(),
            params,
            genesis,
            headers: Vec::new(),
            heights: HashMap::new(),
            candidate: None,
            best_block_height: 0,
            target_height: 0,
            block_hashes: Vec::new(),
        }
    }

    pub fn load_headers(&mut self) -> io::Result<usize> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        let count = file.metadata()?.len() / HEADER_SIZE;
        let mut reader = BufReader::new(file);
        let mut bytes = [0; HEADER_SIZE as usize];
        let mut loaded = Vec::new();
        for index in 0..count {
            reader.read_exact(&mut bytes)?;
            let header = decode(&bytes)?;
            self.validate_header(&header, index as usize + 1, |height| {
                if height == 0 {
                    self.genesis
                } else {
                    loaded[height - 1]
                }
            })?;
            loaded.push(header);
        }
        self.install(0, loaded);
        Ok(self.headers.len())
    }

    pub fn locator(&self) -> Vec<[u8; 32]> {
        let mut hashes = Vec::new();
        let mut height = self.headers.len();
        if let Some(branch) = &self.candidate {
            if let Some(tip) = branch.headers.last() {
                hashes.push(tip.block_hash().to_byte_array());
            }
            height = branch.fork_height;
        }
        let mut step = 1;
        while height > 0 {
            hashes.push(self.block_hashes[height - 1]);
            height = height.saturating_sub(step);
            if hashes.len() >= 10 {
                step *= 2;
            }
        }
        hashes.push(self.genesis.block_hash().to_byte_array());
        hashes
    }

    pub fn accept_headers(&mut self, headers: &[BlockHeader]) -> io::Result<HeaderUpdate> {
        if headers.is_empty() {
            self.candidate = None;
            return Ok(HeaderUpdate::default());
        }
        if headers.len() > HEADERS_PER_REPLY {
            return Err(invalid("too many headers in one response"));
        }

        let parent = headers[0].prev_block;
        let mut branch = if self.candidate.as_ref().is_some_and(|candidate| {
            candidate
                .headers
                .last()
                .is_some_and(|tip| tip.block_hash().to_byte_array() == parent)
        }) {
            self.candidate.take().expect("candidate tip matched")
        } else {
            // A response anchored to the active chain supersedes an unfinished candidate.
            self.candidate = None;
            let fork_height = if parent == self.genesis.block_hash().to_byte_array() {
                0
            } else {
                *self
                    .heights
                    .get(&parent)
                    .ok_or_else(|| invalid("unknown header parent"))?
            };
            Branch {
                fork_height,
                headers: Vec::new(),
            }
        };

        for incoming in headers {
            let header = decode(&incoming.as_bytes())?;
            let height = branch.fork_height + branch.headers.len() + 1;
            self.validate_header(&header, height, |height| {
                if height == 0 {
                    self.genesis
                } else if height <= branch.fork_height {
                    self.headers[height - 1]
                } else {
                    branch.headers[height - branch.fork_height - 1]
                }
            })?;
            branch.headers.push(header);
        }

        let more = headers.len() == HEADERS_PER_REPLY;
        let old_suffix = &self.headers[branch.fork_height..];
        if chain_work(&branch.headers) <= chain_work(old_suffix) {
            if more {
                self.candidate = Some(branch);
            }
            return Ok(HeaderUpdate {
                more,
                ..HeaderUpdate::default()
            });
        }

        let mut fork_height = branch.fork_height;
        // A locator response can repeat some headers already present on our chain.
        let common = old_suffix
            .iter()
            .zip(&branch.headers)
            .take_while(|(old, new)| old == new)
            .count();
        fork_height += common;
        let mut new_headers = branch.headers;
        new_headers.drain(..common);
        let reorganized = fork_height < self.headers.len();
        if reorganized {
            self.replace_headers(fork_height, &new_headers)?;
        } else {
            self.append_headers(&new_headers)?;
        }
        let added = new_headers.len();
        self.install(fork_height, new_headers);
        Ok(HeaderUpdate {
            added,
            reorganized,
            more,
        })
    }

    fn header_path(&self) -> &Path {
        self.path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }

    fn replace_headers(&self, fork_height: usize, suffix: &[Header]) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.header_path())?;
        let mut writer = BufWriter::new(file.as_file_mut());
        write_headers(
            &mut writer,
            self.headers[..fork_height].iter().chain(suffix),
        )?;
        writer.flush()?;
        drop(writer);
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }

    fn append_headers(&self, headers: &[Header]) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let offset = self.headers.len() as u64 * HEADER_SIZE;
        file.set_len(offset)?;
        let result = (|| {
            let mut writer = BufWriter::new(&mut file);
            write_headers(&mut writer, headers.iter())?;
            writer.flush()
        })()
        .and_then(|_| file.sync_data());
        if result.is_err() {
            file.set_len(offset)?;
        }
        result
    }

    fn install(&mut self, fork_height: usize, headers: Vec<Header>) {
        for hash in self.block_hashes.drain(fork_height..) {
            self.heights.remove(&hash);
        }
        self.headers.truncate(fork_height);
        for header in headers {
            let hash = header.block_hash().to_byte_array();
            self.headers.push(header);
            self.block_hashes.push(hash);
            self.heights.insert(hash, self.headers.len());
        }
        self.best_block_height = self.headers.len() as u32;
    }

    fn validate_header(
        &self,
        header: &Header,
        height: usize,
        at: impl Fn(usize) -> Header,
    ) -> io::Result<()> {
        let prev = at(height - 1);
        if header.prev_blockhash != prev.block_hash() {
            return Err(invalid(
                "block headers are not connected to the selected network",
            ));
        }
        let interval = self.params.difficulty_adjustment_interval() as usize;
        let mut target = prev.bits;
        if height.is_multiple_of(interval) {
            let first = at(height - interval);
            let elapsed = u64::from(prev.time.saturating_sub(first.time));
            target = CompactTarget::from_next_work_required(prev.bits, elapsed, &self.params);
        } else if self.params.allow_min_difficulty_blocks {
            let min = self.params.max_attainable_target.to_compact_lossy();
            if u64::from(header.time) > u64::from(prev.time) + 2 * self.params.pow_target_spacing {
                target = min;
            } else {
                let mut ancestor = height - 1;
                while !ancestor.is_multiple_of(interval) && at(ancestor).bits == min {
                    ancestor -= 1;
                }
                target = at(ancestor).bits;
            }
        }
        if header.bits != target || header.validate_pow(target.into()).is_err() {
            return Err(invalid("invalid block header proof of work or difficulty"));
        }
        let mut timestamps = [0; 11];
        let depth = height.min(timestamps.len());
        for (index, time) in timestamps[..depth].iter_mut().enumerate() {
            *time = at(height - 1 - index).time;
        }
        timestamps[..depth].sort_unstable();
        if header.time <= timestamps[depth / 2] {
            return Err(invalid("block header is older than its median past time"));
        }
        Ok(())
    }
}

fn chain_work(headers: &[Header]) -> Work {
    headers
        .iter()
        .fold(Work::from_le_bytes([0; 32]), |total, header| {
            total + header.work()
        })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn decode(bytes: &[u8]) -> io::Result<Header> {
    deserialize(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn write_headers<'a>(
    writer: &mut impl Write,
    headers: impl Iterator<Item = &'a Header>,
) -> io::Result<()> {
    for header in headers {
        writer.write_all(&serialize(header))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mine(prev: Header, tag: u8) -> Header {
        let mut header = Header {
            version: bitcoin::block::Version::ONE,
            prev_blockhash: prev.block_hash(),
            merkle_root: bitcoin::TxMerkleNode::from_byte_array([tag; 32]),
            time: prev.time + 600,
            bits: prev.bits,
            nonce: 0,
        };
        while header.validate_pow(header.bits.into()).is_err() {
            header.nonce += 1;
        }
        header
    }

    fn envelope(headers: &[Header]) -> Vec<BlockHeader> {
        headers
            .iter()
            .map(|header| BlockHeader::read_from_disk(&mut serialize(header).as_slice()).unwrap())
            .collect()
    }

    #[test]
    fn accepts_the_heavier_fork_and_restores_it_from_disk() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("headers.dat");
        let mut chain = ChainState::new(Network::Regtest, &path);
        let first = mine(chain.genesis, 1);
        let original_tip = mine(first, 2);
        let new_second = mine(first, 3);
        let new_tip = mine(new_second, 4);

        assert_eq!(
            chain
                .accept_headers(&envelope(&[first, original_tip]))
                .unwrap()
                .added,
            2
        );
        assert_eq!(
            chain
                .accept_headers(&envelope(&[new_second]))
                .unwrap()
                .added,
            0
        );
        let update = chain
            .accept_headers(&envelope(&[new_second, new_tip]))
            .unwrap();
        assert!(update.reorganized);
        assert_eq!(chain.best_block_height, 3);

        let mut restored = ChainState::new(Network::Regtest, &path);
        assert_eq!(restored.load_headers().unwrap(), 3);
        assert_eq!(restored.block_hashes, chain.block_hashes);
        assert_eq!(restored.locator()[0], new_tip.block_hash().to_byte_array());
        assert!(
            ChainState::new(Network::Mainnet, &path)
                .load_headers()
                .is_err()
        );
    }

    #[test]
    fn invalid_header_in_batch_does_not_write_its_valid_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("headers.dat");
        let mut chain = ChainState::new(Network::Regtest, &path);
        let first = mine(chain.genesis, 1);
        let unrelated = mine(chain.genesis, 2);
        assert!(
            chain
                .accept_headers(&envelope(&[first, unrelated]))
                .is_err()
        );
        assert!(!path.exists());
        assert!(chain.block_hashes.is_empty());
    }
}
