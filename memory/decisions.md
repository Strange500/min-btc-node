# Decisions and open work

- The existing client watches addresses and public descriptors. It is a light client rather than a fully validating node; see [README: How a scan works](../README.md#how-a-scan-works).
- The Pico watch-only integration targets testnet4, as testnet4 replaces the older testnet3 and matches the Pico's testnet address and key encodings. The encodings do not identify a particular test chain. See the [Pico workflow](../README.md#watch-a-pico-ledger-on-testnet4).
- Direct USB import requests the Pico's approved public account descriptor. The node scans receive and change branches without receiving private keys. USB transport is implemented in [pico_usb.rs](../node/src/pico_usb.rs); signing is outside this integration.
