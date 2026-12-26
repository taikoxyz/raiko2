# ZisK guests (experimental)

Two ZisK 1.5.0-alpha programs run the same shared code as the SP1 guests. They read the same inputs
and commit the same public output.

| Binary | Input | Output |
|---|---|---|
| `zisk-etna-range` | the private aligned range packet of `verify_sp1_range` | the SP1 child public input |
| `zisk-shasta-proposal` | bincode `GuestInput` | the proposal hash |

The host does not drive them yet. Nothing here is a production prover.

## Build

These steps ran in a clean Ubuntu 24.04 container. Install the
[ZisK dependencies](https://github.com/0xPolygonHermez/zisk/blob/v1.5.0-alpha/book/getting_started/installation.md#installing-dependencies)
first. They include the RISC-V GCC but no C library for it, and the guests compile zlib from C:

```bash
sudo apt-get install -y picolibc-riscv64-unknown-elf
```

Install the ZisK tools and their Rust toolchain. Cost measurements need no proving key:

```bash
curl -sSfO https://raw.githubusercontent.com/0xPolygonHermez/zisk/v1.5.0-alpha/ziskup/ziskup
bash ziskup --version 1.5.0-alpha --cpu --nokey
export PATH="$HOME/.zisk/bin:$PATH"
```

The 1.5.0-alpha archives were replaced on 24 December 2026. The first ones had no `zisk-estimate`, and
both report the same version. If the command is missing, run `ziskup` again or build it from the tag,
outside this repository:

```bash
git clone --depth 1 -b v1.5.0-alpha https://github.com/0xPolygonHermez/zisk.git
(cd zisk && cargo build --release --locked -p zisk-estimator --bin zisk-estimate)
export PATH="$PWD/zisk/target/release:$PATH"
```

Build from this directory, because Cargo reads the C compiler and archiver from `.cargo/config.toml`
here:

```bash
cargo-zisk build --release
```

To use another RISC-V GCC, for example one with newlib on macOS, export
`CC_riscv64ima_zisk_zkvm_elf` and `AR_riscv64ima_zisk_zkvm_elf`. macOS is not tested.

The ELFs are written to `target/elf/riscv64ima-zisk-zkvm-elf/release/`. `cargo-zisk` passes
`-C target-feature=+unaligned-scalar-mem,+zba`, `--cfg zisk_guest` and the default linker script, which
gives the guest 512 MiB of RAM and 1 GiB of input.

## Test

The tests compare MODEXP with revm and the blob KZG checks with c-kzg. They run on a normal host, where
ziskos replaces its circuits with software. On Linux that needs `nasm` and `libgmp-dev` but no ZisK
tools:

```bash
cargo test --locked --workspace --lib
```

They do not check the circuits or compile the code behind `cfg(zisk_guest)`, such as the `JUMPDEST`
scan. After a change there, run a packet in `ziskemu` as below.

CI runs the same command. After a dependency change in the shared crates, refresh `Cargo.lock` here too,
or `--locked` fails.

## Measure a range

Run these commands from the repository root. The first one exports a synthetic one-block packet. The
second one executes it on SP1 and saves the same private input for ZisK. The SP1 executor crashes with
signal 7 on the 64 MB of shared memory that Docker gives by default, so start a container with
`--shm-size=8g`:

```bash
work="$(mktemp -d)"
RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT="$work/packet.bin" \
  cargo test --locked -p raiko2-guest-common --lib \
  native_acceptance_verifies_genuine_ranges_and_exports_sgx_request
cargo run --locked --release -p raiko2-prover --example prove_etna_sp1 \
  --no-default-features --features sp1,etna-host,chain-spec-json -- \
  --request "$work/packet.bin" --l1-chain-id 1 --max-blocks 1 \
  --inbox 0x1111111111111111111111111111111111111111 \
  --verifier 0x0000000000000000000000000000000000000099 \
  --zisk-input "$work/range.zisk" --output "$work/sp1.json"
```

Then run the ZisK guest and estimate its proof time:

```bash
elf=guests/zisk/target/elf/riscv64ima-zisk-zkvm-elf/release/zisk-etna-range
ziskemu -e "$elf" -i "$work/range.zisk" --max-input-mem 1073741824 -X -o "$work/public.bin"
zisk-estimate -e "$elf" -i "$work/range.zisk" --no-asm --proof-type stark \
  --workers 1,2,4,8,16,32,64 --coordinator-on-worker
od -An -tx1 -v -N32 "$work/public.bin" | tr -d ' \n'
```

The last command must print the `range_pi` of `sp1.json`. The `gas` there is the SP1 cost in PGU.
`ziskemu -X` prints the steps and the trace cost. Its default input limit is 128 MiB. `zisk-estimate`
predicts the STARK proof time, without the final SNARK, on workers of one RTX 5090 each. This packet
costs about 34.5M PGU on SP1. On ZisK it takes about 9.4M steps and 4.6 s on one worker.

[A packet from the preparation CLI](../../docs/etna-sp1.md) works the same way, with its own chain ID,
Inbox and block limit. Do not pass a v9 packet to the guest directly. The guest accepts it, but JSON
decoding triples the steps of the packet above. The heaviest blocks of
[taiko-mono#22553](https://github.com/taikoxyz/taiko-mono/issues/22553) come from an exporter that is
not in this repository.

An input file holds the payload length as 8 little-endian bytes, then the payload, padded with zeros to
a multiple of 8. `zisk-shasta-proposal` reads its bincode `GuestInput` from the same format.

## What runs on the ZisK circuits

- All EVM precompiles, transaction signatures, SHA-256 and Keccak, through `zisk-zkvm-interface`.
- MODEXP. A modulus of five or six words uses the 384-bit modular circuit directly. Other sizes
  use `modexp_u64_c`.
- Blob KZG. `kzg-rs/` replaces the parts of `kzg-rs` that `raiko2-primitives` uses. It evaluates the
  blob polynomial with the 256-bit modular circuit and checks the opening with the ZisK KZG routine.
- The [ZisK `JUMPDEST` circuit](../sp1/revm-bytecode/src/legacy/jump_map/deferred_zisk.rs) builds
  jump tables on demand for cold code and for CREATE initcode and deployed code of at least 256 bytes.
  Unaligned buffers use the software decoder. `Bytecode::new_legacy` analyzes shorter code up front.

## Memory

The range packet stays in the input region, so a 480 MB packet does not need a second copy in RAM.
The heap is the size-class allocator of the SP1 guest (`../sp1/embedded-alloc`), installed through the
TLSF hook of ziskos. The default ZisK bump allocator never frees memory, and a block of 2,128
CREATE calls with 128 KiB of initcode exhausted it.
