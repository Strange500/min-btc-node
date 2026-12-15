//! Low-level parsing and serialization of Bitcoin network payloads.
//!
//! This module defines the raw data structures corresponding to each Bitcoin P2P message
//! (e.g., `version`, `getheaders`, `tx`, `inv`). It provides byte-level `read()` and
//! `write()` methods for moving these structures directly onto the TCP socket.

use std::io::{self, Read, Write};
use crate::network::{Network, PROTOCOL_VERSION, NODE_COMPACT_FILTERS, NODE_WITNESS};
use crate::codec::{read_varint, write_varint};
use std::time::{SystemTime, UNIX_EPOCH};

/// Represents the `version` network message payload.
///
/// Sent immediately upon connecting to a peer to negotiate protocol version
/// and share basic identity metrics (like height and user-agent).
#[derive(Debug, Clone)]
pub struct VersionMessage {
    pub version: i32,
    pub services: u64,
    pub timestamp: i64,
    pub addr_recv: [u8; 26],
    pub addr_from: [u8; 26],
    pub nonce: u64,
    pub user_agent: String,
    pub start_height: i32,
    pub relay: u8,
}

impl VersionMessage {
    pub fn new(net: Network) -> Self {
        let mut addr_recv = [0u8; 26];
        addr_recv[8..24].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1]);
        addr_recv[24..26].copy_from_slice(&net.default_port().to_be_bytes());

        let mut addr_from = [0u8; 26];
        addr_from[8..24].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1]);
        addr_from[24..26].copy_from_slice(&0u16.to_be_bytes());

        VersionMessage {
            version: PROTOCOL_VERSION,
            services: 0,
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
            addr_recv,
            addr_from,
            nonce: 123456789,
            user_agent: "/mini-node:0.1/".to_string(),
            start_height: 0,
            relay: 0,
        }
    }
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.version.to_le_bytes())?;
        writer.write_all(&self.services.to_le_bytes())?;
        writer.write_all(&self.timestamp.to_le_bytes())?;
        writer.write_all(&self.addr_recv)?;
        writer.write_all(&self.addr_from)?;
        writer.write_all(&self.nonce.to_le_bytes())?;
        
        let ua_bytes = self.user_agent.as_bytes();
        writer.write_all(&[ua_bytes.len() as u8])?;
        writer.write_all(ua_bytes)?;
        
        writer.write_all(&self.start_height.to_le_bytes())?;
        writer.write_all(&[self.relay])?;
        Ok(())
    }

    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let mut buf4 = [0u8; 4];
        let mut buf8 = [0u8; 8];
        let mut buf1 = [0u8; 1];

        reader.read_exact(&mut buf4)?;
        let version = i32::from_le_bytes(buf4);

        reader.read_exact(&mut buf8)?;
        let services = u64::from_le_bytes(buf8);

        reader.read_exact(&mut buf8)?;
        let timestamp = i64::from_le_bytes(buf8);
        
        let mut addr_recv = [0u8; 26];
        reader.read_exact(&mut addr_recv)?;
        
        let mut addr_from = [0u8; 26];
        reader.read_exact(&mut addr_from)?;
        
        reader.read_exact(&mut buf8)?;
        let nonce = u64::from_le_bytes(buf8);
        
        reader.read_exact(&mut buf1)?;
        let ua_len = buf1[0] as usize;
        let mut ua_bytes = vec![0u8; ua_len];
        reader.read_exact(&mut ua_bytes)?;
        let user_agent = String::from_utf8_lossy(&ua_bytes).into_owned();
        
        reader.read_exact(&mut buf4)?;
        let start_height = i32::from_le_bytes(buf4);
        
        reader.read_exact(&mut buf1)?;
        let relay = buf1[0];
        
        Ok(VersionMessage {
            version,
            services,
            timestamp,
            addr_recv,
            addr_from,
            nonce,
            user_agent,
            start_height,
            relay,
        })
    }
}

#[derive(Debug, Clone)]
pub struct GetHeadersMessage {
    pub version: u32,
    pub hash_count: u64,
    pub block_locator_hashes: Vec<[u8; 32]>,
    pub stop_hash: [u8; 32],
}

