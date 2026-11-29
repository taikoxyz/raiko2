# Unzen guard experiment implementation plan

Spec: `docs/superpowers/specs/2026-11-29-unzen-guard-experiment.md`.

## Global constraints

Use only the two isolated experiment branches. Keep reference PRs unchanged.
Preserve frozen inputs, reports, ELF/VK and production defaults. Share host Cargo
cache, disable incremental/debuginfo for new focused builds, bound processes and
avoid concurrent Cargo builds. Do not publish a ready PR before independent review.

## Task 1: Reth evaluator and raw semantics

Owner: Reth implementer; all changed Reth files. Add tested pure checked input,
profile, breakdown and error APIs for both frozen profiles. Obtain raw successful
ECMUL work at real completion boundaries. Tests cover rounding, overflow, failed
calls, parent revert, commit/attempt distinction and missing observations.

## Task 2: Raiko experiment interface and parity

Owner: root; Raiko experiment wiring, file-only CLI, tests and docs. Consume the
Reth evaluator rather than duplicate its formula. Preserve the normal quote
schema/defaults. Establish exact per-block and proposal parity on all available
frozen quote inputs for both profiles. Keep phase-1 full collection visible.

## Task 3: Collector cost experiment

Owner: Reth implementer for collector; root for benchmark harness. Share existing
container ledgers and validation while omitting unrelated route/memory/payload/
resource processing in explicit reserve-only mode. Verify equal selectors and
public outputs against full collection. Measure repeated native Disabled/full/
reserve-only runs with bounded, reproducible commands. State any unimplemented
mode or unavailable measurement explicitly; pricing-only timing is not collection
overhead.

## Task 4: Independent review, verification and handoff

Have an independent reviewer inspect original scope and complete diffs, and an
independent tester verify arithmetic/corpus and behavior. Fix and re-check material
findings. Run focused Rust and Python checks plus required lightweight formatting
and lint gates as practical. Record exact failures and limitations. Commit only
owned changes and update the experiment report/working log with measured results.
