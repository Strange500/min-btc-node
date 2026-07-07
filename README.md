# Bitcoin Terminal Wallet (SPV Mini-Node)

An interactive, high-performance Bitcoin Terminal Wallet and SPV (Simplified Payment Verification) client written from scratch in Rust.

This project is evolving from a standalone P2P network crawler into a fully-fledged Terminal Wallet. It connects directly to the Bitcoin P2P network, synchronizes block headers, and provides a real-time TUI (Terminal User Interface) dashboard without relying on heavy third-party node software (like Bitcoin Core) or centralized APIs (like mempool.space).

## Architecture & Design Principles

* **Actor Model Concurrency**: Powered by `tokio` and `mpsc` channels, the node uses a `PeerManager` coordinator that schedules tasks across a concurrent pool of stateless peer workers. It is highly resilient to peer timeouts and disconnects.
* **State-Machine Driven**: Complete decoupling of business logic from I/O. The protocol parser yields actionable primitives (`NetworkJob`, `JobResult`) handled by the asynchronous networking layer.
* **Lock-Free State Management**: Avoids global Mutex contention. State is pushed asynchronously via `tokio::sync::watch` to power the Ratatui-based UI smoothly.
* **Zero Over-Engineering**: Adheres to strict performance boundaries. Avoids heavy serialization frameworks in favor of manual byte-boundary parsing for standard and SegWit data structures.

## Project Structure

This repository is organized as a Cargo workspace containing two core components:

### 1. Terminal Wallet Node (`node`)
The autonomous SPV network client responsible for handling the P2P layer and UI state.
* **Network Handshake**: Fully implements the Bitcoin protocol handshake (`version`, `verack`) and heartbeat keep-alives (`ping`, `pong`).
* **Header Synchronization**: Automatically negotiates and downloads block headers via `getheaders`.
* **PoW Validation**: Cryptographically validates the double SHA-256 Proof-of-Work constraints for all ingested headers.
* **Binary Persistence**: Persists headers to a compact, raw binary `.dat` file (80 bytes per block) to minimize disk overhead and syscalls.
* **Live TUI**: A terminal interface visualizing sync progress, live transactions, and connected peers.

### 2. Script Execution Engine (`script-engine`)
A stateless, standalone Stack-Based Virtual Machine (VM) responsible for evaluating Bitcoin locking (`scriptPubKey`) and unlocking (`scriptSig`/Witness) scripts.
* **Tokenization**: Parsing raw byte arrays into executable Bitcoin Opcodes.
* **Opcode Execution**: Processing stack manipulation, bitwise logic, and cryptographic operations (e.g., `OP_CHECKSIG`, `OP_HASH160`) using `secp256k1`.
* **Transaction Types**: Support for evaluating standard output types, including P2PKH and native SegWit (P2WPKH).

## Roadmap: Transition to a Terminal Wallet

To achieve a full Terminal Wallet experience, the following next steps are planned:

1. **Implement Compact Block Filters (BIP 157 / BIP 158)**
   - Introduce Golomb-Rice coding to download and parse compact filters for each block.
   - Match local wallet addresses against the filters to anonymously check if a block contains relevant transactions before downloading it.

2. **Wallet State & Key Management**
   - Introduce a local wallet database (e.g., using `sled` or JSON) to securely store encrypted xprv/xpub keys and generated addresses.
   - Implement BIP32 (HD Wallets) and BIP39 (Mnemonic seeds) to allow users to restore existing wallets.

3. **Transaction Tracking & UTXO Management**
   - When a block filter hits, download the full block using `GetData`.
   - Extract the relevant transactions and update the wallet's UTXO (Unspent Transaction Output) balance locally.

4. **TUI Wallet Dashboard**
   - Expand the Ratatui interface to show Total Balance, Transaction History, and a "Send Bitcoin" dialog.
   - Add the ability to construct, sign, and broadcast raw transactions directly to the connected P2P peers.

## Non-Goals

To maintain its status as an SPV light client, this node intentionally **does not**:
* Download or store the entire Bitcoin blockchain (full blocks).
* Maintain a global UTXO set for all users on the network.
* Participate in Proof-of-Work mining.

## Getting Started

### Prerequisites

This project utilizes [Nix Flakes](https://nixos.wiki/wiki/Flakes) to guarantee a reproducible build environment.

### Running the Node

To build and run the client immediately:
```bash
nix run
```

To enter the development shell for standard `cargo` operations:
```bash
nix develop
cargo test
cargo run --release
```

docs used: 
https://learnmeabitcoin.com  
https://en.bitcoin.it  
https://bips.dev/