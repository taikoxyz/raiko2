# Precompile Status for Unzen

This document covers the precompiles that `raiko2` uses for Unzen blocks.

It answers three separate questions:

1. Which precompiles are active under the Unzen fork mapping?
2. Which active precompiles are routed through guest-specific crypto hooks?
3. Where do the RISC0 and SP1 guests differ?

Use this file together with:

- the upstream `alethia-reth` `crates/evm/src/spec.rs` tests at the explicit `rev` pinned in
  [`Cargo.toml`](../Cargo.toml)
- `guests/risc0/src/crypto.rs`
- `guests/sp1/src/crypto.rs`

## Fork Mapping

The mapping that selects the guest precompile set is `TaikoSpecId::into_eth_spec` in `alethia-reth`
`crates/evm/src/spec.rs`. `UNZEN` maps to `SpecId::OSAKA` and `ETNA` to `SpecId::AMSTERDAM`.
`GENESIS`, `ONTAKE`, `PACAYA`, and `SHASTA` all map to `SpecId::SHANGHAI`.

`ForkId::as_spec_id` in `crates/primitives/src/chain_spec.rs` mirrors this mapping for
chain-spec validation and preflight cache identity. Alethia selects the guest execution rules.

Both guest manifests pin `evm2` 1.0.0. Each guest has its own `Cargo.lock` and resolves one
copy of `evm2`, so `evm2::install_crypto` registers hooks with the provider that Alethia uses.

In `evm2::Precompiles::base`, Shanghai uses the Berlin precompile set. Osaka adds the Cancun
KZG precompile at `0x0A`, the Prague BLS12-381 precompiles at `0x0B` through `0x11`, and
`P256VERIFY` at `0x100`. Osaka also changes MODEXP pricing and input limits.

## Active Precompiles and Guest Hook Coverage

Every address below is active under Unzen. The hook columns show which methods of
`evm2::Crypto` each guest overrides.

| Address | Precompile | Introduced | RISC0 hook | SP1 hook |
| --- | --- | --- | --- | --- |
| `0x01` | `ECRECOVER` | Frontier | Yes | Yes |
| `0x02` | `SHA256` | Frontier | Yes | Yes |
| `0x03` | `RIPEMD160` | Frontier | No | No |
| `0x04` | `IDENTITY` | Frontier | No hook exists | No hook exists |
| `0x05` | `MODEXP` | Byzantium, repriced by Berlin and Osaka | Yes | Yes |
| `0x06` | `BN254_ADD` | Byzantium, repriced by Istanbul | Yes | No |
| `0x07` | `BN254_MUL` | Byzantium, repriced by Istanbul | Yes | No |
| `0x08` | `BN254_PAIRING` | Byzantium, repriced by Istanbul | No | No |
| `0x09` | `BLAKE2F` | Istanbul | No | Yes |
| `0x0A` | `KZG_POINT_EVALUATION` | Cancun | No | Yes |
| `0x0B` | `BLS12_381_G1_ADD` | Prague | No | Yes |
| `0x0C` | `BLS12_381_G1_MSM` | Prague | No | Yes |
| `0x0D` | `BLS12_381_G2_ADD` | Prague | No | Yes |
| `0x0E` | `BLS12_381_G2_MSM` | Prague | No | Yes |
| `0x0F` | `BLS12_381_PAIRING` | Prague | No | Yes |
| `0x10` | `BLS12_381_MAP_FP_TO_G1` | Prague | No | Yes |
| `0x11` | `BLS12_381_MAP_FP2_TO_G2` | Prague | No | Yes |
| `0x100` | `P256VERIFY` | Osaka | Yes | Yes |

`0x04` `IDENTITY` is a byte copy with no cryptographic work, so the `Crypto` trait defines no hook
for it.

## Coverage Gaps

SP1 alone overrides BLAKE2F compression (`0x09`), KZG verification (`0x0A`) and the
seven BLS12-381 operations (`0x0B` through `0x11`).
RISC0 alone overrides `bn254_g1_add` and `bn254_g1_mul`. SP1 accelerates those operations
through its patched `substrate-bn` crate.

## Backend Selection

Both guests disable the default features of `evm2` and enable `bn` and `no-tco`.
The `bn` feature selects `substrate-bn` for BN254. Neither guest enables `evm2`'s
`blst` or `c-kzg` feature.

