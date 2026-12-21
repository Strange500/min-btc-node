# Decisions and open work

- The existing client watches addresses and public descriptors. It is a light client rather than a fully validating node; see [README: How a scan works](../README.md#how-a-scan-works).
- The Pico watch-only integration targets testnet4, as testnet4 replaces the older testnet3 and matches the Pico's testnet address and key encodings. The encodings do not identify a particular test chain. See the [Pico workflow](../README.md#watch-a-pico-ledger-on-testnet4).
- Direct USB import requests the Pico's approved public account descriptor. The node scans receive and change branches without receiving private keys. USB transport is implemented in [pico_usb.rs](../node/src/pico_usb.rs); signing is outside this integration.
- Indexed receive addresses use the explicit receive branch of supported testnet4 Pico descriptors or normalized BIP84 account public keys, and are limited to the tracked range. The index is chosen by the user, not claimed fresh; verify the full address and index on the unlocked Pico before use. See the [Pico workflow](../README.md#watch-a-pico-ledger-on-testnet4).