impl GetHeadersMessage {
    pub fn new(locator_hash: [u8; 32]) -> Self {
        GetHeadersMessage {
            version: PROTOCOL_VERSION as u32,
            hash_count: 1,
            block_locator_hashes: vec![locator_hash],
            stop_hash: [0u8; 32],
        }
    }
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.version.to_le_bytes())?;
        write_varint(writer, self.hash_count)?;
        for hash in &self.block_locator_hashes {
            writer.write_all(hash)?;
        }
        writer.write_all(&self.stop_hash)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct HeadersMessage {
    pub headers: Vec<BlockHeader>,
}

pub use crate::block::{BlockHeader, BlockMessage};

impl HeadersMessage {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let count = read_varint(reader)?;
        if count > 2000 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too many block headers"));
        }
        let mut headers = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let header = BlockHeader::read(reader)?;
            headers.push(header);
        }
        Ok(HeadersMessage { headers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_inv_message_deserialization() {
        let mut buffer = Vec::new();
        crate::codec::write_varint(&mut buffer, 2).unwrap();
        buffer.extend_from_slice(&1u32.to_le_bytes());
        buffer.extend_from_slice(&[1u8; 32]);
        buffer.extend_from_slice(&999u32.to_le_bytes());
        buffer.extend_from_slice(&[2u8; 32]);

        let mut cursor = std::io::Cursor::new(buffer);
        let decoded = InvMessage::read(&mut cursor).unwrap();

        assert_eq!(decoded.inventory.len(), 2);
        assert_eq!(decoded.inventory[0].inv_type, ObjectType::MsgTx);
        assert_eq!(decoded.inventory[0].hash, [1u8; 32]);
        assert_eq!(decoded.inventory[1].inv_type, ObjectType::Unknown(999));
        assert_eq!(decoded.inventory[1].hash, [2u8; 32]);
    }

    #[test]
    fn test_inv_message_exceeds_limit_read() {
        // Construct a raw var_int of 50,001 (which is 0xfd, 0x51, 0xc3 in little-endian format)
        // Actually, let's just use the `write_varint` helper directly if it's available,
        // or just manually craft a small payload.
        let mut buffer = Vec::new();
        crate::codec::write_varint(&mut buffer, 50_001).unwrap();
        
        let mut cursor = std::io::Cursor::new(buffer);
        let result = InvMessage::read(&mut cursor);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn test_getdata_message_serialization() {
        let inv = InventoryVector {
            inv_type: ObjectType::MsgTx,
            hash: [0x42; 32],
        };
        let getdata = GetDataMessage {
            inventory: vec![inv.clone(), inv.clone()],
        };
        
        let mut buffer = Vec::new();
        getdata.write(&mut buffer).unwrap();
        
        // 1 byte for varint (2 elements) + 2 * (4 bytes type + 32 bytes hash)
        assert_eq!(buffer.len(), 1 + 2 * 36);
        assert_eq!(buffer[0], 2); // count = 2
        
        // First entry
        assert_eq!(&buffer[1..5], &1u32.to_le_bytes()); // MsgTx
        assert_eq!(&buffer[5..37], &[0x42; 32]);
        
        // Second entry
        assert_eq!(&buffer[37..41], &1u32.to_le_bytes()); // MsgTx
        assert_eq!(&buffer[41..73], &[0x42; 32]);
    }

    #[test]
    fn test_tx_message_legacy_read() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1i32.to_le_bytes()); // version
        payload.push(1); // tx_in_count
        payload.extend_from_slice(&[0u8; 32]); // prev_txid hash
        payload.extend_from_slice(&0u32.to_le_bytes()); // prev_txid index
        payload.push(2); // script_sig_length
        payload.extend_from_slice(&[0x11, 0x22]); // script_sig
        payload.extend_from_slice(&0xffffffffu32.to_le_bytes()); // sequence
        payload.push(1); // tx_out_count
        payload.extend_from_slice(&50_00000000i64.to_le_bytes()); // value
        payload.push(2); // pk_script_length
        payload.extend_from_slice(&[0x33, 0x44]); // pk_script
        payload.extend_from_slice(&0u32.to_le_bytes()); // lock_time

        let mut cursor = std::io::Cursor::new(payload);
        let tx = crate::messages::TxMessage::read(&mut cursor).unwrap();

        assert_eq!(tx.version, 1);
        assert_eq!(tx.tx_in.len(), 1);
        assert_eq!(tx.tx_out.len(), 1);
        assert!(tx.tx_witness.is_none());
        assert_eq!(tx.tx_in[0].script_sig, vec![0x11, 0x22]);
        assert_eq!(tx.tx_out[0].value, 50_00000000);
    }

    #[test]
    fn test_tx_message_segwit_read() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1i32.to_le_bytes()); // version
        payload.push(0x00); // marker
        payload.push(0x01); // flag
        payload.push(1); // tx_in_count
        payload.extend_from_slice(&[0u8; 32]); // prev_txid hash
        payload.extend_from_slice(&0u32.to_le_bytes()); // prev_txid index
        payload.push(2); // script_sig_length
        payload.extend_from_slice(&[0x11, 0x22]); // script_sig
        payload.extend_from_slice(&0xffffffffu32.to_le_bytes()); // sequence
        payload.push(1); // tx_out_count
        payload.extend_from_slice(&50_00000000i64.to_le_bytes()); // value
        payload.push(2); // pk_script_length
        payload.extend_from_slice(&[0x33, 0x44]); // pk_script
        payload.push(1); // array length
        payload.push(2); // witness_item length
        payload.extend_from_slice(&[0x55, 0x66]); // data
        payload.extend_from_slice(&0u32.to_le_bytes()); // lock_time

        let mut cursor = std::io::Cursor::new(payload);
        let tx = crate::messages::TxMessage::read(&mut cursor).unwrap();

        assert_eq!(tx.version, 1);
        assert_eq!(tx.tx_in.len(), 1);
        assert_eq!(tx.tx_out.len(), 1);
        assert!(tx.tx_witness.is_some());
        let witness = tx.tx_witness.unwrap();
        assert_eq!(witness.len(), 1);
        assert_eq!(witness[0].witness.len(), 1);
        assert_eq!(witness[0].witness[0].witness_data, vec![0x55, 0x66]);
    }


}
#[derive(Debug, Clone)]
pub struct InvMessage {
    pub inventory: Vec<InventoryVector>,
}


