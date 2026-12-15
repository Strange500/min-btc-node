# min-btc-node

A Rust terminal wallet that follows public Bitcoin addresses over the Bitcoin
peer-to-peer network. See your **confirmed balance**, **latest incoming payment**
and **transaction history** as the node scans compact block filters.

![The Bitcoin terminal wallet on regtest, showing the confirmed balance, the latest payment, scan progress and transaction history](docs/images/wallet-regtest.png)

*The running wallet connected to Bitcoin Core on a local regtest chain. The
mainnet example below uses separate, publicly verifiable transactions.*

## Run the wallet

From a checkout, use Nix or a Rust toolchain compatible with the Cargo workspace.

```bash
nix run . -- --address YOUR_BITCOIN_ADDRESS
```

With Cargo, optionally from `nix develop`:

```bash
cargo run --release -- --address YOUR_BITCOIN_ADDRESS
```

The wallet opens in English by default. To use French, pass `--lang fr`.
Use `--lang en` to select English explicitly. Both languages use the same
wallet checkpoint.

```bash
cargo run --release -- --address YOUR_BITCOIN_ADDRESS --lang fr
```

| Key | Action |
| --- | --- |
| ↑ / ↓ | Browse confirmed activity |
| Enter | Show the transaction amount, block and transaction ID |
| N | Show peers, filter support and recent network events |
| Esc / Q | Return to the history / quit |

## Follow real payments on mainnet

Follow this public address to see how a receipt and a spend with change affect
the wallet. The starting height includes the first confirmed activity for this
address.

```bash
cargo run --release -- --network mainnet \
  --address bc1q4926xyyuvssxggh6smzvkgcu6qc0jgc4j0nr54 \
  --scan-from-height 974856 --peers 6
```

| Block | Confirmed activity for this address | Net change | Transaction |
| ---: | --- | ---: | --- |
| 974856 | Received 2,038,920 sats at output 26 | **+2,038,920 sats** | [86a56d1a…](https://mempool.space/tx/86a56d1a1d1c4562d18f45ff32acc669a68466263d528bc986012ad5626901ff) |
| 980284 | Spent that output and received 1,538,779 sats back at output 1 | **−500,141 sats** | [47da4c8b…](https://mempool.space/tx/47da4c8bd838c5d6e6f936af1c6258c98b5b5c4c8767f61992984dbe234d67b2) |
| 980285 | Received 499,376 sats at output 0 | **+499,376 sats** | [64fe288e…](https://mempool.space/tx/64fe288ed3124ff9c060b2a62428649450546b207363fff263e01a3ee0ee4c25) |

At block **980285**, these transactions leave **0.02038155 BTC** confirmed. The
wallet follows the chain tip and can show later activity. The explorer links
are references for checking the figures. The wallet gets its data from Bitcoin
peers. [View address history](https://mempool.space/address/bc1q4926xyyuvssxggh6smzvkgcu6qc0jgc4j0nr54)

## How a scan works

```mermaid
flowchart LR
    A["Sync block headers"] --> B["Download compact filters"]
    B --> C["Match tracked scripts locally"]
    C --> D["Fetch candidate blocks"]
    D --> E["Apply wallet changes in block order"]
    E --> F["Save a SQLite checkpoint"]
```

- **Starting height.** The filter scan starts at block 1 by default.
  `--scan-from-height` sets an inclusive starting block when you know the
  earliest relevant activity. Header sync still runs on a fresh setup.
- **Peers.** `--peers` accepts 1–16 and defaults to 3. Connected peers that
  serve compact filters can download batches in parallel. The scan can keep up
  to three batches per configured peer in its window.
- **Resume.** The node stores block headers in `headers.dat` and keeps up to
  16 recent wallet checkpoints per scan in `wallet_scan.sqlite3`. Reuse the
  working directory, network, tracked addresses and starting height to resume.
  Use separate working directories for mainnet, signet and regtest.
- **Watch-only.** Use public addresses to monitor confirmed activity. The
  current wallet supports watching funds. Key management and sending are
  future work.

The Cargo workspace contains [`node`](node) for networking, scanning, persistence
and the Ratatui interface, and [`primitives`](primitives) for Bitcoin protocol
messages and filter decoding. See [BIP 157](https://bips.dev/157/) and
[BIP 158](https://bips.dev/158/) for compact block filters.
