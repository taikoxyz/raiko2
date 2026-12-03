# Native Unzen guard replay

Replay an ordinary Shasta proposal locally from its canonical GuestInput bincode.
The host validates the proposal through the normal stateless reconstruction path.
Select the collector and admission profile explicitly and use a fresh output path.
The CLI checks the destination before reading the input or replaying the proposal;
publication still refuses to replace a file created while replay is running.

```sh
cargo run --locked -p zkgas --bin zkgas-unzen-guard-native -- \
  --input-bincode proposal.bin --collector reserves-only \
  --execution-profile legacy-unzen --output reserves.json
```

`legacy-unzen` uses the pinned dependency revision's authoritative Unzen admission.
The offline `evm-gas-only` profile
replaces the fresh Unzen meter's block limit with `u64::MAX` for explicitly
labelled experiments. Both profiles retain EVM gas limits and proposal validation.

`disabled` records the public output and ordered raw Unzen scores. `reserves-only`
also records committed and attempted reserves, and quotes the committed work under
`linear-key` and `pair-aware`. Each proposal total is the sum of per-block ceilings,
in declared PGU-equivalent estimate units, not actual PGU. Raw Unzen is a unitless
score. Failed observations or quotes have null values and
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

The production dependency upgrade is reviewed independently in [Raiko #317](https://github.com/taikoxyz/raiko2/pull/317),
which pins canonical Alethia main `516bcb98`. This diagnostic change stacks on that base;
its additional development pin and host-only collector remain subject to upstream review.

The dependency on Alethia Reth PR #280 is temporarily pinned to its reviewed
development commit `8f560065daded2350782dedd592bde0449a73135`. Landing requires
repinning to the reviewed canonical main revision. The workspace now uses OP Reth
2.7, Alloy 2.5 and Rust 1.99. These changes affect both guest dependency closures
and source fingerprints. Guest programs, verification keys and provenance have now been genuinely rebuilt
for this reviewed development pin. Both backend checks and one fixed proposal
execute successfully; see the [runtime control](../../docs/validation/2026-12-02-unzen-guard-runtime-control.md).
A future canonical-main repin still requires fresh checks at that exact revision.

This dependency alignment changes production guest build inputs and behavior.
The guest changes include:

- Alethia #269 restores wide-operand length accounting on 32-bit targets for
  KECCAK256, the COPY opcodes and LOG0–4. Once rebuilt, the RISC0 guest's
  32-bit reconstruction meter result changes for lengths above `u32::MAX`, aligning
  it with the 64-bit node/backends and their canonical header difficulty. This fix
  does not activate guard pricing or change 64-bit node admission.
- Alethia #273 adds Unzen header checks for zero parent beacon block root,
  `blob_gas_used` and `excess_blob_gas`, and an empty requests hash. Canonical guest
  reconstruction runs these checks for every block.
- The default-off `unzen-guard` Cargo feature excludes observer fields and opcode/frame
  hooks from ordinary guest and node builds. Only `raiko2-unzen-guard` opts in through
  its Alethia block dependency; the feature is not enabled in workspace dependency defaults
  or either standalone guest manifest. A host `cargo --workspace` build selects diagnostic
  crates and therefore unifies the feature in that host graph. It does not describe the
  separately built guest graph.
- The Rust 1.99 SGX toolchain and linked guest-common source changes require
  remeasuring the rebuilt SGX image.

A release therefore requires genuine RISC0 and SP1 proposal/aggregation rebuilds
and artifact provenance validation. Compare the resulting image IDs and verification
keys with the packaged values; a source fingerprint change does not by itself prove
that every binary identifier changes. Remeasure rebuilt SGX images. Update or register any changed IDs, verification keys
and SGX measurements under the release procedure, preserving the proof selector
and network-specific registrations. This draft includes refreshed development bundles. It performs no release,
registration or deployment.

The OP Reth tag `op-v2.7.0-1` currently resolves in all three lockfiles to
`ed91041f36b973eda3521ff90b3a25165087c133`. Migrating to an immutable `rev` requires
coordinating Alethia's and Raiko's manifests: mixing `tag` and `rev` gives distinct
Cargo source identities even at that same commit. The coordinated migration and
canonical Alethia main repin remain dependency-alignment follow-ups.

The committed quote excludes reserve work from discarded transaction attempts.
Attempted reserves are reported separately, not added to the committed price.
The final discarded attempt may still execute ECMUL, container or access-list
work; this is an explicit unpriced residual, not a production-capacity guarantee.

For Ethereum Mainnet payload capture, native quotes and independent SP1 CPU measurements, see the [Ethereum workload benchmark](ethereum/README.md).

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

The three frozen-binary compatibility tests are explicitly ignored by default. To run one,
set its named `FROZEN_NATIVE_FIXTURE_BIN`, `FROZEN_AUTHORIZATION_NATIVE_FIXTURE_BIN`, or
`FROZEN_ACCESS_LIST_NATIVE_FIXTURE_BIN` variable and select that test with `-- --ignored`.
An explicitly selected test fails when its required external binary is unavailable.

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
  --reference-sha256 "$REFERENCE_SHA256" --reference-manifest-sha256 "$REFERENCE_MANIFEST_SHA256" \
  --execution-profile evm-gas-only --output attempt-1
python3 bin/zkgas/bench/unzen_guard_collector_parity.py \
  --manifest attempt-1/manifest.json --output comparison.json
```

The candidate runs both collectors on the same verified canonical bytes. A reference
Full Shadow receipt comes from the supplied reference manifest. Candidate and reference
executable SHA-256 pins must differ. Comparison manifests require an explicit
`reference_executable_sha256` for Full Shadow. The candidate must identify its implementation
as `standalone-unzen-guard`; the frozen historical reference predates that label and must
retain its unlabeled Full Shadow role and full-model node observations. Historical
reference-only manifests may retain their original single reference hash when supplied
to the corpus driver. The maintained parity command requires the two executable
fields in the resulting comparison manifest. For Atlas's historical Full Shadow
inputs, set `REFERENCE_MANIFEST_SHA256` from the independently obtained
`files["manifest.json"].sha256` entry in the collector-conformance source metadata.
The optional flag checks the exact manifest bytes before the driver creates an output
directory. Every run records the observed digest in `attempt.json`.
[Atlas collector-conformance source identities](https://github.com/taikoxyz/raiko2-atlas/blob/db8765ca996dddbde88404b2a68db20a20f58479/fixtures/benchmarks/unzen-guard-collector-conformance-v1/source-identities.json)

The driver retains commands, outcomes and compressed reports per
input. Driver JSON and compressed reports are published with owner-only read/write
permissions. Inspect `parity.json` for receipt and public-output differences and `formula.json`
for independent per-block and proposal arithmetic. The file-only parity command itself
recomputes both guard profiles for both Full Shadow and Reserves Only; matching stale
quotes cannot pass by agreeing with each other. Attempted transaction counts are compared
when present in the reference; historical references omitted them, so those rows explicitly
report `attempted_transaction_count_comparison: unavailable` rather than claim count parity.
The top-level `attempted_transaction_count_coverage` summarizes this optional coverage
separately from mandatory reserve and quote parity. Exit code 2 indicates an incomplete
comparison or a CLI/input/IO error; inspect the diagnostic and published report.
Retry under a fresh output directory. Each invocation starts a private Linux subreaper and bounds wall time, process-tree
memory, disk and output. It requires readable procfs PSS data, pidfds and permission
to signal through them (Linux 5.3+). Run disjoint shards with fresh output directories.

### Independently sample one SP1 program

The separate sampler workspace pins SDK 6.3.0. It accepts one opaque input buffer and
an explicit ELF. A program manifest binds `schema_version: 1`, `execution_profile`,
`elf_sha256` and `sp1_sdk_version`. The report records the program manifest, Cargo manifest,
lockfile, executable, options and input hashes, public values, exit code and normalized
proposal PGU. Its manifest is an operator declaration, not evidence of how an ELF was
built. Use an ELF whose retained build provenance identifies the matching SDK 6.3.0 guest
producer. Neither an ELF hash nor successful execution proves that producer identity. This
sampler does not validate compatibility with the current production SDK 6.8.1 or transfer a
historical program's result to current production.

The resource receipt identifies the runner's four Linux shared-memory objects for
receipt-based cleanup by the process supervisor. The supervised command below consumes
that receipt even after sampler failure. The supervisor enforces sampled resource bounds;
it cannot clean up a stage if its own worker is killed with SIGKILL. Use an external
job/cgroup boundary for that stronger lifetime guarantee. Reports and resource receipts are
published atomically without replacing existing files; an unsuccessful sample publishes no
partial sample report.

```sh
cargo +1.95.0 build --release --locked --manifest-path bin/zkgas/sp1-estimator/Cargo.toml
PYTHONPATH=bin/zkgas/bench python3 - <<'PY'
from pathlib import Path
import process_guard

attempt = Path('sample-attempt-1')
attempt.mkdir()
output = attempt / 'sample.json'
receipt = attempt / 'resources.json'
process_guard.run([
    'bin/zkgas/sp1-estimator/target/release/zkgas-sp1-estimator',
    '--elf', 'program.elf', '--input-bincode', 'input.bin',
    '--program-manifest', 'program.json', '--output', str(output),
    '--resource-receipt', str(receipt),
], attempt, 'sp1', process_guard.DEFAULT_LIMITS, growing=[output], resource_receipt=receipt)
PY
python3 bin/zkgas/bench/compare_sp1_sample.py --native reserves.json --sample sample-attempt-1/sample.json \
  --program-manifest program.json --pins expected-hashes.json --output joined.json
```

The join needs SHA-256 pins for `guest_input_sha256`, `native_executable_sha256`,
the sampler's `executable_sha256`, `elf_sha256`, `program_manifest_sha256`,
`manifest_sha256`, `cargo_lock_sha256` and `executor_opts_sha256`. Sources must agree on
program, input, profile, SDK options and public output. The SDK 6.3 canonical
options digest is `1fabe34edc34ec2a536390c7afb7cd023c7fb9fd29867dc9b272f5c0539fbb8f`.
The sampler computes actual PGU as `floor(sum(chunk_raw_gas) * 10 / 191)`, once per
proposal. Sampler JSON is published with owner-only read/write permissions.
Guard estimates round the raw-Unzen conversion up per block before summing;
these policies differ. Whole-proposal actual PGU is compared to the sum of committed block
quotes. Sampling is independent of native replay.

For normalized population evidence run
`python3 bin/zkgas/bench/unzen_guard_corner_report.py --input normalized.json
--collector-manifest attempt-1/manifest.json --output populations.json`.
The receipt manifest binds canonical inputs and supplies committed reserves to recompute
and validate every supplied guard quote. Without it, legacy normalized evidence remains
readable but `formula_verification.status` is `unavailable`: its guard quotes are unverified.
The historical default binds ELF b76, SDK 6.3.0 and `evm-gas-only`. An explicit
`--expected-program expected.json` selects validated `elf_sha256`, `sdk_version` and
`execution_profile`. The report keeps controlled single-block capacity, whole-proposal
actuals and historical quote-only populations distinct.

See the [port results](../../docs/research/2026-12-01-standalone-unzen-guard-conformance.md)
and the [evaluation discussion draft](../../docs/zkgas-evaluation-standard.md).
