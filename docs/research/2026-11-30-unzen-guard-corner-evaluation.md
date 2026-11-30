# Choosing the simplified Unzen guard candidate

The accumulated corner evidence supports **Unzen plus semantic reserves as the
preferred next implementation direction**. Pair-aware is a post-hoc working
preference for the next unopened validation; both frozen profiles stay in that
validation, rather than treating this comparison as an independent profile win.
It preserves the demonstrated high-workload protections with comparable observed
admission and historical compatibility to the complete model's node estimator.
It also avoids collecting the complete opcode/memory/payload/MPT feature set.
The full model remains a useful reference: it distinguishes some smaller
workloads better and admits some constructed calls that the simplified model
overprices. This is a model-selection result, not production activation or a
proof that all future transactions are bounded.

## Frozen experiment

The [candidate implementation](2026-11-29-unzen-guard-experiment.md) and
[specification](../superpowers/specs/2026-11-29-unzen-guard-experiment.md) retain
Unzen's opcode table and add successful ECMUL scalar work, access-list
construction and conservative container reserves. In particular, the container
observations and their pricing remain necessary; this is not an ECMUL-only fix.
There was no coefficient change, new SP1 execution, guest build, ELF/VK change,
production cap, or change to difficulty in this evaluation.

Each block is priced as `ceil(k * raw_Unzen + reserves)`, with the existing
`k=33858680912/8514368607`. This training-sum conversion produces a PGU-equivalent
score; it does not turn raw Unzen into a literal PGU estimate. Pair-aware omits
the raw-key linear access-list tariff while retaining item and pair reserves.
Linear-key remains a separate conservative sensitivity profile.

Source identities are Reth `661e2da5219d104bf79990d0a2f0d9958a388be3` and Raiko
`ff994b3c659eff3e4930923c6549ff1fa9737ae8`. Actuals describe the research ELF
`b76baf2e0f3fa3fe6f8a20fe53dbf82f58601ed14b370dfc0f8d31db2069e034`, SP1 SDK
`6.3.0` and the explicit `evm-gas-only` execution profile. All measurements were
already opened. Ten older-program fixture families were excluded rather than
mixed into the same-program comparison.

## Evidence population

The original 322 canonical inputs did not contain every accumulated mechanism
panel. We inventoried 45 same-program Atlas panels containing 824 distinct inputs;
34 overlapped the original set. Following two feasibility replays, we froze the
remaining **790 inputs**, replayed each natively once in the batch and joined
its current raw Unzen, complete-model node and two
guard quotes to retained SP1 measurements. All 790 completed, covering 1,043
blocks in 166.988 seconds. No missing quote, failed replay or missing actual was
converted to zero. Input hashes and lengths, source reports, program/SDK policy,
public outputs and native charged-gas receipts were checked before joining.

The combined population is **1,112 canonical inputs**, split as follows:

| Population | Inputs | Blocks | Use |
| --- | ---: | ---: | --- |
| Controlled single-block, charged gas at most 30M | 907 | 907 | Block capacity and literal PGU gaps |
| Controlled multi-block | 55 | 320 | Whole-proposal actual only |
| Natural actual-only proposals | 98 | 35,477 | Separate actual population; not capacity-qualified |
| Historical quote-only proposals | 50 | 9,600 | Existing packing compatibility; no actual PGU |
| Opened access-list calibration controls | 2 | 2 | Separate controls, excluded from capacity |

There are 70 report family labels, including the original set's labels and the
45 Atlas panel labels. They overlap and are not 70 independent mechanism
experiments. The added panels include authorization validation, code and initcode
preparation, return/copy, delegatecall density, normal dispatch, gas composition,
storage/account/cache growth, access lists, transient storage and rollback,
scalar/value boundaries, and actual hash-probe stress. The report retains
per-family availability and literal residuals.

## High-workload protection and availability

The following are explicit offline reference points: raw Unzen at **100M of its
own score**, and node/guards at **3.6B of their respective PGU or PGU-equivalent
score**. These are not equal units or a selected production policy. Actual PGU
is measured at whole single-block proposal scope, including startup.

| Model | Admitted of 907 | Admitted actual above 3.6B | Maximum admitted actual PGU | Rejected actual at most 3.6B | Historical blocks retained |
| --- | ---: | ---: | ---: | ---: | ---: |
| Raw Unzen | 769 | 8 | 7,922,688,775 | 138 | 9,600 / 9,600 |
| Complete model: node | 821 | 0 | 3,083,505,057 | 78 | 9,600 / 9,600 |
| Guard: linear-key | 813 | 0 | 3,083,505,057 | 86 | 9,600 / 9,600 |
| Guard: pair-aware | 818 | 0 | 3,083,505,057 | 81 | 9,600 / 9,600 |

