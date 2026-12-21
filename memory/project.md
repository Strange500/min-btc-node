# Project context

min-btc-node is a Rust terminal watch-only Bitcoin light client. The [README](../README.md) describes its user interface, scan and validation model.

- [node](../node): CLI, network synchronization, wallet, persistence and terminal UI. Network selection starts in [main.rs](../node/src/main.rs), watch sources in [watch_profile.rs](../node/src/watch_profile.rs), and the watch form in [tui/watch_form.rs](../node/src/tui/watch_form.rs).
- [primitives](../primitives): Bitcoin protocol primitives, including [network parameters](../primitives/src/network.rs).
- [CI](../.github/workflows/rust.yml): Cargo build and tests.

The repository is separate from Pico Ledger. The node imports its approved public descriptor over USB using [pico_usb.rs](../node/src/pico_usb.rs).
