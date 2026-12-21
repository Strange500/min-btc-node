# Verification

[CI](../.github/workflows/rust.yml) runs `cargo build --verbose` and `cargo test --verbose` from the workspace root. Choose checks proportionate to each change.

For the proposed Pico watch-only integration, verify the exact exported descriptor, both receive and change branches, range extension and rescanning, network selection and persisted-state isolation. Exercise USB approval, rejection, disconnect and timeout, and compare derived receive addresses with the device. Hardware and end-to-end compatibility have not yet been verified for this integration.
