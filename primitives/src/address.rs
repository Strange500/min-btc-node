use bs58;

pub fn address_to_script(address: &str) -> Option<Vec<u8>> {
    // Attempt to decode as base58check
    let decoded = match bs58::decode(address).with_check(None).into_vec() {
        Ok(d) => d,
        Err(_) => return None, // Not a valid base58check address (maybe bech32, unsupported here for now)
    };

    if decoded.is_empty() {
        return None;
    }

    let version = decoded[0];
    let payload = &decoded[1..];

    if payload.len() != 20 {
        return None;
    }

    // Mainnet P2PKH (0x00) or Testnet/Regtest P2PKH (0x6f)
    if version == 0x00 || version == 0x6f {
        let mut script = Vec::with_capacity(25);
        script.push(0x76); // OP_DUP
        script.push(0xa9); // OP_HASH160
        script.push(0x14); // OP_PUSHBYTES_20
        script.extend_from_slice(payload);
        script.push(0x88); // OP_EQUALVERIFY
        script.push(0xac); // OP_CHECKSIG
        return Some(script);
    }
    
    // Mainnet P2SH (0x05) or Testnet/Regtest P2SH (0xc4)
    if version == 0x05 || version == 0xc4 {
        let mut script = Vec::with_capacity(23);
        script.push(0xa9); // OP_HASH160
        script.push(0x14); // OP_PUSHBYTES_20
        script.extend_from_slice(payload);
        script.push(0x87); // OP_EQUAL
        return Some(script);
    }

    None
}
