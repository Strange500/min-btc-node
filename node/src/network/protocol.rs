use std::io::{self, Read};

use primitives::messages::{BlockHeader, BlockMessage, GetDataMessage, GetHeadersMessage, HeadersMessage, InvMessage, TxMessage, VersionMessage};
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
    Unknown(String),
}

pub enum PeerAction {
    Reply(MessageCommand),
    SaveHeaders(Vec<BlockHeader>),
    UpdateTargetHeight(u32),
    TryBecomeSyncNode,
    SaveBlock(BlockMessage),
    NewTransaction(String),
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
            MessageCommand::Unknown(_) => Ok(()),
            _ => Ok(()),
        }
    }
}

impl MessageCommand {
    pub fn process(self) -> Vec<PeerAction> {
        let mut actions = Vec::new();

        match self {
            MessageCommand::Ping(nonce) => {
                actions.push(PeerAction::Reply(MessageCommand::Pong(nonce)));
            }
            MessageCommand::Version(v) => {
                actions.push(PeerAction::Reply(MessageCommand::Verack));
                actions.push(PeerAction::UpdateTargetHeight(v.start_height as u32));
            }
            MessageCommand::GetHeaders(_) => {
                actions.push(PeerAction::Reply(MessageCommand::Verack));
            }
            MessageCommand::Inv(mut data) => {
                let inventory = std::mem::take(&mut data.inventory);
                if !inventory.is_empty() {
                    actions.push(PeerAction::Reply(MessageCommand::GetData(primitives::messages::GetDataMessage {
                        inventory,
                    })));
                }
            }
            MessageCommand::Header(mut msg) => {
                let headers = std::mem::take(&mut msg.headers);
                if !headers.is_empty() {
                    let mut inventory = Vec::new();
                    for header in &headers {
                        inventory.push(primitives::messages::InventoryVector {
                            inv_type: primitives::messages::ObjectType::MsgBlock,
                            hash: header.get_hash(),
                        });
                    }
                    actions.push(PeerAction::Reply(MessageCommand::GetData(primitives::messages::GetDataMessage {
                        inventory,
                    })));
                    actions.push(PeerAction::SaveHeaders(headers));
                }
            }
            MessageCommand::Verack => {
                actions.push(PeerAction::TryBecomeSyncNode);
            }
            MessageCommand::Tx(msg) => {
                let tx_str = format!("{}", MessageCommand::Tx(msg));
                actions.push(PeerAction::NewTransaction(tx_str));
            }
            MessageCommand::Block(block) => {
                actions.push(PeerAction::SaveBlock(block));
            }
            _ => {}
        }
        
        actions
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
        match command {
            "ping" => {
                let mut buf = [0u8; 8];
                cursor.read_exact(&mut buf)?;
                Ok(MessageCommand::Ping(u64::from_le_bytes(buf)))
            }
            "pong" => {
                let mut buf = [0u8; 8];
                cursor.read_exact(&mut buf)?;
                Ok(MessageCommand::Pong(u64::from_le_bytes(buf)))
            }
            "version" => {
                let version_msg = VersionMessage::read(&mut cursor)?;
                Ok(MessageCommand::Version(version_msg))
            }
            "inv" => {
                let inv_msg = InvMessage::read(&mut cursor)?;
                Ok(MessageCommand::Inv(inv_msg))
            }
            "tx" => {
                match TxMessage::read(&mut cursor) {
                    Ok(tx) => Ok(MessageCommand::Tx(tx)),
                    Err(e) => Err(e),
                }
            }
            "block" => {
                match BlockMessage::read(&mut cursor) {
                    Ok(block) => Ok(MessageCommand::Block(block)),
                    Err(e) => Err(e),
                }
            }
            "headers" => {
                let headers_msg = HeadersMessage::read(&mut cursor)?;
                Ok(MessageCommand::Header(headers_msg))
            }
            "verack" => Ok(MessageCommand::Verack),
            _ => Ok(MessageCommand::Unknown(command.to_string())),
        }
    }
}
