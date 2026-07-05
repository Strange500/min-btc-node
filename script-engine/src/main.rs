use clap::Parser;
use script_engine::{parse_script, ExecutionContext, Instruction};

#[derive(Parser, Debug)]
#[command(author, version, about = "CLI to evaluate Bitcoin script", long_about = None)]
struct Args {
    #[arg(short, long)]
    eval: String,
}

fn main() {
    let args = Args::parse();
    
    let instructions = match assemble(&args.eval) {
        Ok(insts) => insts,
        Err(e) => {
            eprintln!("Failed to parse script: {}", e);
            std::process::exit(1);
        }
    };
    
    println!("Parsed instructions: {:?}", instructions);
    
    let dummy_tx = primitives::transaction::TxMessage {
        version: 1,
        flag: 0,
        tx_in: vec![],
        tx_out: vec![],
        tx_witness: None,
        lock_time: 0,
    };
    let mut context = ExecutionContext::new(dummy_tx, 0, vec![]);
    match context.execute(&instructions) {
        Ok(_) => {
            println!("Execution successful!");
            println!("Final stack: {:?}", context.stack);
            if let Some(top) = context.stack.last() {
                if top.len() == 1 {
                    println!("Top value (num): {:?}", top[0]);
                } else if !top.is_empty() {
                    println!("Top value (hex): {}", hex::encode(top));
                }
            }
        }
        Err(e) => {
            eprintln!("Execution failed: {}", e);
            std::process::exit(1);
        }
    }
}

