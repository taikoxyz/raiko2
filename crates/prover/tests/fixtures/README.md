# RISC0 receipt regressions

`risc0-3.1.0-groth16.json` is the complete genuine receipt from the retained
2026-11-12 CUDA SDK wrapping smoke (`functional-evidence.tar.gz`, member
`results/risc0-310-groth16/receipt.json`). The original receipt SHA-256 is
`8e932415ce593d1d888d52190aa7e7cd15f7474e917137418a4397e2449af793`; this copy adds a
trailing newline. Its retained report records strict non-dev verification before and
after Groth16 wrapping with registry SDK 3.1.0, corresponding to public
[`risc0/risc0` v3.1.0](https://github.com/risc0/risc0/tree/22c5fb90522cb4d9427d4af6c05e747d20be2b7f).
The wrapped image ID is
`691fbe91155b80f5edc7d0f3fb91b8065b84f2a3cb392312d7ace283ab23b34d`, the journal is
empty, and the verifier parameter digest is
`e71e6620a834f4d8dc1998476b865a9a6437a14474f9442cf8664f9ec22a5eee`.
The test independently verifies this receipt using the selected SDK and checks the
upstream Ethereum encoder's `0xe71e6620` selector.

`risc0-3.0-groth16.json` contains the seal, journal and image ID from
[`risc0-ethereum` v3.0.1 `TestReceiptV3_0.sol`](https://github.com/risc0/risc0-ethereum/blob/v3.0.1/contracts/test/TestReceiptV3_0.sol),
as shipped in registry crate `risc0-ethereum-contracts` 3.0.1 (Copyright 2025 RISC
Zero, Inc.; Apache-2.0). Its 3.0 verifier parameter digest is
`73c457ba541936f0d907daf0c7253a39a9c5c427c225ba7709e44702d3c6eedc`.
The regression rejects this old receipt both with its original parameters and
after relabelling it with the released 3.1 parameters.

These small fixtures test proof verification, tampering, serialization and seal
encoding. They do not replace current-source Shasta proposal/aggregation proving
or establish production capacity. Synthetic fake receipts in other adapter tests
only test claim metadata and are not proof-verification evidence.