All 907 controlled rows have all four quotes and qualified actuals. The eight
raw-Unzen admissions above the actual reference are observed differences, not
raw-score-to-PGU subtraction. A rejected constructed sample below 3.6B is an
availability observation, not proof of harm to a normal application.

At the pair-aware reference point, the node estimator admits 13 samples that
pair-aware rejects, while pair-aware admits 10 that node rejects. All 23 have
actual workload below 3.6B. The former include dense DELEGATECALL, cold RETURN,
MULMOD, SDIV, STATICCALL and SWAP16 cases. The latter include KZG, BLS pairing,
transient rollback, account-cache and caught INVALID/REVERT cases. Pair-aware
admits five more access-list samples than linear-key, all below 208M actual,
without adding an observed high-workload admission. On the 24 eligible inputs
whose profile scores differ, however, positive literal gaps increase from six
under linear-key to 12 under pair-aware, and their maximum grows from
138,968,084 to 153,748,913. The two profiles are a real tradeoff, not strict
dominance by pair-aware.

### Literal residuals

The existing high-priority rule is an **actual-minus-quote gap strictly greater
than 2B PGU within a receipt-qualified single block using at most 30M charged
EVM gas**. Smaller residuals remain recorded; the rule is a prioritization
choice, not a statement that they are zero or harmless under every policy.

| Model | Positive actual-minus-quote gaps | Largest positive gap | Gaps above 2B |
| --- | ---: | ---: | ---: |
| Complete model: node | 645 / 907 | 158,788,999 PGU | 0 |
| Guard: linear-key | 641 / 907 | 284,471,612 PGU-equivalent | 0 |
| Guard: pair-aware | 647 / 907 | 284,471,612 PGU-equivalent | 0 |

The worst guard residual is a CREATE2 initcode-preparation input
`abc894bb5822cb62159e9e5b9628d52f0318e8bf5ff42506b19b50fe0eacfeba`:
5,880,638 charged gas, actual 330,757,339 PGU, guard 46,285,727 and node
508,934,991. It is a real lower-priority residual and a reason not to claim
literal estimator parity. A 512-entry authorization case similarly has actual
197,006,489, guard 7,515,301 and node 113,902,930.

Conversely, the retained 512-key hash-probe case has actual 3,378,306,245 PGU,
raw Unzen 17,521,735, guard 6,949,248,787 and node 7,039,386,020. Removing the
full feature set did not remove the reserve protecting this measured container
tail.

For the 55 controlled multi-block proposals, 25 have positive whole-proposal
gaps under each estimator. The largest is actual 4,083,089,212 over two blocks:
node sum 2,485,121,097 (gap 1,597,968,115), guard sum 2,595,911,717 (gap
1,487,177,495). These are preserved as proposal-level residuals, never divided
into per-block actuals or used to certify a block cap.

## Threshold sensitivity

One reference threshold alone can conceal a pricing tradeoff. We also compare
the minimum score threshold that retains all the same 9,600 historical blocks:

| Model | Own-score threshold | Controlled samples admitted | Maximum admitted actual PGU | Actual above 3.6B |
| --- | ---: | ---: | ---: | ---: |
| Raw Unzen | 29,566,495 | 652 | 7,922,688,775 | 6 |
| Complete model: node | 1,590,862,383 | 769 | 1,145,206,963 | 0 |
| Guard: linear-key | 1,436,433,094 | 764 | 1,145,206,963 | 0 |
| Guard: pair-aware | 1,436,433,094 | 768 | 1,145,206,963 | 0 |

The complete measured frontier also retains workload score breakpoints and
interval ends, so historical retention improvements between workload scores are
visible. Retrospectively taking the largest integer threshold before the first
measured actual above 3.6B admits 822 node / 823 linear / 825 pair-aware samples,
all retaining the 9,600 historical blocks. Raw Unzen admits only 59 at its own
1,874,727 threshold and retains 9,519 blocks in 11 complete proposals. This
counterfactual compares unchanged raw Unzen against both repaired alternatives;
it does not establish an advantage of the full model over patched Unzen.
The retrospective guard threshold of 4,682,756,984 is **not** a cap recommendation.

