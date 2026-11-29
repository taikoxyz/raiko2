# Unzen with semantic reserves: implementation experiment

This is a separate candidate experiment alongside the full zkGas model, based on
frozen Reth `4be5c9e1f7095d0bb1c7e01ce1a17019d67fd466` and Raiko
`e89a2a3993a77a2cff23cc2c98c3ace6a9b4906c`. It does not select a replacement,
activate a rule, change difficulty/defaults, or rebuild guest ELF/VK artifacts.

## What is simplified

The base remains Unzen's opcode prices. Only successful ECMUL scalar work,
access-list construction and four container work totals receive additive
reserves. There is no new opcode/memory/payload/MPT polynomial pricing in this
candidate. The pure Rust evaluator is authoritative in Reth; Raiko only obtains
observations and exposes file/native tools.

Each block uses `ceil(k * raw_Unzen + reserves)` and proposal totals sum these
block ceilings. Both frozen access-list profiles are retained: linear-key and
pair-aware. The coefficient table and scope are in the
[approved experiment spec](../superpowers/specs/2026-11-29-unzen-guard-experiment.md).
`k=33858680912/8514368607` is the existing training-sum shape conversion, not a
marginal PGU calibration or a selected production limit. Units are explicitly
PGU-equivalent; raw Unzen scores and full-model PGU remain separate.

The reserve-only collector reuses the original journal, transient, cache,
transition and access-list ledgers. Those guards retain their existing
conservative assumptions and implementation complexity. This experiment removes
full-model feature collection; it does not solve guest map behavior or remove the
need for guards. Committed and discarded attempted work remain distinct.

## Validation

Both Rust profiles match the independent frozen Python counterfactual on **322
canonical inputs / 45,263 blocks / five pricing stages per block**, including
component totals, identities and proposal sums. There are 320 stored report rows
plus two separately identified opened calibration controls. No new SP1 sampling
or fitting was performed; these observations are already opened evidence.

The sum across this mixed corpus is 809,853,838,063 PGU-equivalent for linear-key
and 780,734,282,787 for pair-aware. These are implementation checks, not workload
accuracy metrics or a production proposal budget.

Independent native verification covered 194 blocks from three frozen inputs:
ECMUL (9,633 successful scalar units), access-list (15,360 raw keys), and a
192-block historical proposal containing a discarded candidate. All three
collector modes preserve public output, block indices/numbers and raw Unzen scores;
full and reserve-only receipts and both tariff-profile outputs match. The
historical discarded scope adds four account-cache and one account-journal work
units exclusively to attempted receipts. Full Shadow node PGU matches the original
frozen quotes on these blocks.

Independent checks also mutate source receipts, model/profile identities, block
and proposal topology, stage/component prices and hashes. Invalid evidence is
rejected without publishing partial output; immutable identical reruns are allowed.

## Source and program boundary

Reth experiment implementation: `661e2da5219d104bf79990d0a2f0d9958a388be3`.
The companion pins this exact revision throughout the host workspace, including
explicit dependencies in `guest-common` and `xtask`. This avoids nominally distinct
Rust block/config types crossing the reconstruction interface. A temporary local
path patch was used while developing; final checks use the immutable Git pin with
`--locked` and no path patch.

Guest-common dependency metadata changes would be inputs to a later guest build.
The checked-in guest lockfiles, ELF and VK bytes are retained; no guest build was
run. Reused SP1 measurements still describe the original frozen program and SDK,
not a newly built experimental guest. Native collector timing is a host experiment.

## Existing tradeoffs remain

Formula parity inherits the earlier
[Patched-Unzen tail comparison](2026-11-24-patched-unzen-tail.md), including its
admission-set differences and calibration limitations. Scalar, access-list and
container reserves are all necessary for the tested tail panel; an ECMUL-only
patch leaves container cases. The candidate does not establish that one simple
coefficient suffices, or that the full model's detailed routes have no value.
Production budget scope, fee/FI policy, unopened application holdouts and PGU/GPU
proof-time calibration remain separate questions.

## Native collection cost