fn name_to_opcode(name: &str) -> Result<u8, String> {
    match name.to_uppercase().as_str() {
        "OP_0" | "OP0" | "0" => Ok(0x00),
        "OP_1NEGATE" | "1NEGATE" => Ok(0x4f),
        "OP_1" | "OP1" | "1" => Ok(0x51),
        "OP_2" | "OP2" | "2" => Ok(0x52),
        "OP_3" | "OP3" | "3" => Ok(0x53),
        "OP_4" | "OP4" | "4" => Ok(0x54),
        "OP_5" | "OP5" | "5" => Ok(0x55),
        "OP_6" | "OP6" | "6" => Ok(0x56),
        "OP_7" | "OP7" | "7" => Ok(0x57),
        "OP_8" | "OP8" | "8" => Ok(0x58),
        "OP_9" | "OP9" | "9" => Ok(0x59),
        "OP_10" | "OP10" | "10" => Ok(0x5a),
        "OP_11" | "OP11" | "11" => Ok(0x5b),
        "OP_12" | "OP12" | "12" => Ok(0x5c),
        "OP_13" | "OP13" | "13" => Ok(0x5d),
        "OP_14" | "OP14" | "14" => Ok(0x5e),
        "OP_15" | "OP15" | "15" => Ok(0x5f),
        "OP_16" | "OP16" | "16" => Ok(0x60),
        "OP_NOP" | "NOP" => Ok(0x61),
        "OP_IF" | "IF" => Ok(0x63),
        "OP_NOTIF" | "NOTIF" => Ok(0x64),
        "OP_ELSE" | "ELSE" => Ok(0x67),
        "OP_ENDIF" | "ENDIF" => Ok(0x68),
        "OP_VERIFY" | "VERIFY" => Ok(0x69),
        "OP_RETURN" | "RETURN" => Ok(0x6a),
        "OP_TOALTSTACK" | "TOALTSTACK" => Ok(0x6b),
        "OP_FROMALTSTACK" | "FROMALTSTACK" => Ok(0x6c),
        "OP_2DROP" | "2DROP" => Ok(0x6d),
        "OP_2DUP" | "2DUP" => Ok(0x6e),
        "OP_3DUP" | "3DUP" => Ok(0x6f),
        "OP_2OVER" | "2OVER" => Ok(0x70),
        "OP_2ROT" | "2ROT" => Ok(0x71),
        "OP_2SWAP" | "2SWAP" => Ok(0x72),
        "OP_IFDUP" | "IFDUP" => Ok(0x73),
        "OP_DEPTH" | "DEPTH" => Ok(0x74),
        "OP_DROP" | "DROP" => Ok(0x75),
        "OP_DUP" | "DUP" => Ok(0x76),
        "OP_NIP" | "NIP" => Ok(0x77),
        "OP_OVER" | "OVER" => Ok(0x78),
        "OP_PICK" | "PICK" => Ok(0x79),
        "OP_ROLL" | "ROLL" => Ok(0x7a),
        "OP_ROT" | "ROT" => Ok(0x7b),
        "OP_SWAP" | "SWAP" => Ok(0x7c),
        "OP_TUCK" | "TUCK" => Ok(0x7d),
        "OP_CAT" | "CAT" => Ok(0x7e),
        "OP_SUBSTR" | "SUBSTR" => Ok(0x7f),
        "OP_LEFT" | "LEFT" => Ok(0x80),
        "OP_RIGHT" | "RIGHT" => Ok(0x81),
        "OP_SIZE" | "SIZE" => Ok(0x82),
        "OP_INVERT" | "INVERT" => Ok(0x83),
        "OP_AND" | "AND" => Ok(0x84),
        "OP_OR" | "OR" => Ok(0x85),
        "OP_XOR" | "XOR" => Ok(0x86),
        "OP_EQUAL" | "EQUAL" => Ok(0x87),
        "OP_EQUALVERIFY" | "EQUALVERIFY" => Ok(0x88),
        "OP_RESERVED1" => Ok(0x89),
        "OP_RESERVED2" => Ok(0x8a),
        "OP_1ADD" | "1ADD" => Ok(0x8b),
        "OP_1SUB" | "1SUB" => Ok(0x8c),
        "OP_2MUL" | "2MUL" => Ok(0x8d),
        "OP_2DIV" | "2DIV" => Ok(0x8e),
        "OP_NEGATE" | "NEGATE" => Ok(0x8f),
        "OP_ABS" | "ABS" => Ok(0x90),
        "OP_NOT" | "NOT" => Ok(0x91),
        "OP_0NOTEQUAL" | "0NOTEQUAL" => Ok(0x92),
        "OP_ADD" | "ADD" => Ok(0x93),
        "OP_SUB" | "SUB" => Ok(0x94),
        "OP_MUL" | "MUL" => Ok(0x95),
        "OP_DIV" | "DIV" => Ok(0x96),
        "OP_MOD" | "MOD" => Ok(0x97),
        "OP_LSHIFT" | "LSHIFT" => Ok(0x98),
        "OP_RSHIFT" | "RSHIFT" => Ok(0x99),
        "OP_BOOLAND" | "BOOLAND" => Ok(0x9a),
        "OP_BOOLOR" | "BOOLOR" => Ok(0x9b),
        "OP_NUMEQUAL" | "NUMEQUAL" => Ok(0x9c),
        "OP_NUMEQUALVERIFY" | "NUMEQUALVERIFY" => Ok(0x9d),
        "OP_NUMNOTEQUAL" | "NUMNOTEQUAL" => Ok(0x9e),
        "OP_LESSTHAN" | "LESSTHAN" => Ok(0x9f),
        "OP_GREATERTHAN" | "GREATERTHAN" => Ok(0xa0),
        "OP_LESSTHANOREQUAL" | "LESSTHANOREQUAL" => Ok(0xa1),
        "OP_GREATERTHANOREQUAL" | "GREATERTHANOREQUAL" => Ok(0xa2),
        "OP_MIN" | "MIN" => Ok(0xa3),
        "OP_MAX" | "MAX" => Ok(0xa4),
        "OP_WITHIN" | "WITHIN" => Ok(0xa5),
        "OP_RIPEMD160" | "RIPEMD160" => Ok(0xa6),
        "OP_SHA1" | "SHA1" => Ok(0xa7),
        "OP_SHA256" | "SHA256" => Ok(0xa8),
        "OP_HASH160" | "HASH160" => Ok(0xa9),
        "OP_HASH256" | "HASH256" => Ok(0xaa),
        "OP_CODESEPARATOR" | "CODESEPARATOR" => Ok(0xab),
        "OP_CHECKSIG" | "CHECKSIG" => Ok(0xac),
        "OP_CHECKSIGVERIFY" | "CHECKSIGVERIFY" => Ok(0xad),
        "OP_CHECKMULTISIG" | "CHECKMULTISIG" => Ok(0xae),
        "OP_CHECKMULTISIGVERIFY" | "CHECKMULTISIGVERIFY" => Ok(0xaf),
        "OP_NOP1" | "NOP1" => Ok(0xb0),
        "OP_CHECKLOCKTIMEVERIFY" | "CHECKLOCKTIMEVERIFY" => Ok(0xb1),
        "OP_CHECKSEQUENCEVERIFY" | "CHECKSEQUENCEVERIFY" => Ok(0xb2),
        "OP_NOP4" | "NOP4" => Ok(0xb3),
        "OP_NOP5" | "NOP5" => Ok(0xb4),
        "OP_NOP6" | "NOP6" => Ok(0xb5),
        "OP_NOP7" | "NOP7" => Ok(0xb6),
        "OP_NOP8" | "NOP8" => Ok(0xb7),
        "OP_NOP9" | "NOP9" => Ok(0xb8),
        "OP_NOP10" | "NOP10" => Ok(0xb9),
        _ => Err(format!("Unknown opcode: {}", name)),
    }
}

fn assemble(text: &str) -> Result<Vec<Instruction>, String> {
    let mut script = Vec::new();
    for token in text.split_whitespace() {
        if let Ok(opcode) = name_to_opcode(token) {
            script.push(opcode);
        } else if let Some(hex_str) = token.strip_prefix("0x") {
            let bytes = hex::decode(hex_str).map_err(|e| format!("Invalid hex: {}", e))?;
            let len = bytes.len();
            if len <= 75 {
                script.push(len as u8);
            } else if len <= 255 {
                script.push(76);
                script.push(len as u8);
            } else if len <= 65535 {
                script.push(77);
                script.extend_from_slice(&(len as u16).to_le_bytes());
            } else {
                script.push(78);
                script.extend_from_slice(&(len as u32).to_le_bytes());
            }
            script.extend_from_slice(&bytes);
        } else {
            // Attempt to parse as an opcode string adding OP_ prefix if it's missing
            let mut formatted = String::from("OP_");
            formatted.push_str(token);
            if let Ok(opcode) = name_to_opcode(&formatted) {
                script.push(opcode);
            } else {
                return Err(format!("Unknown token: {}", token));
            }
        }
    }
    
    Ok(parse_script(&script))
}
