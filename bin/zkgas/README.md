# Native Unzen guard replay

Replay an ordinary Shasta proposal locally from its canonical GuestInput bincode.
The host validates the proposal through the normal stateless reconstruction path.
Select the collector and admission profile explicitly and use a fresh output path.

```sh
cargo run --locked -p zkgas --bin zkgas-unzen-guard-native -- \
  --input-bincode proposal.bin --collector reserves-only \
  --execution-profile legacy-unzen --output reserves.json
```

`legacy-unzen` preserves production admission. The offline `evm-gas-only` profile
replaces the fresh Unzen meter's block limit with `u64::MAX` for explicitly
labelled experiments. Both profiles retain EVM gas limits and proposal validation.

`disabled` records the public output and ordered raw Unzen scores. `reserves-only`
also records committed and attempted reserves, and quotes the committed work under
`linear-key` and `pair-aware`. Each proposal total is the sum of per-block ceilings,
in PGU-equivalent units. Failed observations or quotes have null values and
diagnostics. Native elapsed nanoseconds cover proposal reconstruction and validation.
Measured SP1 gas and proof time require a separate measurement.

Reports record the SHA-256 and length of the exact canonical input and the SHA-256
of the running executable. Builds may additionally supply `ZKGAS_SOURCE_REVISION`
and `ZKGAS_SOURCE_DIRTY` for source labels. Format version 1 retains the historical
comparison fields and identifies this implementation as `standalone-unzen-guard`.
The `full-shadow` reference runs in its separately pinned historical executable.

Rust callers can use `raiko2_unzen_guard::collect_proposal_guard_receipts(&input,
collector, execution_profile)` directly.

## Draft integration

The dependency on Alethia Reth PR #280 is temporarily pinned to its reviewed
development commit `df56dbb432fe668d92d702e3acd8f227b5ef829d`. Landing requires
repinning to the reviewed canonical main revision. The workspace now uses OP Reth
2.7, Alloy 2.5 and Rust 1.99. These changes affect both guest dependency closures
and source fingerprints. Packaged guest programs, verification keys and provenance
belong to the previous inputs. Both backend guest builds and provenance checks are
required before treating the dependency upgrade as release-ready.

## Standalone regression tools

Run from the repository root. The external corpus, canonical inputs and historical
receipts are distributed with [Atlas #40](https://github.com/taikoxyz/raiko2-atlas/pull/40).
Use a fresh directory or filename for each attempt.

### Construct a canonical GuestInput

The optional fixture binary takes a JSON ProgramRequest, executes signed transactions,
checks the requested opcode counts against the EVM inspector, and validates the complete
proposal. The recording database identifies the prestate needed to replay it. A successful
export includes every requested candidate. Profiles apply to both construction and replay.

```sh
printf '%s\n' '{"schema_version":1,"program":{"code_hex":"0x00","input_hex":"0x","expected_route_counts":{"opcode:0x00":1}}}' > request.json
cargo run --locked -p zkgas --features fixture --bin zkgas-fixture -- \
  --input request.json --execution-profile evm-gas-only \
  --output input.json --output-bincode input.bin --report fixture.json
```

Finite case catalogs use `{"schema_version":1,"cases":[...]}`. Each case supplies
`sample_id`, a relative `request_path`, and the exact request file's `request_sha256`.
Use `python3 bin/zkgas/bench/select_program_request.py --catalog cases.json --sample-id
case-1 --output request.json` to extract the selected bytes before constructing the input.
The fixture integration tests provide concrete access-list, initial storage, authorization,
contract creation, revert and multiblock ProgramRequests.

### Replay a finite corpus and compare receipts

A schema-v1 input catalog declares `execution_profile` and a finite list of `rows`.
Each row declares the decoded `input_sha256`, `canonical_byte_length`, and an `input`
object with `path`, `compression` (`none` or `gzip`), encoded `sha256` and `byte_length`.
Paths are relative to the catalog or absolute for private operator indexes. Hashes in
the reference manifest bind both the encoded file and its decoded contents for gzip.

```sh
python3 bin/zkgas/bench/unzen_guard_corpus.py \
  --catalog inputs.json --reference-manifest reference-manifest.json \
  --candidate target/debug/zkgas-unzen-guard-native --candidate-sha256 "$CANDIDATE_SHA256" \
  --reference-sha256 "$REFERENCE_SHA256" --execution-profile evm-gas-only --output attempt-1
python3 bin/zkgas/bench/unzen_guard_collector_parity.py \
  --manifest attempt-1/manifest.json --output comparison.json
```

The candidate runs both collectors on the same verified canonical bytes. A reference
Full Shadow receipt comes from the supplied reference manifest. Legacy manifests use
one executable hash for all reports. An explicit `reference_executable_sha256` applies
only to Full Shadow. The driver retains commands, outcomes and compressed reports per
input. Inspect `parity.json` for receipt and public-output differences and `formula.json`
for independent per-block and proposal arithmetic. Exit code 2 indicates an incomplete
comparison. Retry under a fresh output directory. Each invocation starts a private Linux subreaper and bounds wall time, process-tree
memory, disk and output. It requires readable procfs PSS data, pidfds and permission
to signal through them (Linux 5.3+). Run disjoint shards with fresh output directories.

### Independently sample one SP1 program

The separate sampler workspace pins SDK 6.3.0. It accepts one opaque input buffer and
an explicit ELF. A program manifest binds `schema_version: 1`, `execution_profile`,
`elf_sha256` and `sp1_sdk_version`. The report records the program manifest, Cargo manifest,
lockfile, executable, options and input hashes, public values, exit code and normalized
proposal PGU. The resource receipt identifies the runner's four Linux shared-memory
objects for receipt-based cleanup by the process supervisor.

```sh
cargo +1.95.0 run --release --locked --manifest-path bin/zkgas/sp1-estimator/Cargo.toml -- \
  --elf program.elf --input-bincode input.bin --program-manifest program.json \
  --output sample.json --resource-receipt resources.json
python3 bin/zkgas/bench/compare_sp1_sample.py --native reserves.json --sample sample.json \
  --program-manifest program.json --pins expected-hashes.json --output joined.json
```

The join needs SHA-256 pins for `guest_input_sha256`, `native_executable_sha256`,
the sampler's `executable_sha256`, `elf_sha256`, `program_manifest_sha256`,
`manifest_sha256`, `cargo_lock_sha256` and `executor_opts_sha256`. Sources must agree on
program, input, profile, SDK options and public output. The SDK 6.3 canonical
options digest is `1fabe34edc34ec2a536390c7afb7cd023c7fb9fd29867dc9b272f5c0539fbb8f`.
Whole-proposal actual PGU is
compared to the sum of committed block quotes. Sampling is independent of native replay.

For normalized population evidence run
`python3 bin/zkgas/bench/unzen_guard_corner_report.py --input normalized.json --output populations.json`.
The historical default binds ELF b76, SDK 6.3.0 and `evm-gas-only`. An explicit
`--expected-program expected.json` selects validated `elf_sha256`, `sdk_version` and
`execution_profile`. The report keeps controlled single-block capacity, whole-proposal
actuals and historical quote-only populations distinct.

See the [port results](../../docs/research/2026-12-01-standalone-unzen-guard-conformance.md)
and the [evaluation discussion draft](../../docs/zkgas-evaluation-standard.md).
