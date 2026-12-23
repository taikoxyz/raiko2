# Etna SP1 witness encoding experiment

**Try raw Comet and blob frames on the private SP1 path first.** Across three
archived devnet ranges (240 blocks, 322 transactions), this saved 191,851,091
PGU and 29.30% of stdin bytes. Switching the rest of the metadata to
MessagePack saved another 8,298,453 PGU, or 0.41 percentage points of the
original workload. It also grew the diagnostic ELF by 2,182,928 bytes.
Keep external ETN9, SGX, client jobs, and the existing public input unchanged
for a first rollout. These experiments add no production decoder or guest.

## Measurements

All entries are full SP1 6.8.1 CPU executions with gas estimation. Values in
the table are millions of PGU, with the last column relative to A. Savings
use sums of PGU across ranges. The seven synthetic controls are separate.

| Blocks | Transactions | A · ETP9 | B · raw frames | C · raw + MessagePack | B saved |
|---|---:|---:|---:|---:|---:|
| 1–120 | 5 | 310.621 | 263.630 | 263.704 | 15.13% |
| 1398–1457 | 129 | 669.368 | 614.209 | 609.679 | 8.24% |
| 1458–1517 | 188 | 1055.084 | 965.384 | 961.542 | 8.50% |
| Total | 322 | 2035.073 | 1843.222 | 1834.924 | 9.43% |

| Devnet metric | A | B | C |
|---|---:|---:|---:|
| Total stdin bytes | 9,048,480 | 6,396,824 | 6,158,792 |
| Total header and metadata bytes | 6,715,344 | 2,706,328 | 2,468,296 |
| Maximum container peak in MiB | 4,387 | 4,382 | 4,428 |

[Per-run data](samples.csv) includes packet hashes, complete public values,
instruction counts and memory. Memory is cgroup v2 `memory.peak` from one
fresh container per run including SDK and VM overhead. The largest runs have
similar peaks. The SDK reported zero touched addresses here, so guest heap
usage is unknown. Each variant uses its own ELF. Code layout, dependencies
and key order contribute to whole-program differences. No proof generation,
GPU latency, or SGX throughput measurements were made.

Every A/B/C triple exited successfully and committed identical 32-byte
public values. The eight original A runs repeated with identical PGU.
B saved 18.57% on `cold128` (128 contracts in one block) and 16.60% on
`reuse8` (8 contracts over 10 blocks). All accepted captures used one blob.
Go unit tests also exercise two small blob stand-ins and their order.
Malformed inputs produced exit code 1 and empty public values in 15 SP1 runs.
Both guests rejected changed Comet bytes, changed blob bytes, swapped blocks,
a maximum u32 frame length, nonzero new padding, a truncated blob and trailing
data. B also rejected simultaneous inline and framed blocks.

## Format and Go boundary

- **A** uses the production `encode_sp1` path and the checked-in range ELF.
  This comparison requires aligned ETP9 inputs. It excludes the fallback at
  the packet size limit.
- **B** uses `EPX1` for private SP1 input and `ETX1` for cross-language tests.
  After four magic bytes and a little-endian u32 metadata length, keep the
  v9 JSON schema with `payload.input.consensus.original_blocks` and
  `payload.data_source.tx_data_from_blob` set to `[]`. Append ordered Comet
  blocks, then ordered blobs. Counts come from `payload.input.range.blocks`
  and `payload.data_source.blob_commitments`. Each frame contains a u32
  little-endian length, that many bytes and zeroes to round **that frame**
  including its length up to a multiple of eight. Keep the original code and
  trie node tail. EPX1 uses ETP9 space-padded JSON and code hints. ETX1 uses
  unpadded JSON and the ETN9 tail. Header plus metadata stays within 64 MiB
  and each complete packet within 512 MiB.
- **C** uses private `EPX2`. Go encodes the same metadata tree as a sorted
  MessagePack map using compact integers and zero padding to eight bytes
  included in the u32 length. It copies B's frames and aligned tail.
  Rust uses `rmp-serde` in human-readable mode to preserve field conventions
  such as hex strings. This tests replacing the JSON document. A purpose-built
  typed schema could have different costs.

The standard-library Go reader parses ETX1 independently. It compares metadata,
frames and the opaque tail against Rust's **re-encoded** ETN9 reference.
Rust witness deserialization sorts some state nodes and indices. Using an
original unsorted fixture in this byte-order comparison can fail even when
the Rust round trip succeeds. Go uses `json.Number` to preserve integers.
Rust accepted all ten Go re-encodings and recovered the same canonical v9
bytes. B also executed Go ETX1 for `single` and `devnet-0-120` with matching
outputs. Go produced all ten C inputs. These tools take trusted fixtures only.
The [external Go provider](../../../docs/etna-client-integration.md) still
needs its own Etna validation path.

