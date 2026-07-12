use std::io::{self, Read};

use primitives::messages::{
    BlockHeader, BlockMessage, GetDataMessage, GetHeadersMessage, HeadersMessage, InvMessage, 
    TxMessage, VersionMessage, GetCFCheckptMessage, CFCheckptMessage, GetCFHeadersMessage, 
    CFHeadersMessage, GetCFiltersMessage, CFilterMessage
};
use crate::network::packet::Packet;

#[derive(Debug, Clone)]
pub enum MessageCommand {
    Version(VersionMessage),
    Verack,
    Ping(u64),
    Pong(u64),
    Inv(InvMessage),
    Tx(TxMessage),
    GetHeaders(GetHeadersMessage),
    Header(HeadersMessage),
    GetData(GetDataMessage),
    Block(BlockMessage),
    GetCFCheckpt(GetCFCheckptMessage),
    CFCheckpt(CFCheckptMessage),
    GetCFHeaders(GetCFHeadersMessage),
    CFHeaders(CFHeadersMessage),
    GetCFilters(GetCFiltersMessage),
    CFilter(CFilterMessage),
    Unknown(String),
}

impl MessageCommand {
    pub fn command(&self) -> &'static str {
        match self {
            MessageCommand::Version(_) => "version",
            MessageCommand::Verack => "verack",
            MessageCommand::Ping(_) => "ping",
            MessageCommand::Pong(_) => "pong",
            MessageCommand::GetHeaders(_) => "getheaders",
            MessageCommand::GetData(_) => "getdata",
            MessageCommand::Inv(_) => "inv",
            MessageCommand::Header(_) => "headers",
            MessageCommand::Tx(_) => "tx",
            MessageCommand::Block(_) => "block",
            MessageCommand::GetCFCheckpt(_) => "getcfcheckpt",
            MessageCommand::CFCheckpt(_) => "cfcheckpt",
            MessageCommand::GetCFHeaders(_) => "getcfheaders",
            MessageCommand::CFHeaders(_) => "cfheaders",
            MessageCommand::GetCFilters(_) => "getcfilters",
            MessageCommand::CFilter(_) => "cfilter",
            MessageCommand::Unknown(_) => "unknown",
        }
    }

    fn encode_payload(&self, writer: &mut impl std::io::Write) -> std::io::Result<()> {
        match self {
            MessageCommand::Version(msg) => msg.write(writer),
            MessageCommand::Verack => Ok(()),
            MessageCommand::Pong(nonce) | MessageCommand::Ping(nonce) => writer.write_all(&nonce.to_le_bytes()),
            MessageCommand::GetHeaders(msg) => msg.write(writer),
            MessageCommand::GetData(msg) => msg.write(writer),
            MessageCommand::Tx(msg) => writer.write_all(&msg.encode()),
            MessageCommand::Block(msg) => msg.write_to_disk(writer),
            MessageCommand::GetCFCheckpt(msg) => msg.write(writer),
            MessageCommand::GetCFHeaders(msg) => msg.write(writer),
            MessageCommand::GetCFilters(msg) => msg.write(writer),
            MessageCommand::Unknown(_) => Ok(()),
            _ => Ok(()),
        }
    }

    pub fn encode(&self) -> std::io::Result<Packet> {
        let mut payload = Vec::new();
        self.encode_payload(&mut payload)?;
        Ok(Packet::new(self.command(), payload))
    }

    pub fn from_packet(packet: &Packet) -> Option<MessageCommand> {
        Self::decipher(&packet.command, &packet.payload).ok()
    }

    pub fn matches_filter(&self, filter_hashes: &[Vec<u8>]) -> bool {
        if filter_hashes.is_empty() {
            return true;
        }
        match self {
            MessageCommand::Tx(tx) => {
                for tx_out in &tx.tx_out {
                    for hash in filter_hashes {
                        if tx_out.pk_script.windows(hash.len()).any(|w| w == hash) {
                            return true;
                        }
                    }
                }
                false
            }
            MessageCommand::Inv(_) | MessageCommand::GetData(_) => false,
            _ => true,
        }
    }
}

impl MessageCommand {
    fn decipher(command: &str, payload: &[u8]) -> io::Result<MessageCommand> {
        let mut cursor = io::Cursor::new(payload);
        let mut read_u64 = || -> io::Result<u64> {
            let mut buf = [0u8; 8];
            cursor.read_exact(&mut buf)?;
            Ok(u64::from_le_bytes(buf))
        };

        match command {
            "ping" => Ok(MessageCommand::Ping(read_u64()?)),
            "pong" => Ok(MessageCommand::Pong(read_u64()?)),
            "version" => Ok(MessageCommand::Version(VersionMessage::read(&mut cursor)?)),
            "inv" => Ok(MessageCommand::Inv(InvMessage::read(&mut cursor)?)),
            "tx" => Ok(MessageCommand::Tx(TxMessage::read(&mut cursor)?)),
            "block" => Ok(MessageCommand::Block(BlockMessage::read(&mut cursor)?)),
            "headers" => Ok(MessageCommand::Header(HeadersMessage::read(&mut cursor)?)),
            "verack" => Ok(MessageCommand::Verack),
            "cfcheckpt" => Ok(MessageCommand::CFCheckpt(CFCheckptMessage::read(&mut cursor)?)),
            "cfheaders" => Ok(MessageCommand::CFHeaders(CFHeadersMessage::read(&mut cursor)?)),
            "cfilter" => Ok(MessageCommand::CFilter(CFilterMessage::read(&mut cursor)?)),
            _ => Ok(MessageCommand::Unknown(command.to_string())),
        }
    }
}