#[derive(Debug, Clone)]
pub struct InventoryVector {
    pub inv_type: ObjectType,
    pub hash: [u8; 32],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjectType {
    Error,
    MsgTx,
    MsgBlock,
    MsgFilteredBlock,
    MsgCompactBlock,
    MsgWitnessTx,
    MsgWitnessBlock,
    MsgFilteredWitnessBlock,
    Unknown(u32),
}


impl ObjectType {
    pub fn from_u32(value: u32) -> Self {
        match value {
            0 => ObjectType::Error,
            1 => ObjectType::MsgTx,
            2 => ObjectType::MsgBlock,
            3 => ObjectType::MsgFilteredBlock,
            4 => ObjectType::MsgCompactBlock,
            0x40000001 => ObjectType::MsgWitnessTx,
            0x40000002 => ObjectType::MsgWitnessBlock,
            0x40000003 => ObjectType::MsgFilteredWitnessBlock,
            n => ObjectType::Unknown(n),
        }
    }
}

impl InvMessage {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let count = read_varint(reader)?;
        if count > 50_000 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Too many inventory entries"));
        }
        let mut inventory = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let mut buf4 = [0u8; 4];
            reader.read_exact(&mut buf4)?;
            let inv_type_u32 = u32::from_le_bytes(buf4);
            let inv_type = ObjectType::from_u32(inv_type_u32);
            
            let mut hash = [0u8; 32];
            reader.read_exact(&mut hash)?;
            
            inventory.push(InventoryVector { inv_type, hash });
        }
        Ok(InvMessage { inventory })
    }
}

#[derive(Debug, Clone)]
pub struct GetDataMessage {
    pub inventory: Vec<InventoryVector>,
}