## Reproduce

Use the pinned Raiko2 base `4a7a9bdb5465f92f8b6f0aa625a8a9c1a913608e` and
the experiment files in this directory. Captured witnesses are excluded.
Start from the repository root with `PYTHON_BIN` set to the managed Python
interpreter. The staging script checks the source hashes and requires a
disposable archive. Keep the host Cargo target shared.

```sh
base=4a7a9bdb5465f92f8b6f0aa625a8a9c1a913608e
exp="$PWD/experiments/etna-pos-workload"
tool="$exp/transport"
work=$(mktemp -d)
target="$PWD/target"
mkdir "$work/b" "$work/c" "$work/out"
git archive "$base" | tar -x -C "$work/b"
git archive "$base" | tar -x -C "$work/c"
"$PYTHON_BIN" "$tool/stage.py" "$work/b"
"$PYTHON_BIN" "$tool/stage.py" --msgpack "$work/c"
(
  cd "$work/b"
  CARGO_TARGET_DIR="$target" cargo build --locked -p raiko2-guest-common \
    --features etna-wire --example transport
  RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT="$work/single.etn9" \
  RAIKO2_ETNA_TEST_REQUEST_OUTPUT="$work/hundred.etn9" \
  CARGO_TARGET_DIR="$target" cargo test --locked -p raiko2-guest-common \
    --features etna-wire --lib etna::
)
pack="$target/debug/examples/transport"
"$pack" pack "$work/single.etn9" "$work/out"
prefix="$work/out/single"
(
  cd "$tool/go"
  go test ./...
  go run . "$prefix.etn9" "$prefix.etx1" "$prefix.go.etx1"
  go run ./msgpack "$prefix.epx1" "$prefix.epx2"
)
"$pack" check "$work/single.etn9" "$prefix.go.etx1"
```

For the storage controls, apply [storage-scale.patch](../fixtures/storage-scale.patch)
in a fresh base archive and run `cargo test -p raiko2-guest-common --features
etna-wire --lib etna_local_calibration -- --ignored --nocapture`. Set
`ETNA_SHARED=false`, `ETNA_READ=true` and `ETNA_BENCH_OUTPUT`. Use
`(ETNA_N, ETNA_BLOCKS, ETNA_EXTRA_SLOTS)` of `(128,1,6)` and `(8,10,2)`.
Older pooled captures were reframed into ETN9 before running the same packer.
The original three devnet public values were also checked against prior runs.

Build B and C separately using the repository SP1 toolchain and the normal
guest RISC-V flags, from each archive's `guests/sp1` directory. For C only,
resolve the scratch guest lock first with `cargo +succinct metadata
--format-version 1 --filter-platform riscv64im-succinct-zkvm-elf`. Check that
only `rmp-serde 1.3.1` and `rmp 0.8.15` were added. This run used local path
patches to those exact cached crates for offline resolution. Set `out` to a
separate writable output directory for each build and `snapshot` to its archive.

```sh
cargo prove build --ignore-rust-version --features etna \
  --binaries sp1-etna-range --output-directory "$out" --locked \
  --workspace-directory "$snapshot"
```

Use the [SDK runner instructions](../README.md) with one change. Copy
`runner.rs` and remove the three `stdin.write(&...)` lines, keeping only
`stdin.write_slice(&packet)`. The production range entrypoint reads one packet.
Use `run-isolated.sh "$elf" "$packet" 0 0 120 "$report"` for A, B and C with
the corresponding `.etp9`, `.epx1` and `.epx2` inputs. The three CLI numbers
are ignored by this runner. Give the container read access to the inputs.
Use a fresh output path each time. For peak memory, read
`/sys/fs/cgroup/memory.peak` in the same container after the runner exits,
preserving its exit status. Compare exit codes and public values before
comparing the top-level `gas` from `ExecutionReport::gas()`.

| Artifact | SHA-256 |
|---|---|
| A range ELF | `17c561508563d4e9b78f91700ebcad0fae1fa8c4cb5bab36e310db6179c9c803` |
| B range ELF | `2369bc41ab43a6db65aacf163dda8cc9f0384a2328b7b31309d829295098dccc` |
| C range ELF | `1a5b1adc488b569320f7abeea516b40eb6e0fe593e704bd2b074e643a38b2f57` |
| SDK runner | `68bf961901a2941130a91c33230276c7066880b376e5fcc530c6e9a7439bb493` |
| CPU runtime image | `d617f1b5c2a18778ba357ba0528e973bd24992b0dd18000dfbca059f4a15ebda` |
