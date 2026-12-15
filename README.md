# Bitcoin Terminal Wallet (SPV Mini-Node)

An interactive, high-performance Bitcoin Terminal Wallet and SPV (Simplified Payment Verification) client written from scratch in Rust.

This project is evolving from a standalone P2P network crawler into a fully-fledged Terminal Wallet. It connects directly to the Bitcoin P2P network, synchronizes block headers, and provides a real-time TUI (Terminal User Interface) dashboard without relying on heavy third-party node software (like Bitcoin Core) or centralized APIs (like mempool.space).

## Architecture & Design Principles

* **Actor Model Concurrency**: Powered by `tokio` and `mpsc` channels, the node uses a `PeerManager` coordinator that schedules tasks across a concurrent pool of stateless peer workers. It is highly resilient to peer timeouts and disconnects.
* **State-Machine Driven**: Complete decoupling of business logic from I/O. The protocol parser yields actionable primitives (`NetworkJob`, `JobResult`) handled by the asynchronous networking layer.
* **Lock-Free State Management**: Avoids global Mutex contention. State is pushed asynchronously via `tokio::sync::watch` to power the Ratatui-based UI smoothly.
* **Zero Over-Engineering**: Adheres to strict performance boundaries. Avoids heavy serialization frameworks in favor of manual byte-boundary parsing for standard and SegWit data structures.

## Project Structure

This repository is organized as a Cargo workspace containing the core node component:

### Terminal Wallet Node (`node`)
The autonomous SPV network client responsible for handling the P2P layer and UI state.
* **Network Handshake**: Fully implements the Bitcoin protocol handshake (`version`, `verack`) and heartbeat keep-alives (`ping`, `pong`).
* **Header Synchronization**: Automatically negotiates and downloads block headers via `getheaders`.
* **PoW Validation**: Cryptographically validates the double SHA-256 Proof-of-Work constraints for all ingested headers.
* **Binary Persistence**: Persists headers to a compact, raw binary `.dat` file (80 bytes per block) to minimize disk overhead and syscalls.
* **Live TUI**: A terminal interface visualizing sync progress, live transactions, and connected peers.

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

By default, tracking an address scans filters from block 1. If you know the
address or wallet has no activity before a given block, pass its height to
start the filter scan there. Block headers still sync as usual.

```bash
cargo run --release -- --address YOUR_BITCOIN_ADDRESS --scan-from-height 900000
```

The node saves the confirmed wallet state and the last fully processed filter
batch to `wallet_scan.sqlite3` in the working directory. Restart from the same
directory with the same network, addresses and starting height to resume from
the next block. Address order and duplicates do not affect resumption.
Changing the tracked scripts or starting height starts a separate scan.

Up to 16 checkpoints per scan are retained. The node only restores a checkpoint
whose block hash matches the local headers at that height. With no matching
checkpoint, it starts again at the configured height.

The wallet dashboard shows the confirmed balance, the latest net incoming
payment and the recent confirmed activity. Use the arrow keys to select a
transaction, Enter to view its details, N for network diagnostics and Q to
quit. The node checks for new block headers every 30 seconds when its current
wallet scan is complete.

Use `--peers 6` to allow up to six peer connections and six filter batches in
parallel. The default is three and the supported range is 1–16. Actual filter
concurrency depends on how many connected peers support compact filters.
The scan keeps up to three batches per configured peer in its window so idle
peers can keep downloading while earlier batches finish. Wallet updates and
checkpoints still follow block height order.

Existing SQLite checkpoints retain their balance and transaction identifiers.
The displayed amounts and dates are available for payments processed by this
version of the wallet.

docs used: 
https://learnmeabitcoin.com  
https://en.bitcoin.it  
https://bips.dev/
