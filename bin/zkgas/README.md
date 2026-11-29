# zkGas evaluation tools

`zkgas-quote`, `zkgas-compare`, and `zkgas-report` are local developer tools for evaluating
proposal workload pricing. They exchange files and may be used independently. Pricing stays in
`raiko2-zkgas-trace::quote_shasta_proposal`; quote performs native proposal replay, while compare
and report consume saved results.

For offline workload construction and local SP1 measurement, see the
[reproducible workload toolkit](bench/README.md): optional `zkgas-fixture`, an independent
explicit-input SP1 sampler, finite case generators, and guarded screening/measurement/report
commands. These are separate developer tools; the quote/compare/report contracts below remain
usable with inputs and observations from any producer.

The alethia-reth shadow-pricing APIs come from the maintained internal branch tracked by
[alethia-reth PR #260](https://github.com/taikoxyz/alethia-reth/pull/260). Cargo manifests pin a
reviewed commit from that branch; updating the branch does not automatically update raiko2.
Keep this companion branch synchronized with raiko2 `main` and advance the reviewed upstream pin
when #260 changes. Once the APIs land upstream, switch the pin back to a reviewed `main` commit
before merging this companion into raiko2 `main`.

Input acquisition and workload measurement belong to external producers. Supply a valid current
Unzen-or-later `GuestInput` from a retained fixture, local execution, public task, or another source, and
separately supply observations. These tools never fetch RPC, explorer, Succinct, RISC0, or cluster
data, reconstruct historical inputs, translate old input schemas, run guests, or build ELF assets.
They add no server configuration or deployment behavior. Comparison checks the asserted join and
compatibility, **not the truth of a producer's measurement**. Reports make no capacity, admission,
or model promotion claim.

Offline `zkgas-fixture` and `zkgas-quote` accept `--execution-profile legacy-unzen`
(the default) or `--execution-profile evm-gas-only`. The latter preserves the EVM fork,
gas limits, transaction rules and full proposal validation while relaxing only the old
Unzen admission cap. It is an explicitly labelled workload experiment, not a change to
node or production-guest policy. The guarded workload harness freezes one profile and
rejects mismatched stage reports. SP1 measurement needs the matching
[dedicated workload program](../../guests/workload-sp1/README.md), a manifest bound to
its ELF, and a fresh campaign with controls measured against that same program.

## Explicit offline transaction envelopes

The optional `program.transactions` descriptor extends ProgramRequest with repeated calls or
ordinary top-level creations. For example:

```json
{"kind":"create","count_per_block":2,"gas_limit":100000,"expected_runtime_hex":"0x"}
```

For `create`, `code_hex` is initcode (0..49152 bytes), `input_hex` must be empty, and no
future account or runtime is inserted into the initial witness. `expected_runtime_hex` requires
a block-final created account with nonce 1 and that code hash; `"0x"` explicitly expects a
present account with empty runtime. Omitting the expectation requires the created address to be
absent, including after failed creation or SELFDESTRUCT in the same transaction. Calls require
1..24576 runtime bytes and cannot specify a runtime expectation. This descriptor cannot yet be
combined with storage-state, authorization or access-list descriptors.

`count_per_block` is 1..2048 and `gas_limit` is 21000..15000000. All users share a signer with
contiguous nonces across blocks. Explicit envelopes use the protocol maximum base fee as their
fee cap and a fee-neutral 10^18 wei sender balance. Omission retains the original one-call/15M
transaction, fee cap, balance, canonical bytes and report shape. The 31M block and 30M manifest
gas budgets remain enforced. Every signed candidate must be included in order; filtering,
receipt/status mismatches and a compressed manifest exceeding one Kona blob fail before output
publication. These are tool envelope/transport bounds, not measured proving-capacity limits.

The optional `transactions` report records each actual included transaction's hash, nonce, gas
limit, destination/create address and **block-final** account state. Each block and proposal gas
total sums every user receipt, excluding Anchor. Opcode observations include every user and
exclude Anchor, including exceptional/reverted execution and implicit STOP when REVM executes
one. Actual committed generated code is carried into subsequent explicit-envelope witnesses.

## Build and command workflows

From the repository root:

```sh
cargo build -p zkgas --bins
target/debug/zkgas-quote --help
target/debug/zkgas-compare --help
target/debug/zkgas-report --help
```

1. Quote one input or an ordered input manifest into quote JSONL.
2. Compare one or more quote JSONL files against one or more observation JSON manifests, producing
   an immutable comparison run. Acquisition and measurement happen before this step.
3. Report a verified comparison run using a strict JSON or TOML config. Regenerate reports without
   replaying inputs or changing row-level compatibility decisions.

### Quote: JSON, canonical bincode, or batch

Single-input mode requires `--corpus-id` and `--sample-id`. Exactly one input mode is allowed:

```sh
target/debug/zkgas-quote \
  --input-json tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json \
  --corpus-id example-corpus --sample-id proposal-41455 --output quote-json.jsonl

target/debug/zkgas-quote --input-bincode corpus/input.bin \
  --corpus-id example-corpus --sample-id proposal-41455 --output quote.jsonl

target/debug/zkgas-quote --manifest corpus/manifest.json --output quotes.jsonl
```

The JSON convenience mode deserializes exactly the supplied current-format input, without hidden
proof-carry backfill, and serializes canonical bincode for identity. The bincode mode requires a
byte-identical canonical round trip. Both quote keys use canonical bincode SHA-256 and length,
even if the original input was JSON. A JSON file's raw SHA-256 is not its quote-key hash.

For batch mode, save an input manifest like this as `corpus/manifest.json`, replacing the digest
and length with those of the canonical bincode file (`sha256sum corpus/input.bin` and
`wc -c < corpus/input.bin`):

```json
{
  "schema_version": 1,
  "corpus_id": "example-corpus",
  "samples": [{
    "sample_id": "proposal-41455",
    "guest_input": {
      "path": "input.bin",
      "sha256": "REPLACE_WITH_CANONICAL_BINCODE_SHA256",
      "byte_length": 123
    },
    "metadata": {"kind": "retained input fixture"}
  }]
}
```

Manifest paths must be relative and confined beneath the manifest directory. Absolute paths,
parent traversal, symlinks in any component, and non-regular files are rejected using a confined
Linux `openat2` open. Declared lengths/counts are preflighted before corpus replay. Samples execute
sequentially in manifest order, dropping each input before decoding the next. Each semantically
bad sample becomes a typed `failed` quote row; structural manifest failures produce no output.
Every complete row includes the full quote, executable identity, canonical input identity,
proposal/public-output identity, chain-spec hashes, and ordered active-fork segments. A failed
row records verified identity only when available, separately from any observed raw-file hash.

`zkgas-quote` installs a stderr tracing subscriber with `warn` as its default filter. If replay
executes a candidate that is later discarded, it emits one structured block-level warning with
the input, consumed, attempted, committed, and discarded transaction counts. Set `RUST_LOG` to
override the filter; quote JSON and pricing are unchanged by this observation.

### Reprice retained Unzen quotes

Run the experimental guard evaluator on completed `QuoteRowV1` records produced by the
frozen full Shadow model. Select one of the two tariff profiles explicitly.

```sh
cargo run -p zkgas --bin zkgas-unzen-guard -- \
  --quotes quotes.jsonl --profile linear-key --output unzen-linear-key.jsonl
cargo run -p zkgas --bin zkgas-unzen-guard -- \
  --quotes quotes.jsonl --profile pair-aware --output unzen-pair-aware.jsonl
```

Each output row retains the quote key, proposal ID, public output, and source model and execution
profiles. `source_quote_sha256` covers the input record bytes before the LF or CRLF delimiter.
`canonical_quote_sha256` covers the compact, recursively key-sorted input object for corpus parity.
Rows identify the selectors as `node_committed` and the collection mode as `reused_full_shadow`.
The reader requires complete Unzen block coverage, a matching source model and consistent
committed ECMUL and access-list observations.

Each block records original Unzen zkGas, the full-model node PGU estimate, the experimental
component breakdown, and cumulative stages in `sp1_pgu_equivalent`. The proposal totals sum
the individually ceiled block stages and use exact decimal strings. Original full-model node
totals retain their PGU unit, including the sum of block ceilings and the aggregate ceiling.
The conversion is based on a frozen training-shape ratio. This command consumes quote files
only and does not measure SP1 PGU or evaluate admission.

The command reads one regular JSONL file in order with limits of 256 MiB per file, 4 MiB per
record, 10,000 records and 100,000 blocks. A failed record, duplicate key, missing observation,
or invalid numeric input aborts the run. Output is published atomically on success, with
byte-identical reruns reusing the existing destination.

### Compare: current research profile

`--quotes` and `--observations` are repeatable. `--profiles` replaces the embedded profiles; it
does not add to them. The default is
[`profiles/sp1-research-current.toml`](profiles/sp1-research-current.toml): numerical model
`80160649…`, research ELF `b76baf2e…`, SP1 SDK version `6.3.0`, execute stage and SP1 PGU.
Every named identity must match, including the SDK version. This profile has no historical
Unzen normalization and does not certify another production program or SDK.

```sh
target/debug/zkgas-compare --quotes quote.jsonl --observations observations.json \
  --output comparison-store
```

The observation manifest must record a genuine matching measurement. To select the same
current profile explicitly, pass `--profiles bin/zkgas/profiles/sp1-research-current.toml`.
The original `93d04edd…` / `ba5ab702…` profile and its normalization remain available only
through explicit `--profiles bin/zkgas/profiles/sp1-pricing-calibration-v1.toml`.

### Historical synthetic schema example

The following is a preserved **synthetic schema example**, not measured SP1 truth. It requires
`jq` and a complete single-row archived `93d04edd…` quote. Its explicit example profile does
not match the current model/default; use the current workflow above for current measurements.
It deliberately asserts the historical calibration identity and invents workload `100`;
never pass this off as execution evidence:

```sh
jq -s '.[0] as $q | {
  schema_version: 1,
  observation_set_id: "synthetic-examples",
  observations: [{
    status: "complete",
    observation_id: "synthetic-sp1",
    attempt_id: "example-1",
    quote_key: $q.key,
    backend: "sp1",
    workload: {value: "100", unit: "sp1_pgu"},
    measurement_stage: "execute",
    program: {
      elf_sha256: "ba5ab7026643730c4416550a069fd0776f0e11ae09155ec5fce413acbe5e59c7",
      serialized_vk_sha256: "bd71c1f1cbd72387aa057ae6e936afd6dcb0bc170c6a91193c6d1a0b47507102"
    },
    source: {kind: "synthetic example; no guest execution or measurement"}
  }]
}' quote.jsonl > synthetic-sp1.json
```

Save this as `example-profiles.toml`. It contains exactly one matching profile and omits optional
normalization, so no external normalization artifact is needed. For a different quote model,
review the intended compatibility and explicitly bind `model_id` and `runtime_spec_sha256` to
that quote; changing a model or program label alone does not establish empirical calibration.

```toml
schema_version = 1

[[profiles]]
profile_id = "synthetic-calibration-example"
model_id = "93d04eddda3779393807808859eb36561d35aad0cdd8a8a3960ec3e279a93046"
runtime_spec_sha256 = "93d04eddda3779393807808859eb36561d35aad0cdd8a8a3960ec3e279a93046"
backend = "sp1"
prediction_unit = "sp1_pgu"
observation_unit = "sp1_pgu"
measurement_stage = "execute"

[profiles.program]
elf_sha256 = "ba5ab7026643730c4416550a069fd0776f0e11ae09155ec5fce413acbe5e59c7"
serialized_vk_sha256 = "bd71c1f1cbd72387aa057ae6e936afd6dcb0bc170c6a91193c6d1a0b47507102"
```

```sh
target/debug/zkgas-compare --quotes quote.jsonl --observations synthetic-sp1.json \
  --profiles example-profiles.toml --output comparison-store
```

Compare prints the run ID and writes
`comparison-store/runs/<run-id>/{manifest.json,rows/<comparison-row-id>.json}`.
Quote keys are `(corpus_id, sample_id, guest_input_sha256)`; observation keys are
`(observation_set_id, observation_id, attempt_id)`. Many unique observations may reference one
quote, including repeated attempts. Any repeated primary key, even byte-identical across files,
is a structural error. Unmatched rows remain visible rather than being silently dropped.

Before any join or metric, compare revalidates every duplicated complete-quote invariant: canonical
input hash/length, proof-carry and proposal identities, contiguous block and fork envelopes, public
output, pricing unit/surface/model, and the embedded node/prove sums and fixed-point totals. An
inconsistent complete row, or an empty quote or observation population, is a structural failure and
publishes no run.
Block validation also requires prove-side attempted fixed/operation/feature values to cover the
committed node surface component by component. They are equal when every attempted transaction is
committed and may be strictly greater when execution begins for a candidate that is later discarded.
Exact committed resources must cover EVM-local committed resources, and sealed resource/MPT prices
must match their selectors. Proposal-once pricing is recomputed from its selectors with the sealed
model; block-only and proposal-only component domains cannot be exchanged while keeping a forged
total closed.
Tariff recomputation applies when the quote model matches the compare binary's sealed runtime model.
Schema-v1 quotes from another explicitly profiled model retain the model-independent structural,
selector-domain, duplicated-identity, and arithmetic checks without being repriced by the wrong model.

New native quotes also export optional `blocks[].node.semantic_counters` for independently
specified baseline experiments. ECMUL counters require a real precompile dispatch and distinguish
successful reduced-scalar work from failed calls and their native gas. The access-list count is
raw signed storage-key occurrences, including duplicates, in committed candidates. Included
transactions retain work even when their execution reverts; discarded candidates contribute no
node counters. Missing fields in older reports mean unobserved work, not zero. An incomplete
observation carries a typed diagnostic and cannot be repaired by substituting a guessed count.
These counters come from this host replay; they do not add live miner admission or change prices.
The [patched-Unzen comparison](bench/README.md#patched-unzen-counterfactual) consumes them without
replaying or measuring the input itself.

### Compare: cross-program SP1 and incompatible-unit RISC0

For real observations, record the actual ELF SHA-256, backend-native identifier, stage, unit,
versions when known, and truthful source provenance. The current packaged SP1 ELF may differ
from the calibration ELF above. Such a run is diagnostic-only until the identities match; an
`execute` result does not become compatible merely because both programs use SP1.

These additional synthetic examples preserve the verified quote key while changing the asserted
program or unit. They do not execute either backend:

```sh
jq '.observations[0].program.elf_sha256 =
  "0000000000000000000000000000000000000000000000000000000000000000" |
  .observations[0].observation_id = "synthetic-cross-program-sp1"' \
  synthetic-sp1.json > synthetic-cross-program-sp1.json

target/debug/zkgas-compare --quotes quote.jsonl \
  --observations synthetic-cross-program-sp1.json \
  --profiles example-profiles.toml --output comparison-store

jq '.observations[0] |= (.backend = "risc0" |
  .observation_id = "synthetic-risc0" |
  .workload = {value: "100", unit: "risc0_cycles"} |
  .program = {
    elf_sha256: "1111111111111111111111111111111111111111111111111111111111111111",
    risc0_image_id: "synthetic-image-id"
  })' synthetic-sp1.json > synthetic-risc0.json

target/debug/zkgas-compare --quotes quote.jsonl --observations synthetic-risc0.json \
  --profiles example-profiles.toml --output comparison-store
```

Both runs are complete with one `incompatible_profile` row. Cross-program SP1 has only a
`cross_program_ratio` diagnostic. The RISC0 row has no raw ratio because `risc0_cycles` and
`sp1_pgu` are different units. Neither row is eligible for direct underquote classification.

### Report and regenerate without replay

Save this as `report-config.json`:

```json
{
  "schema_version": 1,
  "filters": {},
  "quantiles": ["0.5", "0.95", "1"],
  "buckets": [{"name": "example-range", "minimum": "0", "maximum_exclusive": "1000000"}]
}
```

```sh
target/debug/zkgas-report --comparisons comparison-store/runs/<run-id> \
  --config report-config.json --output report.json
```

Replace `<run-id>` with the ID printed by compare. For regeneration, rerun this command with a
changed config and a new output path. Supported optional filter arrays are `chain_ids`,
`backends`, `program_elf_sha256`, `model_ids`, and `profile_ids`. Missing filter dimensions do not
match constrained filters. The entire store is integrity-checked before filtering; an excluded
row cannot hide a corrupt file or an upstream partial run.

Reports retain whole-run counts, selected counts, and exclusions with reasons. They always group
by chain ID, ordered fork topology with transition offsets relative to the proposal's first block,
backend, workload unit, stage,
full program identity, backend version, model, resolved profile, compatibility, and normalization
identity. Absolute block numbers therefore do not split ordinary same-fork proposals, while a
proposal that crosses a fork (and the relative position of that transition) remains an explicit
stratum distinction. Omitting filters never combines heterogeneous strata. Compatible positive-actual rows
are eligible for count-weighted ratios, nearest-rank quantiles, and underquote rate. Zero-actual
rows are accounted separately; workload-weighted ratios use full compatible stratum sums when
the total actual is positive. Zero prediction with positive actual is infinite underpricing.
Incompatible strata expose series-shape diagnostics only: Pearson, average-tie Spearman,
Kendall tau-b, and predeclared prediction-bucket actual-workload amplification. Insufficient or
constant series carry explicit unavailability reasons. No cross-unit direct ratio is created.

The reviewed Alethia authorization-validation tariff is part of both quote surfaces. Node block
pricing records `authorization_validations` from the committed Shadow snapshot and the normalized
`authorization_scaled` contribution. Each prove block separately records the attempted authorization
count and prices that count once, alongside the existing attempted execution and committed-resource
terms. Duplicate authorities, stale authorizations, failed signature recovery and included user
REVERTs retain their raw entry counts. Proposal-once pricing adds no authorization term.

The raw access-list address-item tariff follows the same ownership split. Node block pricing records
`access_list_items` from the committed sealed snapshot and `access_list_scaled`. The prove block uses
the attempted raw count and its contribution once. Every raw address item counts, including duplicates;
key multiplicity, ignored authorizations and receipt success do not reduce that count. Non-legacy
Anchor items count when carried. Proposal-once pricing adds zero access-list contribution. The
current-model comparator checks each count against the shared tariff, attempted counts/prices covering
committed ones, and all total boundaries.

Successful nonempty code preparation is counted per occurrence, including CREATE/CREATE2 results
whose work is later reverted by an ancestor. Node pricing records committed outer-scope selectors
`code_preparation.{nonempty_events,total_bytes}` and `code_preparation_scaled`; the prove block uses
the attempted prefix, retaining preparations in discarded outer candidates. The shared model prices
that term once per block as `8192 × nonempty_events + 32 × total_bytes` PGU. It separately prices
unique code bytes at 64 PGU/byte; unique code resources do not replace the per-occurrence term.
Proposal-once preparation is zero. The comparator checks both selector domains, attempted coverage,
the shared tariff and every subtotal. Missing selectors or contributions are rejected.

These fields are required by the initial schema; missing counts or contributions are rejected rather
than inferred as zero. The current-model comparator validates each count against the shared model and
checks all block/proposal sum boundaries. Authorization recovery for outer input transactions filtered
before an EVM scope begins remains outside these committed/attempted prefixes. Updating the reviewed
source pin changes declared guest source fingerprints; host quote validation does not rebuild or
establish alignment of existing production guest binaries. Frozen experiment ELF identities retain
their original source manifests and must be verified against the corresponding frozen source tree.

## Contracts, units, and compatibility

The authoritative types are in [`src/contracts.rs`](src/contracts.rs). All eight contracts have
independent `schema_version = 1`, reject other versions and unknown fields, and require their
documented fields. Arbitrary producer fields belong only in bounded `metadata` or `source`
objects. JSON workloads and quote `u128` quantities are unsigned decimal strings to preserve
integer precision; input byte lengths, chain IDs, and row counts are JSON numbers.

| Contract | Producer → consumer | Version | Units/surface | Compatibility rule |
| --- | --- | --- | --- | --- |
| Input manifest (JSON) | Input producer → quote | 1 | Canonical bincode bytes | Unique sample IDs; confined regular files; exact SHA-256/length |
| Observation manifest (JSON) | External workload producer → compare | 1 | Declared `workload.unit` and `measurement_stage` | Unique observation keys; explicit quote foreign key and algorithm-named program identity; tagged complete/failed rows |
| Quote row (JSONL) | Quote → compare | 1 per row | `sp1_pgu`, `prove` prediction | Canonical bincode key, validated proposal envelope, model identity; tagged complete/failed rows |
| Compatibility profiles (TOML) | Calibration owner → compare | 1 | Explicit prediction/observation units and stage | Exactly one matching model/backend/unit/stage/program profile; optional version/runtime-spec constraints |
| Comparison manifest (JSON) | Compare → report | 1 | No implicit conversion | Immutable run ID binds ordered input/config/executable identities, arithmetic policy, row IDs/hashes and sequence |
| Comparison row (JSON) | Compare → report | 1 | Compatible direct metrics or labeled diagnostics | Tagged result, embedded quote/observation, profile decision, domain-separated row ID |
| Report config (JSON/TOML) | Analyst → report | 1 | Explicit filters, decimal quantiles, prediction-unit buckets | Strict bounded config; sorted non-overlapping buckets; no heterogeneous merge option |
| Report output (JSON) | Report → analyst | 1 | Metrics within homogeneous strata | Verified complete store, config/executable identity, whole-run/selected accounting, immutable report ID |

Only `quote.prove.total_pgu` is the complete new-model SP1 PGU prediction. `node` is informational;
its raw Unzen `unzen_zkgas_sum` is not SP1 PGU. Direct compatibility currently requires `prove`
prediction in `sp1_pgu`, an SP1 observation in `sp1_pgu`, the matching quote model/calibration
identity, and a single profile matching the observation's stage and every program algorithm
named by that profile. `elf_sha256`, `serialized_vk_sha256`, `sp1_vkey`, and `risc0_image_id` are
separate algorithms; one cannot substitute for another. Additional observed algorithms are
retained as provenance. Optional backend-version/runtime-spec constraints must also match.
Zero matches yield one `incompatible_profile` row; multiple matches yield one `ambiguous_profile`
row, not one row per candidate.

Optional Unzen normalization remains diagnostic-only. A supplied profile referencing it must
also supply the artifact at its confined config-relative `artifact_path`; raw artifact SHA-256
and its separate internal artifact identity are both verified. All named source/target program
and unit constraints must match. Conversion is exactly
`ceil(proposal_unzen_sum * numerator / denominator)`, once per proposal, using arbitrary-precision
integers. It is not the sum of block-wise rounded conversions. Classification uses exact
integers/rationals before display rounding; displayed ratios use six-place round-half-to-even.

## Resource bounds and exit codes

Limits are hard ceilings. Quote's CLI options may tighten their defaults, never raise them.

| Command/contract | Current bounds |
| --- | --- |
| Quote | `--max-manifest-bytes` 16 MiB; `--max-input-bytes` 512 MiB; `--max-total-bytes` 8 GiB; `--max-rows` 10,000; `--max-elapsed-seconds` 3,600; `--max-output-bytes` 64 MiB; `--concurrency` exactly 1 |
| Compare | 128 input/config/artifact files; 64 MiB per quote/observation file; 256 MiB aggregate input; 10,000 total quote plus observation rows; 1 MiB per profile config/artifact; 128 profiles; 256 MiB serialized output |
| Report | 10,000 rows; 4 MiB manifest; 8 MiB per row; 256 MiB manifest plus rows; 64 KiB config; 128 entries per config collection; 32 MiB output |
| Opaque `metadata`/`source` | 65,536 serialized JSON bytes, depth 16, 1,024 total object/array entries per object |

Quote checks the elapsed budget before and after each native replay; it does not interrupt an
in-progress replay. Batch quote rows stream into a sibling staging file under the 64 MiB compare
input ceiling, retaining only the current serialized row; a limit failure removes staging and
publishes nothing. Report config additionally bounds semantic depth to 16, nodes to 4,096, and
keys/strings to 1,024 bytes. Quantiles are unique numeric decimals in `[0,1]` with at most 18
fractional digits and 32 bytes total; bucket boundaries are `u128` decimal strings of at most
39 digits, names are at most 128 bytes. Normalization numerator/denominator strings are bounded
to 1,024 digits and the denominator must be positive.
Report JSON receives a lexical allocation gate before typed parsing (also used for store JSON,
with 64 nesting levels, 250,000 tokens, 128-byte primitive tokens, and 10,000 elements per array
for store documents or 128 for config). Raw JSON string contents are bounded to 65,536 bytes in
store documents or 1,024 in config, before escape decoding. TOML's authoritative parser first parses the
whole document under the raw byte ceiling; semantic limits apply afterward. This distinction
also applies to profile TOML's raw 1 MiB bound and post-parse 128-profile check: do not assume an
early row-limit error takes precedence over a malformed TOML tail.

Report's per-row/output ceilings are intentionally smaller than compare's aggregate ceiling;
a comparison containing an exceptionally large quote envelope may therefore be rejected by
report. Kendall diagnostics use bounded quadratic pair counting, so large strata can be costly.

| Exit | Meaning |
| --- | --- |
| `0` | Complete committed output or identical reuse; help also exits 0. Incompatible-only comparison/report runs are complete. |
| `1` | CLI, structural input/resource, integrity, or output-conflict error; no new valid result is committed. Existing outputs remain. |
| `2` | Valid partial output was committed (or reused). Quote has typed failed rows; compare has unmatched, invalid/upstream-failed, or ambiguous rows; report preserves the comparison run's partial status even after filtering. |

## Immutable identities and reuse

Single quotes bind a canonical invocation descriptor without a filesystem path. Batch quotes bind
the exact raw manifest hash and row ordinal. Every executable is identified by SHA-256 of its
actual running image bytes (a pinned `/proc/self/exe` file on Linux), plus readable
package/revision/dirty provenance when available. Rebuilding a binary
can therefore change identities even if its behavior is unchanged.

Comparison IDs bind ordered raw quote/observation hashes, raw profile config hash, executable,
models/profiles, arithmetic policy, and all ordered row IDs and row-byte hashes. Report IDs bind
the comparison manifest/sequence, raw report config, report executable, filters, and metric/grouping
policy. Whitespace-only raw config/manifest edits can change identity without changing math.
Generated descriptors use canonical JSON with sorted object keys and preserved array order;
identity domains distinguish joined, incompatible, unmatched, and other row categories.

Outputs are published atomically. An existing quote/report file or comparison run is reusable
only if all expected bytes match; a conflicting, tampered, extra-file, or partial existing output
is rejected, never overwritten or repaired automatically. Report verification checks the exact
manifest/row filename set, row hashes/IDs, run ID, sequence hash, status, and accounting before
building aggregates. Preserve source inputs and observations externally if future reproduction
is required: the tools do not copy or retain a corpus.

## Deterministic regression

```sh
cargo test -p zkgas --test end_to_end
cargo test -p zkgas
cargo clippy -p zkgas --all-targets -- -D warnings
```

The end-to-end test canonicalizes the checked-in proposal fixture in a temporary directory and
invokes the actual three binaries. Its SP1/RISC0 observations are explicitly synthetic fixtures.
It checks public-output parity, immutable hashes, compatibility/metric eligibility, homogeneous
strata, complete/partial exits, filtered accounting, and deterministic reuse. It performs no guest
execution; a real packaged-SP1 measurement is a separate external-producer validation step.

## Observed operation pricing components

The quote consumer follows the reviewed maintained Alethia shadow-pricing branch.
The exact dependency revisions are recorded in the
[workspace manifest](../../Cargo.toml); each quote records its actual embedded
model in `calibration_profile` and `quote.model_id`, along with executable
identity. The authoritative formulas, coefficients and empirical limits remain
with [Alethia's maintained pricing implementation and documentation](https://github.com/taikoxyz/alethia-reth/pull/260).
This source synchronization does not activate the model for consensus admission
or replace Unzen difficulty.

Both quote surfaces preserve these selectors and contributions:

- `storage_journal_work_units` and `storage_journal_scaled`: conservative per-transaction,
  per-owner raw-slot comparison work and its independent normalized PGU price. The
  node report keeps committed scopes; prove keeps all attempted scopes. This is
  added once outside `operations_scaled`, with zero contribution in proposal-once
  pricing. See [the calibration record](../../docs/research/2026-11-05-storage-journal-prefix.md)
  for the guest layout evidence, simple formula, negative control and limits.
- `account_journal_work_units` and `account_journal_scaled`: the independent
  transaction-local Account-journal reserve. These keep their original meaning
  when the block-cache component is present.
- `account_cache_work_units` and `account_cache_scaled`: progressive block-level
  work derived from finalized physical Journal account keys and persistent
  storage materializations. Each committed/attempted prefix owns its own observed
  account union; revisiting an account in another transaction adds query budget
  again. This is a conservative observed-population proxy, rather than exact DB
  cache telemetry. Its price is added once outside `operations_scaled`, with
  zero proposal-once contribution. The
  [warm-first observations](../../docs/research/2026-11-07-cache-state-warm-accounts.md)
  retain the original model's deficit; a candidate quote is not a new SP1 sample.
- `storage_transition_work_units` and `storage_transition_scaled`: an independent
  block-local reserve for persistent storage queries and transitions. For each actual state
  owner, cumulative finalized physical journal keys determine population and raw
  low32 concentration. Each transaction adds query budget `J + 2X`, with J its
  finalized physical key count and X its transaction-relative changed count.
  This includes successful read-through query scope and two changed-slot passes.
  Committed/attempted prefixes own separate populations. The normalized term is
  added once outside `operations_scaled`, with zero proposal-once contribution.
  This empirical query/transition reserve preserves the transaction-local
  journal price; it is not an exact census of all DB/cache work. See the
  [genuine-prefix observations and correction](../../docs/research/2026-11-07-prefixed-storage-transitions.md).
  The separate [read-only cache panel](../../docs/research/2026-11-07-prefixed-storage-read-cache.md)
  explains the added J term and the validation boundary.
  Both fields are required in current quote files. Preserve archived older quotes
  unchanged; replay their retained GuestInput to obtain a current quote rather
  than inventing zero values for the new component.
- `authorization_validations` and `authorization_scaled`: raw authorization-list
  entries, including duplicates, stale entries and unsuccessful recovery. The
  prove block counts attempted entries; the node block counts committed entries.
- `access_list_items` and `access_list_scaled`: raw address items, preserving
  grouping and duplicates instead of counting only unique accounts or keys.
- `code_preparation.{nonempty_events,total_bytes}` and
  `code_preparation_scaled`: actual accepted nonempty create-frame outputs,
  counted per occurrence even when the same code repeats or an ancestor reverts.
- `normal_dispatch_count` and `normal_dispatch_scaled`: normally priced opcode
  and confirmed-spawn events, including Anchor and child execution. Precompile
  bodies, feature-error pricing and selected-but-undispatched wrappers do not
  add this reserve. Its contribution is already included in `operations_scaled`
  and must never be added a second time.

The node report contains the committed prefix. Prove blocks retain attempted
execution but use authoritative committed exact resources and MPT work.
Comparison validates attempted coverage of committed selectors and contributions,
nonnegative attribution, checked totals, and current-model tariff consistency.
Proposal-once pricing contains none of these block-execution terms. New report
fields are mandatory; missing observations are not silently replaced with zero.
Keep older immutable reports with their original tool/model identities.

The existing `quote_shasta_proposal` entrypoint and CLI retain the normal Unzen
execution policy. Experimental execution profiles and workload constructors are
maintained separately; they are not introduced by this consumer synchronization.

## Source and guest-artifact boundary

The exact Reth revision is synchronized across workspace, guest-common, host
utilities and both production guest lockfiles. This changes declared guest build
inputs even though these adapter changes are host-only and GuestInput encoding
is unchanged. Existing ELF/VK files and provenance are intentionally retained;
this is not a newly built guest release or proof of production-program parity.
The normal guest-artifact refresh and
`cargo run -p xtask-build-guest --bin xtask-build-guest -- all --check` gate must
complete before treating source and production artifacts as aligned. Do not
rewrite provenance fingerprints to label retained binaries as rebuilt.

### Native comparison of collector cost

The isolated Unzen-guard experiment also provides `zkgas-unzen-guard-native`.
It takes a current-format canonical `GuestInput` bincode file and runs the ordinary
Shasta proposal validator and stateless block reconstruction. Select both the
collector and admission profile explicitly:

```sh
cargo build -p zkgas --bin zkgas-unzen-guard-native
cargo run -p zkgas --bin zkgas-unzen-guard-native -- \
  --input-bincode fixture/guest-input.bin \
  --collector reserves-only --execution-profile evm-gas-only \
  --output results/reserves-only.json
```

Collectors are `disabled`, `full-shadow` and `reserves-only`. All three use the
same plain executor without the separate resource inspector or MPT completion
pricing. `evm-gas-only` retains EVM gas and transaction validation while lifting
only the legacy Unzen admission cap; `legacy-unzen` retains that cap. Neither
collector changes difficulty or applies a new limit. An Unzen meter is required,
so earlier forks are rejected.

The report binds the executable and canonical input hash, public output, ordered
block receipts, raw Unzen scores, and both frozen tariff profiles. Committed and
attempted receipts remain separate. Disabled omits unobserved receipts. The
native duration excludes file decoding, canonical hashing and tariff evaluation;
it includes normal proposal validation, state reconstruction and collector/report
extraction. It is not SP1 PGU, GPU proof time, or pure EVM instruction time.
For repeated runs, use a different immutable output path each time, rotate mode
order, check output/receipt equality, then compare medians. External process RSS
also includes input decoding and canonical serialization.

To check a full file-only repricing against frozen Python evidence:

```sh
"$PYTHON_BIN" bin/zkgas/bench/unzen_guard_parity.py \
  --quotes results/source-quotes.jsonl \
  --rust-quotes results/repriced-linear.jsonl \
  --profile fixture/profiles/linear.json \
  --frozen-report fixture/report-linear.json \
  --output results/parity-linear.json
```

The source and repriced JSONL files must contain identical ordered inputs and
include every row in the frozen report. Additional opened control observations
are identified separately. The checker compares all five pricing stages,
component breakdowns, raw/full-model fields, topology and source identities. It
calls the existing independent Python counterfactual; it does not refit tariffs
or turn opened observations into a holdout.
