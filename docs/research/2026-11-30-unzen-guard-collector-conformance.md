# Unzen guard: broad native collector conformance

This finite regression checks that the lightweight reserve-only implementation
preserves the observations used to support the simplified-model choice. It
extends the earlier four-input collector checks across the retained opened
corpus. It is separate from a new accuracy holdout, production-program
validation and the future extraction to canonical main.

## Scope and identities

The frozen population is the [corner evaluation](2026-11-30-unzen-guard-corner-evaluation.md):
1,112 canonical inputs and 46,306 block positions, comprising 907 qualified
controlled single blocks, 55 controlled multi-block proposals, 98 natural
actual-only proposals, 50 historical quote-only proposals and two calibration
controls. Existing sample classifications and SP1 actuals are unchanged.

The native executable SHA256 is
`e1e96b64dfba9f01f4901ee0efb49012627de7ae9dc674035333b086c546ba44`, built from
Raiko `ff994b3c659eff3e4930923c6549ff1fa9737ae8` and Reth
`661e2da5219d104bf79990d0a2f0d9958a388be3`. The explicit execution profile is
`evm-gas-only`. The new file-only comparison tool is pinned to Raiko
`8846699af1ed06a7c20d5ee801f994afbc3bcdf5`. No native executable, guest, SDK, tariff,
ELF/VK, difficulty, admission rule, deployment or timer was changed.

All source input hashes and lengths were verified before the batch, including
streamed decoded identities. The largest input is 13,038,578 decoded bytes.
The selection was frozen before running its missing modes. We reuse 790 Full
Shadow reports only after checking their exact executable, canonical input,
execution profile, topology and prices. The other 322 require a fresh Full
Shadow replay. All inputs receive fresh Disabled and Reserves Only executions.

## Comparison contract

Each input must satisfy all of the following:

| Surface | Required agreement |
| --- | --- |
| Native execution | Ordinary proposal validation succeeds in all three modes |
| Public output | Identical proposal public commitment |
| Block topology | Identical count, ordered index and block number |
| Legacy metering | Identical per-block raw Unzen score |
| Committed observations | Full Shadow equals Reserves Only for every reserve field |
| Attempted observations | Full Shadow equals Reserves Only separately; never folded into committed |
| Guard pricing | Both profile breakdowns, per-block ceilings and proposal sums agree |
| Disabled observations | Absent reserves, attempted reserves and profile quotes; not measured zeros |
| Complete-model node score | Required in Full Shadow and absent in the other modes |
| Frozen comparison | Full Shadow raw/node/guard score arrays match the previous normalized evidence |

Elapsed native time is expected to vary and is excluded from semantic equality.
One execution per input/mode is not a performance benchmark. The comparison
tool does not reproduce tariff arithmetic or substitute for the pure Rust
evaluator's existing independent formula tests.

## Results

All **1,112 inputs / 46,306 block positions passed**, with zero semantic
mismatches, unavailable samples, native failures or automatic retries.

| Mode | Fresh executions | Reused exact-version reports | Compared block positions |
| --- | ---: | ---: | ---: |
| Disabled | 1,112 | 0 | 46,306 |
| Full Shadow | 322 | 790 | 46,306 |
| Reserves Only | 1,112 | 0 | 46,306 |

There are 2,546 fresh invocations and 3,336 retained mode reports. The sequential
batch took 618.225 seconds. Independent raw-receipt verification reproduced all
counts, all three-mode equalities, and the complete frozen score-array checks
without relying on the new reporter's comparison logic.

One historical input/block has a genuine attempted-versus-committed difference:
attempted account-journal work is higher by one and account-cache work by four.
Both enabled modes preserve it. This is useful nonzero coverage of that
boundary, but not broad discarded-transaction or Etna FI validation.

The result supports using reserve-only collection for the existing measured
pricing evidence: it did not lose the guards when skipping complete-model
feature collection. It does not improve the original PGU accuracy numbers,
eliminate their residuals or certify a later standalone port. The extracted
implementation must repeat this conformance check, followed by the separately
declared unopened cohort and production-program validation.

