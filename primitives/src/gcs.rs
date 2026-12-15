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

    pub fn read_bits(&mut self, mut remaining: u8) -> Option<u64> {
        let mut value = 0;
        while remaining != 0 {
            let byte = *self.data.get(self.offset)?;
            let available = 8 - self.bit_offset;
            let take = remaining.min(available);
            let mask = (1u64 << take) - 1;
            value = (value << take) | (u64::from(byte >> (available - take)) & mask);

            remaining -= take;
            self.bit_offset += take;
            if self.bit_offset == 8 {
                self.bit_offset = 0;
                self.offset += 1;
            }
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{BASIC_FILTER_P, BitStream};

    #[test]
    fn reads_rice_remainders_at_every_bit_offset() {
        let data = [0x93, 0x4d, 0xc5, 0xa2];
        for offset in 0..8 {
            let mut stream = BitStream::new(&data);
            let mut reference = BitStream::new(&data);
            for _ in 0..offset {
                stream.read_bit();
                reference.read_bit();
            }
            let expected = (0..BASIC_FILTER_P).fold(0, |value, _| {
                (value << 1) | u64::from(reference.read_bit().unwrap())
            });

            assert_eq!(stream.read_bits(BASIC_FILTER_P), Some(expected));
            assert_eq!(stream.read_bit(), reference.read_bit());
            assert_eq!(stream.read_bits(BASIC_FILTER_P), None);
        }
    }

    #[test]
    fn rejects_truncated_filters_and_nonzero_padding() {
        use super::GCSFilter;

        let decode = |bytes| GCSFilter::new(bytes).unwrap().checked_match_any(&[0; 32], &[]);
        assert_eq!(decode(&[0]), Some(false));
        assert_eq!(decode(&[1, 0, 0, 0]), Some(false));
        assert_eq!(decode(&[1, 0, 0]), None);
        assert_eq!(decode(&[1, 0, 0, 1]), None);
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
    pub fn match_any(&self, block_hash: &[u8; 32], items: &[Vec<u8>]) -> bool {
        self.checked_match_any(block_hash, items).unwrap_or(false)
    }

    /// Matches a basic filter and returns None if its encoding is incomplete or invalid.
    pub fn checked_match_any(&self, block_hash: &[u8; 32], items: &[Vec<u8>]) -> Option<bool> {
        // Each entry needs at least one unary bit plus the fixed-width remainder.
        if self.n > u64::from(u32::MAX)
            || u128::from(self.n) * u128::from(self.p + 1) > self.encoded_data.len() as u128 * 8
        {
            return None;
        }

        let k0 = u64::from_le_bytes(block_hash[0..8].try_into().unwrap());
        let k1 = u64::from_le_bytes(block_hash[8..16].try_into().unwrap());
        let nm = self.n * self.m;
        let mut target_hashes = Vec::with_capacity(items.len());
        for item in items {
            let mut hasher = SipHasher24::new_with_keys(k0, k1);
            hasher.write(item);
            let mapped = (u128::from(hasher.finish()) * u128::from(nm)) >> 64;
            target_hashes.push(mapped as u64);
        }
        target_hashes.sort_unstable();

        let mut stream = BitStream::new(&self.encoded_data);
        let mut current = 0u64;
        let mut target = 0;
        let mut matched = false;
        for _ in 0..self.n {
            let mut quotient = 0;
            while stream.read_bit()? {
                quotient += 1;
                if quotient > (nm - current) >> self.p {
                    return None;
                }
            }
            let remainder = stream.read_bits(self.p)?;
            current += (quotient << self.p) | remainder;
            if current >= nm {
                return None;
            }

            while target_hashes.get(target).is_some_and(|&hash| hash < current) {
                target += 1;
            }
            if target_hashes.get(target) == Some(&current) {
                matched = true;
                target = target_hashes.len();
            }
        }

        let padding = (8 - stream.bit_offset) % 8;
        if stream.read_bits(padding)? != 0 || stream.offset != self.encoded_data.len() {
            return None;
        }
        Some(matched)
    }
}
