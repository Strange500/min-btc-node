use std::io::{self, Read, Write};
use crate::codec::{read_varint, write_varint};
use crate::messages::TxMessage;

#[derive(Debug, Clone)]
pub struct BlockMessage {
    pub header: BlockHeader,
    pub transactions: Vec<TxMessage>,
}

impl BlockMessage {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let header = BlockHeader::read_from_disk(reader)?;
        let tx_count = read_varint(reader)?;
        let mut transactions = Vec::with_capacity(tx_count as usize);
        for _ in 0..tx_count {
            transactions.push(TxMessage::read(reader)?);
        }
        Ok(BlockMessage { header, transactions })
    }

    pub fn write_to_disk(&self, writer: &mut impl Write) -> io::Result<()> {
        self.header.write_to_disk(writer)?;
        write_varint(writer, self.transactions.len() as u64)?;
        for tx in &self.transactions {
            writer.write_all(&tx.encode())?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct BlockHeader {
    pub version: i32,
    pub prev_block: [u8; 32],
    pub merkle_root: [u8; 32],
    pub timestamp: u32,
    pub bits: u32,
    pub nonce: u32,
}

impl BlockHeader {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let mut buf4 = [0u8; 4];

        reader.read_exact(&mut buf4)?;
        let version = i32::from_le_bytes(buf4);
        
        let mut prev_block = [0u8; 32];
        reader.read_exact(&mut prev_block)?;
        
        let mut merkle_root = [0u8; 32];
        reader.read_exact(&mut merkle_root)?;
        
        reader.read_exact(&mut buf4)?;
        let timestamp = u32::from_le_bytes(buf4);
        
        reader.read_exact(&mut buf4)?;
        let bits = u32::from_le_bytes(buf4);
        
        reader.read_exact(&mut buf4)?;
        let nonce = u32::from_le_bytes(buf4);
        
        let _ = read_varint(reader)?; // discard txn_count
        
        Ok(BlockHeader {
            version,
            prev_block,
            merkle_root,
            timestamp,
            bits,
            nonce,
        })
    }

    pub fn read_from_disk(reader: &mut impl Read) -> io::Result<Self> {
        let mut buf4 = [0u8; 4];

        reader.read_exact(&mut buf4)?;
        let version = i32::from_le_bytes(buf4);
        
        let mut prev_block = [0u8; 32];
        reader.read_exact(&mut prev_block)?;
        
        let mut merkle_root = [0u8; 32];
        reader.read_exact(&mut merkle_root)?;
        
        reader.read_exact(&mut buf4)?;
        let timestamp = u32::from_le_bytes(buf4);
        
        reader.read_exact(&mut buf4)?;
        let bits = u32::from_le_bytes(buf4);
        
        reader.read_exact(&mut buf4)?;
        let nonce = u32::from_le_bytes(buf4);
        
        Ok(BlockHeader {
            version,
            prev_block,
            merkle_root,
            timestamp,
            bits,
            nonce,
        })
    }

    pub fn as_bytes(&self) -> [u8; 80] {
        let mut raw_header = [0u8; 80];
        raw_header[0..4].copy_from_slice(&self.version.to_le_bytes());
        raw_header[4..36].copy_from_slice(&self.prev_block);
        raw_header[36..68].copy_from_slice(&self.merkle_root);
        raw_header[68..72].copy_from_slice(&self.timestamp.to_le_bytes());
        raw_header[72..76].copy_from_slice(&self.bits.to_le_bytes());
        raw_header[76..80].copy_from_slice(&self.nonce.to_le_bytes());
        raw_header
    }

    pub fn write_to_disk(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.as_bytes())
    }

    pub fn get_hash(&self) -> [u8; 32] {
        crate::transaction::double_sha256(&self.as_bytes())
    }

    pub fn get_target_bytes(&self) -> [u8; 32] {
        let mut target = [0u8; 32];
        let exponent = (self.bits >> 24) as usize;
        let mantissa = self.bits & 0x00ff_ffff;
        
        if (3..=32).contains(&exponent) {
            target[exponent - 1] = (mantissa >> 16) as u8;
            target[exponent - 2] = (mantissa >> 8) as u8;
            target[exponent - 3] = mantissa as u8;
        }
        target
    }

    pub fn check_proof_of_work(&self) -> bool {
        let hash_le = self.get_hash();
        let target = self.get_target_bytes();
        
        hash_le.iter().rev().le(target.iter().rev())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proof_of_work_valid_huge_target() {
        let header = BlockHeader {
            version: 1,
            prev_block: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: 1234567890,
            bits: 0x20ffffff, // Exponent 32, Mantissa 0xffffff -> unimaginably huge target
            nonce: 0,
        };
        assert!(header.check_proof_of_work(), "PoW should be valid against a max target");
    }

    #[test]
    fn test_proof_of_work_invalid_tiny_target() {
        let header = BlockHeader {
            version: 1,
            prev_block: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: 1234567890,
            bits: 0x03000000, // Exponent 3, Mantissa 0 -> Target is 0
            nonce: 0,
        };
        assert!(!header.check_proof_of_work(), "PoW should be invalid against a 0 target");
    }

    #[test]
    fn test_block_header_read() {
        let mut payload = vec![0u8; 80];
        payload[0..4].copy_from_slice(&2i32.to_le_bytes());
        payload.push(0); // txn_count (varint 0)
        let mut cursor = std::io::Cursor::new(payload);
        let header = BlockHeader::read(&mut cursor).unwrap();
        assert_eq!(header.version, 2);
        assert_eq!(header.prev_block, [0u8; 32]);
        assert_eq!(header.merkle_root, [0u8; 32]);
        assert_eq!(header.timestamp, 0);
        assert_eq!(header.bits, 0);
        assert_eq!(header.nonce, 0);
    }
}

/// An iterator that sequentially parses `BlockMessage`s from a `blocks.dat` file 
/// formatted with Network Magic bytes and Block Sizes (Bitcoin Core standard).
pub struct BlockIterator<R: Read> {
    reader: R,
    network_magic: [u8; 4],
}

impl<R: Read> BlockIterator<R> {
    pub fn new(reader: R, network_magic: [u8; 4]) -> Self {
        BlockIterator { reader, network_magic }
    }
}

impl<R: Read> Iterator for BlockIterator<R> {
    type Item = io::Result<BlockMessage>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut magic = [0u8; 4];
        
        // Scan for the next magic bytes
        loop {
            match self.reader.read_exact(&mut magic) {
                Ok(_) => {
                    if magic == self.network_magic {
                        break;
                    }
                }
                Err(ref e) if e.kind() == io::ErrorKind::UnexpectedEof => return None,
                Err(e) => return Some(Err(e)),
            }
        }
        
        // Read block size
        let mut size_buf = [0u8; 4];
        if let Err(e) = self.reader.read_exact(&mut size_buf) {
            return Some(Err(e));
        }
        let size = u32::from_le_bytes(size_buf);
        
        // Read the exact payload to avoid parsing runaways
        let mut payload = vec![0u8; size as usize];
        if let Err(e) = self.reader.read_exact(&mut payload) {
            return Some(Err(e));
        }
        
        // Parse the block from the bounded payload
        let mut cursor = io::Cursor::new(payload);
        match BlockMessage::read(&mut cursor) {
            Ok(block) => Some(Ok(block)),
            Err(e) => Some(Err(e)),
        }
    }
}