## Resource and failure handling

The batch runs one native child at a time under the existing process guard:
6,144MiB sampled process-tree PSS, 180 seconds, 8MiB output and 1MiB logs per
invocation, with a 64MiB free-disk floor. Before decoding an input, a separate
preflight reserves its exact canonical length plus 16MiB above that floor.
These are native-only bounds; the SP1 sampler's disk and shared-memory policy
is unchanged and was not invoked.

Only one compressed input is restored temporarily. Each new JSON report is
compressed deterministically and verified against its original hash and length
before that newly created uncompressed copy is removed. Original inputs,
existing reports and unrelated caches remain intact. Failed and unattempted
inputs remain visible, without automatic retries or replacement samples.

The file-only reporter bounds manifest/source sizes, verifies both encoded and
decoded gzip identities, and retains mismatched or unavailable samples rather
than counting them as zero or passing. Independent review found malformed
DEFLATE could abort the report; the new regression reproduces it and verifies
that the corrected tool records unavailable evidence while continuing to a
healthy later sample.

## Reproduction and checks

The native CLI is the execution interface; the report tool accepts saved files.
For one restored canonical input, write a different immutable output per mode:

```sh
"$NATIVE_BIN" --input-bincode "$INPUT_BIN" --collector disabled \
  --execution-profile evm-gas-only --output "$OUTPUT_DIR/disabled.json"
"$NATIVE_BIN" --input-bincode "$INPUT_BIN" --collector full-shadow \
  --execution-profile evm-gas-only --output "$OUTPUT_DIR/full-shadow.json"
"$NATIVE_BIN" --input-bincode "$INPUT_BIN" --collector reserves-only \
  --execution-profile evm-gas-only --output "$OUTPUT_DIR/reserves-only.json"
"$PYTHON_BIN" bin/zkgas/bench/unzen_guard_collector_parity.py \
  --manifest "$EVIDENCE_DIR/collector-manifest.json" \
  --output "$OUTPUT_DIR/collector-parity.json"
PYTHONPATH=bin/zkgas/bench:bin/zkgas/bench/tests "$PYTHON_BIN" -m unittest \
  test_unzen_guard_collector_parity test_unzen_guard_corner_report \
  test_cap_frontier_report test_gas_budget_report
```

Use the documented external process guard for native runs. The manifest/ref
contract is in [the toolkit README](../../bin/zkgas/bench/README.md#native-collector-conformance).
Archived reports permit exact deterministic report reproduction; rerunning
native execution changes timing metadata and therefore source file hashes.

The [Atlas fixture](https://github.com/taikoxyz/raiko2-atlas/pull/40) retains this
regression separately from the original corner comparison. Its
[immutable release](https://github.com/taikoxyz/raiko2-atlas/releases/tag/fixture-unzen-guard-collector-conformance-v1)
contains 3,341 members, including all 3,336 mode reports, a portable manifest,
the result, selection and provenance. Original GuestInputs and actuals remain
in the referenced corner fixture dependencies.

The focused suite passed 50 tests with one existing optional skip. Independent
source review and raw-receipt behavioral verification passed; the archive's
report was also regenerated byte-for-byte from its portable manifest. The
portable manifest charges 131,658,669 source bytes against the reporter's
256MiB bound. This includes both encoded and decoded bytes for gzip sources;
plain sources are charged once.

The portable manifest SHA256 is
`7a64b06d9c34ebe59a195c5fab9723239f3632f647f3f83778520ff06ff45809`;
the report SHA256 is
`48627222719e52ec1c9fc0ac4487da1cac508829cad3286241e4ae3dabef3642`.
Portable and operator reports differ only in their bound manifest identity;
source report bytes and semantic results are identical. No Rust or guest build
was needed for this Python-only addition; no new SP1 PGU measurement is claimed.