impl GetDataMessage {
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        write_varint(writer, self.inventory.len() as u64)?;
        for inv in &self.inventory {
            writer.write_all(&(match inv.inv_type {
                ObjectType::Error => 0u32,
                ObjectType::MsgTx => 1u32,
                ObjectType::MsgBlock => 2u32,
                ObjectType::MsgFilteredBlock => 3u32,
                ObjectType::MsgCompactBlock => 4u32,
                ObjectType::MsgWitnessTx => 0x40000001u32,
                ObjectType::MsgWitnessBlock => 0x40000002u32,
                ObjectType::MsgFilteredWitnessBlock => 0x40000003u32,
                ObjectType::Unknown(n) => n,
            }).to_le_bytes())?;
            writer.write_all(&inv.hash)?;
        }
        Ok(())
    }
}




pub use crate::transaction::*;

// BIP 157: Compact Block Filter Messages

#[derive(Debug, Clone)]
pub struct GetCFCheckptMessage {
    pub filter_type: u8,
    pub stop_hash: [u8; 32],
}

impl GetCFCheckptMessage {
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&[self.filter_type])?;
        writer.write_all(&self.stop_hash)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CFCheckptMessage {
    pub filter_type: u8,
    pub stop_hash: [u8; 32],
    pub filter_headers: Vec<[u8; 32]>,
}

impl CFCheckptMessage {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let mut buf1 = [0u8; 1];
        reader.read_exact(&mut buf1)?;
        let filter_type = buf1[0];

        let mut stop_hash = [0u8; 32];
        reader.read_exact(&mut stop_hash)?;

        let count = read_varint(reader)?;
        let mut filter_headers = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let mut hash = [0u8; 32];
            reader.read_exact(&mut hash)?;
            filter_headers.push(hash);
        }

        Ok(CFCheckptMessage { filter_type, stop_hash, filter_headers })
    }
}

#[derive(Debug, Clone)]
pub struct GetCFHeadersMessage {
    pub filter_type: u8,
    pub start_height: u32,
    pub stop_hash: [u8; 32],
}

impl GetCFHeadersMessage {
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&[self.filter_type])?;
        writer.write_all(&self.start_height.to_le_bytes())?;
        writer.write_all(&self.stop_hash)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CFHeadersMessage {
    pub filter_type: u8,
    pub stop_hash: [u8; 32],
    pub previous_filter_header: [u8; 32],
    pub filter_hashes: Vec<[u8; 32]>,
}

impl CFHeadersMessage {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let mut buf1 = [0u8; 1];
        reader.read_exact(&mut buf1)?;
        let filter_type = buf1[0];

        let mut stop_hash = [0u8; 32];
        reader.read_exact(&mut stop_hash)?;

        let mut previous_filter_header = [0u8; 32];
        reader.read_exact(&mut previous_filter_header)?;

        let count = read_varint(reader)?;
        if count > 2000 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too many compact filter hashes"));
        }
        let mut filter_hashes = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let mut hash = [0u8; 32];
            reader.read_exact(&mut hash)?;
            filter_hashes.push(hash);
        }

        Ok(CFHeadersMessage { filter_type, stop_hash, previous_filter_header, filter_hashes })
    }
}

#[derive(Debug, Clone)]
pub struct GetCFiltersMessage {
    pub filter_type: u8,
    pub start_height: u32,
    pub stop_hash: [u8; 32],
}

impl GetCFiltersMessage {
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&[self.filter_type])?;
        writer.write_all(&self.start_height.to_le_bytes())?;
        writer.write_all(&self.stop_hash)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CFilterMessage {
    pub filter_type: u8,
    pub block_hash: [u8; 32],
    pub filter_bytes: Vec<u8>,
}

impl CFilterMessage {
    pub fn read(reader: &mut impl Read) -> io::Result<Self> {
        let mut buf1 = [0u8; 1];
        reader.read_exact(&mut buf1)?;
        let filter_type = buf1[0];

        let mut block_hash = [0u8; 32];
        reader.read_exact(&mut block_hash)?;

        let count = read_varint(reader)?;
        if count > 256 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "compact filter is too large"));
        }
        let mut filter_bytes = vec![0u8; count as usize];
        reader.read_exact(&mut filter_bytes)?;

        Ok(CFilterMessage { filter_type, block_hash, filter_bytes })
    }
}
