# Precompile Status for Unzen

This document describes the precompile surface relevant to the current `raiko2` proving path. Every
Taiko network runs the Unzen fork.

It answers three separate questions:

1. Which precompiles are active under the Unzen fork mapping?
2. Which active precompiles are routed through guest-specific crypto hooks?
3. Where do the RISC0 and SP1 guests differ?

Use this file together with:

- the upstream `alethia-reth` `crates/evm/src/spec.rs` tests at the explicit `rev` pinned in
  [`Cargo.toml`](../Cargo.toml), the source of truth for the active Alethia v2.6 revision
- `guests/risc0/src/crypto.rs`
- `guests/sp1/src/crypto.rs`

## Fork Mapping

The mapping that selects the guest precompile set is `TaikoSpecId::into_eth_spec` in `alethia-reth`
`crates/evm/src/spec.rs`, at the revision raiko2 pins: `UNZEN` maps to `SpecId::OSAKA`, while
`GENESIS`, `ONTAKE`, `PACAYA`, and `SHASTA` all map to `SpecId::SHANGHAI`.

`raiko2` mirrors this host-side in `ForkId::as_spec_id`
(`crates/primitives/src/chain_spec.rs:376-377`), where `TaikoFork::Unzen` maps to `SpecId::OSAKA`
and every other Taiko fork falls through to `SpecId::SHANGHAI`. The two agree, but the mirror has
no callers outside that file: it feeds chain-spec validation and preflight cache identity, not guest
execution. Editing it does not change what the guest runs.

This document describes `revm-precompile` version `43.0.3`, used by the Alethia v2.6 execution
path. `guests/risc0/Cargo.toml` directly pins `revm-precompile` `43.0.3`, while
`guests/sp1/Cargo.toml` directly pins both `revm` and `revm-precompile` `43.0.3`. The guest-specific
`install_crypto` calls therefore register hooks into the same `43.0.3` global used by execution.

Each guest lockfile also retains `revm-precompile` `41.0.0` through `taiko-mono`'s `protocol`
dependency and its older Alethia `0fb47d9` / Reth `f2eecc65` graph. There are consequently two
`revm-precompile` copies in each guest lockfile; the `41.0.0` copy belongs to that retained graph,
not the Alethia v2.6 execution and guest-hook path described here. The guests are excluded from the
root workspace, so they carry independent lockfiles and the root lockfile does not govern them.

In `43.0.3`, `SHANGHAI` collapses to `PrecompileSpecId::BERLIN` while `OSAKA` maps to
`PrecompileSpecId::OSAKA`, composed as:

```
osaka   = prague + modexp::OSAKA + secp256r1::P256VERIFY_OSAKA
prague  = cancun + bls12_381::precompiles()
cancun  = berlin + kzg_point_evaluation::POINT_EVALUATION
berlin  = istanbul + modexp::BERLIN
istanbul = byzantium + bn254 repricing + blake2::FUN
byzantium = homestead + modexp::BYZANTIUM + bn254::{add,mul,pair}::BYZANTIUM
homestead = ECRECOVER + SHA256 + RIPEMD160 + IDENTITY
```

`revm` names its floor set `homestead`, though `0x01` through `0x04` were live from Frontier; the
crate folds Frontier through Spurious Dragon into that set.

Unzen therefore activates nine addresses that the previous `SHANGHAI` mapping never had: `0x0A`,
`0x0B` through `0x11`, and `0x100`.

## Active Precompiles and Guest Hook Coverage

Every address below is active under Unzen. The `Crypto` trait exposes 17 overridable methods;
`Risc0GuestCrypto` overrides 6 and `Sp1GuestCrypto` overrides 12.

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
| `0x100` | `P256VERIFY` | Osaka | Yes | No |

`0x04` `IDENTITY` is a byte copy with no cryptographic work, so the `Crypto` trait defines no hook
for it.

The hook columns record `Crypto` trait overrides only. A `No` under SP1 does not mean the precompile
runs as ordinary guest code: `0x06`, `0x07`, `0x08`, and `0x100` have no SP1 hook and still reach
SP1 precompiles through patched crates (see Backend Selection).

## Coverage Gaps

SP1 alone overrides BLAKE2F compression (`0x09`), KZG verification (`0x0A`) and the
seven BLS12-381 operations (`0x0B` through `0x11`).
RISC0 alone overrides `bn254_g1_add`, `bn254_g1_mul`, and `secp256r1_verify_signature`. SP1
accelerates `0x06`, `0x07`, and `0x100` through the patched `substrate-bn` and `p256` crates.

## Backend Selection

Both guests build `revm-precompile` with `default-features = false, features = ["bn"]`. That
selects the `bn` crate for BN254 and enables neither `blst` nor `c-kzg`.

Consequences:

- RISC0 hooks `0x06` and `0x07`, so there the `bn` backend (the `substrate-bn` crate) governs only
  `0x08` `BN254_PAIRING`. SP1 hooks none of the three, so there the `bn` backend governs `0x06`,
  `0x07`, and `0x08`.
- RISC0 uses `ark-bls12-381` for BLS12-381. SP1 selects the patched `bls12_381` crate
  through its crypto hooks. The experimental feature exposes the field-to-curve maps.
- For KZG (`0x0A`), RISC0 uses arkworks and SP1 uses the patched `bls12_381` crate.

`Sp1GuestCrypto::sha256` delegates to `sha2` and `secp256k1_ecrecover` to `k256`.
`guests/sp1/Cargo.toml` selects SP1 forks of both crates.

SP1 accelerates BN254 the same way, without a hook. The `[patch.crates-io]` block in
`guests/sp1/Cargo.toml` replaces `substrate-bn` with SP1's fork, whose base-field arithmetic runs on
SP1's BN254 field precompiles, and `0x06`, `0x07`, and `0x08` all reach that backend through the
`Crypto` trait defaults. An `Sp1GuestCrypto` override that does the curve arithmetic in ordinary
guest code bypasses the patched backend, so do not add one for these addresses.

SP1 accelerates `0x100` `P256VERIFY` the same way. The same block replaces `p256` with SP1's fork,
whose curve points are SP1's secp256r1 points, so the point additions and doublings of a
verification run as SP1 secp256r1 syscalls. `0x100` reaches that crate through the `Crypto` trait
default for `secp256r1_verify_signature`, because `revm-precompile` is built without its
`p256-aws-lc-rs` feature. The same warning applies: do not add an `Sp1GuestCrypto` override that
does this curve arithmetic in ordinary guest code.

## SP1 BLS12-381 and BLAKE2F

The SP1 guest and the Etna workload experiment install the same crypto provider.
`revm-precompile` still checks the call length, gas and EVM padding. The BLS hooks decode
canonical field elements and translate between the EVM and library Fp2 component orders.
ADD accepts all curve points. MSM and pairing check the subgroup before skipping a zero
scalar or a pair containing infinity. The G2 map handles the zero field element separately
because the pinned library selects a degenerate candidate there.

BLAKE2F keeps the EIP-152 round count, counter and final flag. On RV64 the compression
function combines disjoint rotation halves with a register ADD. The rotation by 63 needs no
shift. It adds the word to itself, and SLT gives the bit that moves to the bottom. The host
tests compare it with revm around the ten-round schedule boundary. Run the guest tests with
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
host tests compare the result with revm and try dishonest hints.

## KZG Clarification

For EVM calls to `0x0A`, revm handles gas, input length, the versioned hash and the return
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
