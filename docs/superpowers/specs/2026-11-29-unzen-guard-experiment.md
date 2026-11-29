# Unzen plus semantic reserves: isolated experiment

## Approved scope

Implement the previously frozen Patched-Unzen counterfactual in Rust on independent
Reth and Raiko branches. Preserve the full model as the reference and preserve
Disabled/Shadow semantics. No default admission change, difficulty change, network
transactions, deployment, map replacement, or guest ELF/VK rebuild.

The first phase uses frozen Reth `4be5c9e1f7095d0bb1c7e01ce1a17019d67fd466`
and Raiko `e89a2a3993a77a2cff23cc2c98c3ace6a9b4906c`. The existing frozen
322-input corpus and Python counterfactual are independent correctness oracles;
this experiment does not fit coefficients or obtain new SP1 measurements.

## Formula and evidence boundary

For each block, compute `ceil(k * raw_unzen + scalar + access_list + containers)`
with checked integer/rational arithmetic, then sum block quotes. Keep both frozen
linear-key and pair-aware profiles, without selecting one retrospectively.

`k = 33858680912 / 8514368607` is a whole-proposal training-shape conversion,
not marginal PGU calibration or a production limit. Output units must say
PGU-equivalent. Keep original Unzen score, full-model node quote and measured
proposal SP1 PGU separate. No attribution of proposal actuals to individual blocks.

Tariffs, in integer PGU-equivalent per unit:

| Unit | Price |
| --- | ---: |
| successful ECMUL reduced-scalar bit length plus popcount | 572936 |
| access-list effective item | 8192 |
| raw access-list storage-key occurrence | 913612 linear-key; 0 pair-aware |
| access-list same-low32 pair | 384 |
| other access-list key pair | 96 |
| access-list address pair | 128 |
| persistent plus transient storage journal work | 384 |
| account journal work | 128 |
| account-cache work | 128 |
| storage-transition work | 384 |

Unavailable observations are errors, never zero. Successful nested work survives
parent EVM reverts; discarded transaction observations must remain attempted-only.
Counters must reflect actual precompile outcomes before an external inspector can
rewrite the outcome. Preserve reset, system-call suspension and transaction commit
boundaries. No inverse pricing to recover raw semantic work.

## Phases and decisions

1. Add one authoritative pure checked evaluator to Reth. Wire an explicit Raiko
   experimental report/CLI to this API and establish corpus parity with the frozen
   Python formula. Reusing full collection in this phase is explicitly labelled.
2. Introduce an opt-in reserve-only collector if it can share existing guard
   invariants without creating another business-rule implementation. Compare
   Disabled, full Shadow and reserve-only native execution on identical inputs;
   measure wall time and memory separately from pricing-only overhead. If a full
   collector is still used, do not claim the implementation is lightweight.
3. Independent review and behavioral verification, then record actual complexity,
   parity, admission behavior and overhead. Preserve the frozen workload evidence;
   no claim that the frozen corpus is an unopened holdout.

This is an experiment, not a decision to replace the full model. A later minimal
port to canonical main depends on evidence, review and separate activation policy.
