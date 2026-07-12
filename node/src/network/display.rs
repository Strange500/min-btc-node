use super::protocol::MessageCommand;

impl std::fmt::Display for MessageCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MessageCommand::Version(msg) => {
                let addr_recv_ip = format!("{}.{}.{}.{}",
                    msg.addr_recv[20], msg.addr_recv[21], msg.addr_recv[22], msg.addr_recv[23]);
                let addr_from_ip = format!("{}.{}.{}.{}",
                    msg.addr_from[20], msg.addr_from[21], msg.addr_from[22], msg.addr_from[23]);
                write!(f,
                    "VERSION\n  Protocol: {}\n  Services: {}\n  Timestamp: {}\n  Recv Addr: {}\n  From Addr: {}\n  Nonce: {}\n  User Agent: {}\n  Start Height: {}\n  Relay: {}",
                    msg.version, msg.services, msg.timestamp, addr_recv_ip, addr_from_ip, msg.nonce, msg.user_agent, msg.start_height, msg.relay
                )
            }
            MessageCommand::Verack => write!(f, "VERACK (Acknowledgement)"),
            MessageCommand::Ping(nonce) => write!(f, "PING (Nonce: {})", nonce),
            MessageCommand::Pong(nonce) => write!(f, "PONG (Nonce: {})", nonce),
            MessageCommand::Unknown(command) => write!(f, "UNKNOWN (Command: {})", command),
            MessageCommand::GetHeaders(msg) => write!(f, "GETHEADERS\n  Version: {}\n  Hash Count: {}\n  Stop Hash: {:?}", msg.version, msg.hash_count, msg.stop_hash),
            MessageCommand::Inv(msg) => {
                let count = msg.inventory.len();
                if count == 0 {
                    write!(f, "INV\n  Count: 0\n  Inventory: []")
                } else {
                    writeln!(f, "INV\n  Count: {}", count)?;
                    for (i, inv) in msg.inventory.iter().take(5).enumerate() {
                        let hash_hex: String = inv.hash.iter().rev().map(|b| format!("{:02x}", b)).collect();
                        if i == 4 || i == count - 1 {
                            write!(f, "  {}. {:?} {}", i + 1, inv.inv_type, hash_hex)?;
                        } else {
                            writeln!(f, "  {}. {:?} {}", i + 1, inv.inv_type, hash_hex)?;
                        }
                    }
                    if count > 5 {
                        write!(f, "\n  ... and {} more inventory vectors omitted", count - 5)?;
                    }
                    Ok(())
                }
            }
            MessageCommand::Tx(msg) => {
                let tx_in_count = msg.tx_in.len();
                let tx_out_count = msg.tx_out.len();
                if tx_in_count == 0 && tx_out_count == 0 {
                    write!(f, "TX\n  TxIn Count: 0\n  TxOut Count: 0\n  TxIn: []\n  TxOut: []")
                } else {
                    writeln!(f, "TX\n  TxIn Count: {}\n  TxOut Count: {}", tx_in_count, tx_out_count)?;
                    writeln!(f, "  TxIn:")?;
                    for (i, tx_in) in msg.tx_in.iter().take(3).enumerate() {
                        let hash_hex: String = tx_in.prev_txid.hash.iter().rev().map(|b| format!("{:02x}", b)).collect();
                        writeln!(f, "    {}. From TXID: {} (Index: {})", i + 1, hash_hex, tx_in.prev_txid.index)?;
                    }
                    if tx_in_count > 3 {
                        writeln!(f, "    ... and {} more inputs omitted", tx_in_count - 3)?;
                    }

                    writeln!(f, "  TxOut:")?;
                    for (i, tx_out) in msg.tx_out.iter().take(3).enumerate() {
                        let btc = tx_out.value as f64 / 100_000_000.0;
                        let addr = primitives::codec::pk_script_to_address(&tx_out.pk_script)
                            .unwrap_or_else(|| "[Unknown/Non-Standard Script]".to_string());
                        if i == 2 || i == tx_out_count - 1 {
                            write!(f, "    {}. {:.8} BTC -> To: {}", i + 1, btc, addr)?;
                        } else {
                            write!(f, "    {}. {:.8} BTC -> To: {}", i + 1, btc, addr)?;
                        }
                    }
                    if tx_out_count > 3 {
                        write!(f, "\n    ... and {} more outputs omitted", tx_out_count - 3)?;
                    }
                    Ok(())
                }
            }
            MessageCommand::GetData(msg) => {
                let count = msg.inventory.len();
                if count == 0 {
                    write!(f, "GETDATA\n  Count: 0\n  Inventory: []")
                } else {
                    writeln!(f, "GETDATA\n  Count: {}", count)?;
                    for (i, inv) in msg.inventory.iter().take(5).enumerate() {
                        let hash_hex: String = inv.hash.iter().rev().map(|b| format!("{:02x}", b)).collect();
                        if i == 4 || i == count - 1 {
                            write!(f, "  {}. {:?} {}", i + 1, inv.inv_type, hash_hex)?;
                        } else {
                            writeln!(f, "  {}. {:?} {}", i + 1, inv.inv_type, hash_hex)?;
                        }
                    }
                    if count > 5 {
                        write!(f, "\n  ... and {} more inventory vectors omitted", count - 5)?;
                    }
                    Ok(())
                }
            }
            MessageCommand::Header(msg) => {
                let count = msg.headers.len();
                if count == 0 {
                    write!(f, "HEADERS\n  Count: 0\n  Headers: []")
                } else {
                    write!(f, "HEADERS\n  Count: {}\n  [... {} headers omitted for brevity ...]", count, count)
                }
            }
            MessageCommand::Block(msg) => write!(f, "BLOCK: {}", msg.header.get_hash().iter().rev().map(|b| format!("{:02x}", b)).collect::<String>()),
            MessageCommand::GetCFCheckpt(_) => write!(f, "GETCFCHECKPT"),
            MessageCommand::CFCheckpt(_) => write!(f, "CFCHECKPT"),
            MessageCommand::GetCFHeaders(_) => write!(f, "GETCFHEADERS"),
            MessageCommand::CFHeaders(msg) => write!(f, "CFHEADERS\n  Count: {}", msg.filter_hashes.len()),
            MessageCommand::GetCFilters(_) => write!(f, "GETCFILTERS"),
            MessageCommand::CFilter(msg) => write!(f, "CFILTER\n  Block Hash: {:?}", msg.block_hash),
        }
    }
}
