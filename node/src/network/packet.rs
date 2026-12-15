use primitives::network::Network;
use primitives::transaction::double_sha256;

pub const MAX_PAYLOAD_BYTES: usize = 4_000_000;

/// Represents a raw Bitcoin P2P network packet.
#[derive(Debug, Clone)]
pub struct Packet {
    pub command: String,
    pub payload: Vec<u8>,
}

impl Packet {
    /// Constructs a new packet from a command string and a raw payload.
    pub fn new(command: &str, payload: Vec<u8>) -> Self {
        Self {
            command: command.to_string(),
            payload,
        }
    }

    /// Attempts to parse a packet from a byte buffer.
    ///
    /// Returns `Some((Packet, bytes_consumed))` if a complete, valid packet is found.
    /// Validates the network magic bytes and the payload checksum.
    pub fn parse(buffer: &[u8], net: Network) -> Option<(Self, usize)> {
        if buffer.len() < 24 {
            return None;
        }

        if buffer[0..4] != net.magic() {
            return None;
        }

        let command_bytes = &buffer[4..16];
        let command_len = command_bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(12);
        let command = std::str::from_utf8(&command_bytes[..command_len])
            .ok()?
            .to_string();

        let payload_len = u32::from_le_bytes(buffer[16..20].try_into().ok()?) as usize;

        if payload_len > MAX_PAYLOAD_BYTES || buffer.len() < 24 + payload_len {
            return None;
        }

        let payload = buffer[24..24 + payload_len].to_vec();

        let checksum = &buffer[20..24];
        let computed_checksum = &double_sha256(&payload)[..4];
        if checksum != computed_checksum {
            return None; // Invalid checksum
        }

        Some((Self { command, payload }, 24 + payload_len))
    }

    /// Encodes this packet into a raw byte vector ready to be sent over the wire.
    pub fn encode(&self, net: Network) -> Vec<u8> {
        let mut buffer = Vec::with_capacity(24 + self.payload.len());

        // 1. Magic bytes
        buffer.extend_from_slice(&net.magic());

        // 2. Command (12 bytes, null-padded)
        let mut cmd_bytes = [0u8; 12];
        let cmd_len = self.command.len().min(12);
        cmd_bytes[..cmd_len].copy_from_slice(&self.command.as_bytes()[..cmd_len]);
        buffer.extend_from_slice(&cmd_bytes);

        // 3. Payload length (4 bytes, little-endian)
        buffer.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());

        // 4. Checksum (first 4 bytes of double SHA-256)
        let checksum = double_sha256(&self.payload);
        buffer.extend_from_slice(&checksum[..4]);

        // 5. Payload
        buffer.extend_from_slice(&self.payload);

        buffer
    }
}