Consequences:

- RISC0 hooks `0x06` and `0x07`, so there the `bn` backend (the `substrate-bn` crate) governs only
  `0x08` `BN254_PAIRING`. SP1 hooks none of the three, so there the `bn` backend governs `0x06`,
  `0x07`, and `0x08`.
- RISC0 uses `ark-bls12-381` for BLS12-381. SP1 selects the patched `bls12_381` crate
  through its crypto hooks. The experimental feature exposes the field-to-curve maps.
- For KZG (`0x0A`), RISC0 uses arkworks and SP1 uses the patched `bls12_381` crate.

`Sp1GuestCrypto::sha256` delegates to `sha2` and `secp256k1_ecrecover` to `k256`.
`guests/sp1/Cargo.toml` selects SP1 forks of both crates.

SP1 accelerates BN254 without a hook. The `[replace]` block in
`guests/sp1/Cargo.toml` replaces `substrate-bn` with SP1's fork, whose base-field arithmetic runs on
SP1's BN254 field precompiles, and `0x06`, `0x07`, and `0x08` all reach that backend through the
`Crypto` trait defaults. An `Sp1GuestCrypto` override that does the curve arithmetic in ordinary
guest code bypasses the patched backend, so do not add one for these addresses.

For `0x100` `P256VERIFY`, `Sp1GuestCrypto::secp256r1_verify_signature` calls SP1's patched
`p256` 0.13.2 to use its secp256r1 syscalls. The default implementation in `evm2` uses
`p256` 0.14. RISC0 calls `risc0_crypto_evm::secp256r1_verify`.

## SP1 BLS12-381 and BLAKE2F

The SP1 guest and the Etna workload experiment install the same crypto provider.
`evm2` checks the call length, gas and EVM padding. The BLS hooks decode
canonical field elements and translate between the EVM and library Fp2 component orders.
ADD accepts all curve points. MSM and pairing check the subgroup before skipping a zero
scalar or a pair containing infinity. The G2 map handles the zero field element separately
because the pinned library selects a degenerate candidate there.

BLAKE2F keeps the EIP-152 round count, counter and final flag. On RV64 the compression
function combines disjoint rotation halves with a register ADD. The rotation by 63 needs no
shift. It adds the word to itself, and SLT gives the bit that moves to the bottom. The host
tests compare it with evm2 around the ten-round schedule boundary. Run the guest tests with
`cargo test --manifest-path guests/sp1/Cargo.toml --locked --lib`.
Measure the compiled guest separately to exercise the RV64 instructions.

## SP1 MODEXP

`guests/sp1/src/modexp.rs` runs `0x05` on SP1's 256-bit multiplication and addition syscalls. Each
step computes `r = x * y mod m`. The prover computes the quotient `q` outside the proof and passes
it in as a hint. The guest computes `x * y + q * (B - m)` exactly, where `B` is the first power of
`2^256` that holds the operands, and stops unless the high half equals `q`. That equality gives
`x * y = q * m + r`, so a wrong hint can only make the proof fail. The final result must also be
below `m`, so each input has exactly one accepted output.

Operands of at most 32 bytes use one modular multiplication syscall per step and need no hints. The
host tests compare the result with evm2 and try dishonest hints.

## KZG Clarification

For EVM calls to `0x0A`, evm2 handles gas, input length, the versioned hash and the return
value. Both guests accelerate the SHA-256 step. SP1 also verifies the proof in
`guests/sp1/src/bls.rs`. It checks the supplied field encodings and compressed points, then checks
`e(C - y G1 + z proof, G2) = e(proof, tau G2)`. Both G2 points are constants of the trusted setup,
so the guest computes their line coefficients once and needs no G2 multiplication.

Raiko2 verifies blob data separately in `crates/primitives/src/blob/util.rs`. That path uses the
pinned `kzg-rs` library but never calls the EVM precompile.

## What This Document Does Not Establish

This document establishes the active Unzen precompile address set and the guest hook coverage
`raiko2` installs today.

It does not establish which of these precompiles real proposals actually reach. Whether Taiko
execution ever touches `0x0A`, `0x0B` through `0x11`, `0x08`, or `0x09` depends on transaction
content and execution trace, and has not been traced. Treat the newly activated addresses as a
correctness surface that is now reachable in principle, not as a measured hot path.
