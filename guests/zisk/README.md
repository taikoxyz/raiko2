# ZisK guests (experimental)

Two ZisK 1.5.0-alpha programs run the same shared code as the SP1 guests. They read the same inputs
and commit the same public output.

| Binary | Input | Output |
|---|---|---|
| `zisk-etna-range` | the private aligned range packet of `verify_sp1_range` | the SP1 child public input |
| `zisk-shasta-proposal` | bincode `GuestInput` | the proposal hash |

The host does not drive them yet. Nothing here is a production prover.

## Build

Install the ZisK 1.5.0-alpha toolchain with `ziskup`, then build from this directory:

```bash
cargo-zisk build --release
```

The ELFs are written to `target/riscv64ima-zisk-zkvm-elf/release/`. `cargo-zisk` passes
`-C target-feature=+unaligned-scalar-mem,+zba`, `--cfg zisk_guest` and the default linker script, which
gives the guest 512 MiB of RAM and 1 GiB of input.

## Run

An input file holds the payload length as 8 little-endian bytes, then the payload, padded with zeros to
a multiple of 8. The payload is the same file the SP1 executor reads as stdin.

```bash
ziskemu -e zisk-etna-range -i packet.bin --max-input-mem 1073741824 -X -o public.bin
zisk-estimate -e zisk-etna-range -i packet.bin --no-asm --proof-type stark \
  --workers 1,2,4,8,16,32,64 --coordinator-on-worker
```

`ziskemu -X` prints the steps and the trace cost. Its default input limit is 128 MiB.
`zisk-estimate` predicts the STARK proof time, without the final SNARK, on workers of one RTX 5090
each, from one execution.

## What runs on the ZisK circuits

- All EVM precompiles, transaction signatures, SHA-256 and Keccak, through `zisk-zkvm-interface`.
- MODEXP. A modulus of five or six words uses the 384-bit modular circuit directly. Other sizes
  use `modexp_u64_c`.
- Blob KZG. `kzg-rs/` replaces the parts of `kzg-rs` that `raiko2-primitives` uses. It evaluates the
  blob polynomial with the 256-bit modular circuit and checks the opening with the ZisK KZG routine.
- Jump destinations of cold code, through the ZisK `JUMPDEST` circuit
  (`../sp1/revm-bytecode/src/legacy/jump_map/deferred_zisk.rs`). CREATE initcode still uses the
  software analysis of `Bytecode::new_legacy`.

## Memory

The range packet stays in the input region, so a 480 MB packet does not need a second copy in RAM.
The heap is the size-class allocator of the SP1 guest (`../sp1/embedded-alloc`), installed through the
TLSF hook of ziskos. The default ZisK bump allocator never frees memory, and a block of 2,128
CREATE calls with 128 KiB of initcode exhausted it.