Four existing inputs, one warmup and five measured runs per collector, rotating
order. All modes use the same plain executor and proposal validation. The table
shows median native milliseconds; file parsing, hashing, tariff evaluation and
serialization are excluded. A shared eight-vCPU x86-64 host and an optimized dev
build (`opt-level=1`, no debug/incremental) were used; these are illustrative
collector measurements, not production throughput guarantees.

| Input | Disabled | Full Shadow | Reserve-only | Reserve / Disabled | Reserve / Full |
| --- | ---: | ---: | ---: | ---: | ---: |
| access-list | 80.49 | 98.23 | 82.57 | 1.026x | 0.841x |
| ecmul | 52.28 | 54.29 | 52.74 | 1.009x | 0.972x |
| staticcall | 59.87 | 130.41 | 62.66 | 1.047x | 0.481x |
| history192 | 432.76 | 790.72 | 450.34 | 1.041x | 0.570x |

Across these inputs, reserve-only adds approximately 0.9–4.7% to native replay,
versus 3.8–117.8% for full Shadow. The process RSS medians are approximately
14–21 MiB, including input decoding and canonical serialization. Repeated runs
preserve proposal public output, per-block index/number and raw Unzen; full and
reserve-only committed/attempted receipts and both profile prices match. The four
inputs contain 195 distinct block positions; five timed replicates are repeated
measurements, not additional workload diversity.

[Raw timing measurements and input hashes](data/unzen-guard-experiment/native-benchmark.json),
[linear parity](data/unzen-guard-experiment/parity-linear.json), and
[pair-aware parity](data/unzen-guard-experiment/parity-pair-aware.json) are small
portable result artifacts. GuestInput fixtures remain in Atlas's
[existing frozen tail release](https://github.com/taikoxyz/raiko2-atlas/releases/tag/fixture-unzen-patched-baseline-tail-v1)
and its declared dependencies. No large intermediate artifacts are added here.

The concrete result is that this candidate reproduces the earlier patched-Unzen
formula while materially reducing collection cost on these inputs. It does not
prove greater PGU accuracy than the full model, select a production limit, or
eliminate the conservative container guards. The earlier tail/admission results
remain the evidence for those tradeoffs.

## Checks and review

The candidate received independent adversarial source review and independent
behavioral verification. Material findings fixed during review were inspected
Shadow precompile attribution, stale retained selector/price reconciliation,
nonblocking regular-file input validation, and mixed Reth revisions in explicit
host dependencies. Source/pin/artifact reviews have no unresolved material finding.

The following host checks passed against the final immutable Git pin without the
development path patch (build flags used `opt-level=1`, debug/incremental off):

```sh
cargo build --offline --locked -p zkgas \
  --bin zkgas-unzen-guard --bin zkgas-unzen-guard-native
cargo test --offline --locked -p zkgas --test unzen_guard --test compare
cargo test --offline --locked -p raiko2-zkgas-trace --lib
cargo test --offline --locked -p alethia-reth-evm --lib
cargo check --offline --locked -p zkgas --features fixture
cargo clippy --offline --locked -p zkgas -p raiko2-zkgas-trace -- -D warnings
cargo clippy --offline --locked -p alethia-reth-evm -p alethia-reth-block \
  --lib -- -D warnings -D missing_docs -D clippy::missing_docs_in_private_items
cargo fmt --all --check
"$PYTHON_BIN" -m unittest discover -s bin/zkgas/bench/tests -p test_targeted_unzen.py
```

These include 71 comparator tests, six CLI integration tests, 47 trace/replay tests
and 36 Python oracle tests. The final Git-pinned Reth source also passed all 300 EVM tests.
The focused FIFO test is bounded, and source/price/identity mutations confirm
rejection without partial publication. Repricing the entire corpus with the final
Git-pinned binary reproduces the same immutable output bytes.

Full repository `just test`/`just clippy` and the entire Raiko workspace test matrix
were not run. An initial standalone Reth block-test attempt using Reth's different
lockfile hit its 45-second compile bound; that timeout was not treated as a test
result. Running the filtered block unit suite through the Raiko workspace was
also refused by Cargo because that dependency requires dev-dependencies outside
the workspace. Native Shasta replay exercises the real block pipeline, but these
checks are not described as passing that unit suite. There was no guest build,
new SP1 execution, proof or deployment.
