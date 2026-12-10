# raiko2-zk-gas-conformance

Test-only checks that raiko2's locked alethia-reth zk gas metering matches taiko-mono's
Lean-checked corpus (`testdata/zk_gas_vectors`), on a 64-bit host and inside a riscv32 RISC Zero
guest. Nothing in production depends on this crate or on the guest.

| Test | What runs | Compared with |
| --- | --- | --- |
| `tests/meter_vectors.rs` | every vector of `meter-vectors.json` through the production `ZkGasMeter` | the Lean-generated expectations |
| `tests/width_rows.rs`, native | the harness vectors named by `guest-width-vectors.json` through the production `TaikoEvmFactory` | `cases/<id>.json`, `traces/<id>.jsonl`, and each row's `alethia32` result |
| `tests/width_rows.rs`, `risc0` feature | the same vectors inside `guests/risc0-zk-gas-width` (riscv32, executed, never proven) | the same, and the guest must report a 32-bit `usize` |
| `tests/locks.rs` | — | this crate's `Cargo.lock` ⊆ the root `Cargo.lock`; the width guest's ⊆ `guests/risc0/Cargo.lock` |

The width rows are the steps whose result depends on `usize`'s width. Their `alethia32` entry is
Lean's model of alethia-reth's 32-bit wide-length adapter, which must equal the 64-bit result.

## Layout

- The crate is its own workspace because the root `Cargo.toml` is an input of the production guest
  provenance fingerprint. `tests/locks.rs` keeps every dependency on raiko2's production pins.
- `guests/risc0-zk-gas-width` runs `harness::run_cases` and commits the result. Its ELF stays in a
  target directory and is never exported to `crates/guests/elf`.
- `scripts/zk-gas/build-width-guest.sh` builds that guest with the toolchain image, RUSTFLAGS and C
  toolchain that `xtask-build-guest` uses for the production RISC0 guest, read from xtask.
- `zk-gas-vectors.ref` pins the taiko-mono commit whose corpus CI checks out
  (`.github/workflows/zk-gas-vectors.yml`).

## Running locally

```bash
# A taiko-mono checkout at the commit in zk-gas-vectors.ref.
export ZK_GAS_VECTORS_DIR=/path/to/taiko-mono/testdata/zk_gas_vectors
export ZK_GAS_VECTORS_REQUIRED=1   # fail instead of skipping when an input is missing

cd crates/zk-gas-conformance
cargo test --locked --features trace           # meter vectors, native width rows, lockfiles

export ZK_GAS_WIDTH_GUEST_ELF="$(../../scripts/zk-gas/build-width-guest.sh ../../target/zk-gas-width-guest)"
RISC0_SKIP_BUILD_KERNELS=1 cargo test --locked --features risc0 -- --nocapture
```

## Refreshing the lockfiles

When the root `Cargo.lock` or `guests/risc0/Cargo.lock` moves (an alethia-reth bump, say),
`tests/locks.rs` fails until both copies follow. Update any dependency spec this crate copied from
the root `Cargo.toml`, then re-derive each lockfile from its production counterpart:

```bash
cp Cargo.lock crates/zk-gas-conformance/Cargo.lock
(cd crates/zk-gas-conformance && cargo metadata --format-version 1 > /dev/null)
cp guests/risc0/Cargo.lock guests/risc0-zk-gas-width/Cargo.lock
(cd guests/risc0-zk-gas-width && cargo metadata --format-version 1 > /dev/null)
```

`cargo metadata` drops the packages the smaller graph does not use; `tests/locks.rs` then proves
no pin moved.

## Trace hooks

The `trace` feature turns on alethia-reth's `zk-gas-trace` hooks, which only report charges.
`harness::run_cases` runs every vector untraced and traced and fails if the two frame results
differ.
