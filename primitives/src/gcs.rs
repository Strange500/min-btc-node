use std::io::{self, Cursor};
use crate::codec::read_varint;
use siphasher::sip::SipHasher24;
use std::hash::Hasher;

// BIP 158 Basic Filter parameters
pub const BASIC_FILTER_P: u8 = 19;
pub const BASIC_FILTER_M: u64 = 784931;

pub struct BitStream<'a> {
    data: &'a [u8],
    offset: usize, // current byte
    bit_offset: u8, // bit inside byte (0-7), 0 is MSB
}

impl<'a> BitStream<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitStream { data, offset: 0, bit_offset: 0 }
    }

    pub fn read_bit(&mut self) -> Option<bool> {
        if self.offset >= self.data.len() {
            return None;
        }
        let bit = (self.data[self.offset] >> (7 - self.bit_offset)) & 1;
        self.bit_offset += 1;
        if self.bit_offset == 8 {
            self.bit_offset = 0;
            self.offset += 1;
        }
        Some(bit == 1)
    }

    pub fn read_bits(&mut self, n: u8) -> Option<u64> {
        let mut val = 0;
        for _ in 0..n {
            val = (val << 1) | (if self.read_bit()? { 1 } else { 0 });
        }
        Some(val)
    }
}

pub struct GCSFilter {
    n: u64,
    p: u8,
    m: u64,
    encoded_data: Vec<u8>,
}

impl GCSFilter {
    /// Creates a new GCS filter from the raw cfilter byte payload.
    pub fn new(filter_bytes: &[u8]) -> io::Result<Self> {
        let mut cursor = Cursor::new(filter_bytes);
        let n = read_varint(&mut cursor)?;
        let pos = cursor.position() as usize;
        Ok(GCSFilter {
            n,
            p: BASIC_FILTER_P,
            m: BASIC_FILTER_M,
            encoded_data: filter_bytes[pos..].to_vec(),
        })
    }

    /// Checks if any of the given items match the filter.
    /// `block_hash` is used as the SipHash key.
    pub fn match_any(&self, block_hash: &[u8; 32], items: &[Vec<u8>]) -> bool {
        if self.n == 0 || items.is_empty() {
            return false;
        }

        let mut key = [0u8; 16];
        key.copy_from_slice(&block_hash[0..16]);
        let k0 = u64::from_le_bytes(key[0..8].try_into().unwrap());
        let k1 = u64::from_le_bytes(key[8..16].try_into().unwrap());

        // Map items to target hashes in the filter space
        let mut target_hashes = Vec::with_capacity(items.len());
        let nm = self.n * self.m;

        for item in items {
            let mut hasher = SipHasher24::new_with_keys(k0, k1);
            hasher.write(item);
            let h = hasher.finish();
            
            // Map the 64-bit hash to the range [0, N * M)
            let mapped = ((h as u128) * (nm as u128)) >> 64;
            target_hashes.push(mapped as u64);
        }
        
        // Sort for linear progression
        target_hashes.sort_unstable();

        let mut stream = BitStream::new(&self.encoded_data);
        let mut current_val = 0u64;
        let mut target_idx = 0;

        while target_idx < target_hashes.len() {
            // Read quotient (unary encoded)
            let mut q = 0;
            loop {
                match stream.read_bit() {
                    Some(true) => q += 1,
                    Some(false) => break,
                    None => return false, // Stream ended early
                }
            }
            
            // Read remainder
            let r = stream.read_bits(self.p).unwrap_or(0);
            
            // Reconstruct difference and add to running value
            let diff = (q << self.p) | r;
            current_val += diff;

            // Catch up to the current value
            while target_idx < target_hashes.len() && target_hashes[target_idx] < current_val {
                target_idx += 1;
            }

            // Check for match
            if target_idx < target_hashes.len() && target_hashes[target_idx] == current_val {
                return true;
            }
        }
        
        false
    }
}
