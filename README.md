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
| A | Open the watch list and add a source |
| R | Show a tracked receive address |
| Enter | Show the transaction amount, block, confirmations and transaction ID |
| N | Show peers, filter support and recent network events |
| Esc / Q | Return to the history / quit |

## Add a watch source

Press **A** and paste an address or a `bitcoin:` URI from the receiving wallet.
Use **Tab** to enter a name and a starting block, then **Enter** to save. Leave
the starting block blank to include the full history. The name, source, and
starting block are saved locally. Start the node again from the same
directory and network to load the list.

```bash
cargo run --release -- --address 'bitcoin:bc1q4926xyyuvssxggh6smzvkgcu6qc0jgc4j0nr54' \
  --scan-from-height 974856
```

Add a public descriptor from your wallet with `--descriptor "$PUBLIC_DESCRIPTOR"`
or paste it in the same form. Ranged and multipath descriptors are supported,
including `wpkh(...)`, `sh(wpkh(...))`, `tr(...)` and compatible Miniscript
descriptors. The scanner starts with 20 addresses per ranged branch and
extends the range as it finds activity. When a branch grows, it rescans from
the starting block to recover earlier payments to newly derived addresses.

The dashboard reports payments first seen after startup when their blocks
have been checked and applied. It also rings the terminal bell if enabled in
your terminal. Pass `--no-bell` for visual notifications only.

## Watch a Pico Ledger on testnet4, signet or regtest

Run the node in a separate working directory for each network. For example, for testnet4:

```bash
nix run /path/to/min-btc-node -- --network testnet4
```

Connect an unlocked Pico Ledger with a USB data cable and leave it on its home
screen. Press **A** to open the watch list. Use **F5** to list serial ports,
**F6** to cycle through them, or enter the protocol port path in the USB field.
The Pico exposes two serial interfaces, and their names can vary. Enter an
optional name and starting block, then press **F7**. The node checks the selected
port before requesting the descriptor. Approve the privacy prompt on the Pico,
or press **Esc** to cancel. The imported descriptor covers receive and change
addresses.

Press **R** to show a receive address, type its index, and press **C** to request
clipboard copying. The screen shows the source and tracked index range. If there
are multiple eligible sources, press **Tab** to select one by entry number. The
index may already have been used. With a matching Pico network mode, verify the
full address and index on the unlocked Pico before receiving funds. Regtest
addresses begin with `bcrt1`; Pico firmware without an explicit regtest mode
shows `tb1` instead, so full-address verification is unavailable in that mode.
Use Pico firmware with an explicit regtest mode that displays `bcrt1` for
full-address verification on regtest. A manually entered account public key is
assumed to be an account-level BIP84 key. Clipboard copying requires `wl-copy` on
Wayland or `xclip` on X11 in the host `PATH`, including when using `nix run`.
Command success does not independently verify clipboard contents.

On Linux, your user needs access to the selected Pico protocol serial device.
Configure device permissions using your distribution's serial-device group or
udev rules, then reconnect or sign in again as required by that configuration.

Select `--network testnet4`, `--network signet` or `--network regtest`
explicitly. Testnet4, testnet3 and signet share testnet address and extended-key
encodings; regtest uses testnet extended keys but its own address prefix. The
Pico descriptor does not identify a chain, and the Pico cannot attest which
chain the node follows. Keep network data in separate working directories.
The descriptor contains no private keys, but reveals the wallet's addresses and
transaction history.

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

- **Starting height.** The scan starts at the earliest starting block in the
  saved watch list. New sources default to block 1. Set an inclusive starting
  block with `--scan-from-height` when adding a source with known history.
  Header sync still runs on a fresh setup.
- **Peers.** `--peers` accepts 1–16 and defaults to 3. Connected peers that
  serve compact filters can download batches in parallel. The scan can keep up
  to three batches per configured peer in its window. On mainnet, testnet4 and
  signet, filter batches require matching commitments from two distinct peer IPs.
  Regtest uses the local Bitcoin Core peer. Run it with
  `-blockfilterindex=1 -peerblockfilters=1`.
- **Resume.** The node stores block headers in `headers.dat` and keeps up to
  16 recent wallet checkpoints per scan in `wallet_scan.sqlite3`. After a
  chain reorganization, it restores the latest compatible checkpoint and
  scans forward on the higher-work branch. The first run after upgrading
  rechecks wallets saved before filter verification was introduced. Use
  separate working directories for mainnet, testnet4, signet and regtest.
- **Validation.** The node checks header linkage, difficulty and proof of
  work, compares compact-filter commitments and checks the transaction Merkle
  root of matching blocks. This is a light client with a peer quorum for
  filter data. Run Bitcoin Core for full consensus validation.

The Cargo workspace contains [`node`](node) for networking, scanning, persistence
and the Ratatui interface, and [`primitives`](primitives) for Bitcoin protocol
messages and filter decoding. See [BIP 157](https://bips.dev/157/) and
[BIP 158](https://bips.dev/158/) for compact block filters.
