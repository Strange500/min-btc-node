# Decisions and open work

- The existing client watches addresses and public descriptors. It is a light client rather than a fully validating node; see [README: How a scan works](../README.md#how-a-scan-works).
- The user wants Bitcoin testnet support and direct USB watch-only integration with Pico Ledger. The intended testnet variant is not yet specified. The Pico can export an approved public account descriptor; end-to-end compatibility has not yet been verified.
- Whether to reuse the Pico Ledger CLI transport or extract shared code into a crate remains open. Signing integration is not part of the current watch-only request.
