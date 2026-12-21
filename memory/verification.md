# Verification

[CI](../.github/workflows/rust.yml) runs `cargo build --verbose` and `cargo test --verbose` from the workspace root. Choose checks proportionate to each change.

Testnet4 difficulty rules have synthetic and public-chain retarget vectors, and watch profiles are tested for network isolation. A live testnet4 run synchronized 167,587 headers from three peers on 2026-12-21. USB transport and cancellation have automated tests, but physical Pico export and end-to-end receive/change scanning have not yet been verified on hardware. Compare a derived receive address with the Pico before use.