The full model has a genuine countervailing advantage at some smaller workload
ceilings. Independently choosing each model's largest measured prefix before a
sample exceeds the stated actual ceiling gives:

| Actual PGU ceiling | Complete model: node | Guard: linear-key | Guard: pair-aware |
| --- | ---: | ---: | ---: |
| 200M | 526 | 408 | 416 |
| 250M | 566 | 535 | 541 |
| 500M | 706 | 712 | 715 |
| 1.5B | 790 | 774 | 778 |
| 3.6B | 822 | 823 | 825 |

These opened-data prefix counts are not deployed limits or universal safety
bounds. They demonstrate why the simplified choice is justified for the current
high-workload objective, not as dominance at every accuracy target. Startup
remains included; no unmatched baseline subtraction is used to explain away
the smaller-ceiling differences.

## Decision and remaining gates

Proceed with the **Unzen guard candidate** as the preferred research and
implementation path. Use pair-aware as a post-hoc working preference, retain
both locked profiles for new validation, and keep the complete model as
reference. This choice preserves useful results from the earlier work:
the corpus, semantic work observations, conservative container protections,
measurement tools and evaluation standard. The detailed routes are not needed
to match the observed high-workload frontier, but their better discrimination
on some inputs remains documented rather than dismissed.

The earlier four-input native benchmark measured 0.9–4.7% overhead for reserve
collection versus 3.8–117.8% for full Shadow. Those are whole native proposal
replay timings, not a node hot-path bound, a GPU benchmark or a measurement over
all 907 corners. Together with fewer collected features, they favor the
simpler candidate; they do not certify its production overhead.

Before activation, independently evaluate a newly declared unopened application
cohort, the target production ELF/SDK, node hot-path overhead and the actual
budget/fee policy. Authorization and initcode residuals remain explicit TODOs;
the qualified R2028 successor to the measured R512
[hash-probe case](2026-11-04-hash-probe-catalog.md) still has no actual PGU and
does not count as passing this panel.
Future simplification or new reserves should use the same severity and
availability criteria. Proposal or rolling bandwidth budgets and FI policy
remain separate decisions: a single-block observation cannot promise proposal
completion time. No existing pricing PR is merged, enabled or replaced here.

## Reproduction and verification

The new report consumes normalized, source-bound evidence, not a live vendor
API. Native collectors and pricing remain the existing Rust implementations.
Atlas holds fixture data and original report references; Raiko holds the tool.
The [Atlas data PR](https://github.com/taikoxyz/raiko2-atlas/pull/40) adds only
metadata and integrity-CI coverage. Its
[immutable fixture release](https://github.com/taikoxyz/raiko2-atlas/releases/tag/fixture-unzen-guard-corner-evaluation-v1)
contains normalized evidence, the report, 790 current native outputs and source
references. The 760,311-byte archive was downloaded after publication and its
compressed/decoded hashes and all 795 members verified. Original GuestInputs
and SP1 reports stay in the referenced existing immutable fixture assets.
The normalized input SHA256 is
`ffec16912b4bb540c5f0ee9460c21da4cd43efafc95fe06a334a8004cef73fd6`
(1,994,816 bytes); the deterministic report SHA256 is
`2d643c255825a02605dd783f7e8804d86b68984a559c9dd81de2d832b8c20edb`
(1,839,980 bytes).

```sh
"$PYTHON_BIN" bin/zkgas/bench/unzen_guard_corner_report.py \
  --input "$EVIDENCE_DIR/normalized.json" --output "$OUTPUT_DIR/report.json"
PYTHONPATH=bin/zkgas/bench:bin/zkgas/bench/tests "$PYTHON_BIN" -m unittest \
  test_unzen_guard_corner_report test_cap_frontier_report test_gas_budget_report
```

Independent engineering review checked all 790 additions against original
input/native/SP1 bytes, reopened all 272 retained original SP1 reports, and
recomputed all 3,889 frontier points and all 70 family-label counts. Review
found and fixed an interval-end omission and a join that initially lost 58
existing actuals by reading an optional cached field. Corrected counts above
use the raw-report-backed actuals; missing actuals are never treated as passes.
The final focused report suite ran 34 tests: 33 passed and one existing opt-in
test was skipped.
The broader Python suite hit an existing filesystem-capacity failure in an
untouched code-analysis test and was not completed. No Rust, guest or GPU build
was necessary for this file-only report addition.
