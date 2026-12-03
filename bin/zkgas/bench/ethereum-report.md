# Ethereum workload evaluation

From the repository root, evaluate a catalog and its existing native and SP1
execution receipts.

```sh
python3 bin/zkgas/bench/ethereum_workload_report.py \
  --catalog campaign/catalog.json \
  --output campaign/evaluation.json
```

The evaluator reads local JSON files and publishes to a new path atomically.
Exit 0 means a nonempty catalog has complete comparable evidence for every row.
Exit 2 with an evaluation file means at least one row lacks comparable
evidence, or the catalog is empty. Invalid evidence exits 2 without publishing
an evaluation. An existing output path is preserved.

## Catalog

A version 1 catalog uses `execution_scope: "ethereum-mainnet-execution-payload"`
and a `program` object with exactly `elf_sha256`, `sdk_version: "6.8.1"`,
`executor_opts_sha256`, and
`measurement_policy: "sp1-sdk-6.8.1-executionreport-gas"`.

Each entry in `rows` has a unique `sample_id`, `kind` of `natural` or
`controlled`, and a `source` with Ethereum mainnet `chain_id` 1,
`block_number`, and `block_hash`. Give captured inputs an `input_sha256` and
`input_byte_length`. Set both to null for an unavailable capture. Set
`native` and `actual` independently to null when their receipt is unavailable.
Each present receipt uses `{"path": "...", "sha256": "...", "byte_length": 123}`.
Use plain JSON files with paths relative to the catalog directory. SHA-256
digests are 64 lowercase hex characters.

Native receipts identify `ethereum-block-native`. Actual receipts identify
`ethereum-block-sp1` and report a successful execute-mode measurement with
primary metric `prover_gas` under the catalog's program pins. Each actual
receipt includes a top-level `executor_opts` object. The evaluator hashes this
object as compact UTF-8 JSON with recursively sorted keys and compares it with
the pinned `executor_opts_sha256`. Numeric option values are unsigned 64-bit
integers. The evaluator binds each parsed receipt to its declared bytes,
checks both receipt input identities and the Ethereum source, and verifies the
exact bincode public bytes against the shared result. It independently
recomputes each available native quote from
that block's observed raw Unzen and reserve counters.

Optional `operating_points` entries give a `name`, a `model` of `raw-unzen`,
`linear-key`, or `pair-aware`, a nonnegative `limit` in that model's score
unit, and a positive `actual_capacity_pgu`. A point admits a row when its
score is at or below the limit. The dangerous-admit rate divides admitted
rows with actual PGU above capacity by all rows above capacity.

## Reading the evaluation

Comparable evidence here means matching Ethereum input, source, program, options
and public-output identities. The evaluator does not certify that the frozen
pricing calibration targets this program. Its Ethereum guest omits Alethia's raw
Unzen meter; the ordinary Taiko guest retains that meter with reserves disabled.
The frozen whole-proposal conversion comes from a different Hoodi research
program. Ratios and WAPE here are program-transfer diagnostics, rather than a
Taiko pricing-accuracy certificate or a reason to change production prices.

`rows` preserves input, source, artifact, executable, and execution identities,
with availability, validated scores, actual PGU, gas used, transaction count,
and available execution timings. Native timing reports whole validation and
isolated execution in nanoseconds.

Within each natural or controlled population, every aggregate uses the same set
of complete rows. Raw Unzen gets Spearman rank correlation and its own operating
points. The PGU-equivalent profiles also get underquote counts, worst shortfall,
WAPE as a fraction of total actual PGU, and nearest-rank actual-to-quote
percentiles. Positive actual over zero quote produces the JSON string
`"infinity"`. A zero actual and zero quote leaves their ratio undefined.
Sample counts and distinct rank support accompany Spearman, which is null for
constant or empty support. WAPE is null when total actual PGU is zero.

The report describes observed Ethereum block executions under the pinned SP1
program and policy. Operating points describe sampled blocks at the supplied
thresholds. These observations are block-level execution diagnostics.
