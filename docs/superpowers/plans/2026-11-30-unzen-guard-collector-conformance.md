# Unzen guard collector conformance

The user authorized continuing simplified-model testing after creating Raiko
tracking issue #312. The frozen candidate and the existing opened corpus remain
unchanged. This finite step verifies implementation conformance before new
holdout acquisition; it is not a new accuracy holdout.

## Contract

- Use the retained 1,112 canonical inputs and exactly the existing native
  executable from the corner evaluation. Verify input/source hashes and decode
  one compressed input at a time. Preserve the 907-single/55-multi/98-natural/
  50-history/2-control populations without promotion or replacement.
- Compare Disabled, Full Shadow and Reserves Only. Existing Full Shadow receipts
  may be reused only when input, executable and execution profile match. New
  modes must return identical public output, ordered block identities and raw
  Unzen; both enabled modes must have identical committed and attempted reserve
  observations and both frozen profile breakdowns/totals. Disabled must expose
  absent reserves and profiles, not measured zero reserves.
- Require current Full Shadow prices to agree with the frozen normalized scores.
  Timing differences and absent complete-model node pricing in the lightweight
  mode are expected; never compare wall time as PGU or claim a node throughput
  bound from one run per input.
- Keep failures and unavailable inputs visible. Do not retry failures, change
  prices, rebuild a guest, invoke SP1 or activate admission. Use the existing
  process guard, at most one native replay at a time, with bounded memory, time,
  logs, output and free-disk floor. No worktree/cache cleanup is part of this step.
- Raiko owns a reusable file-only comparison tool; Atlas continues to own data.
  Native CLI remains the existing execution interface. Do not duplicate tariff
  logic or perform inverse pricing.

## Tasks

1. Inventory and hash-check all local input paths and reusable Full Shadow reports.
2. Add a file-only collector-parity report with tests for altered public output,
   topology, units/profile/scope, missing counters, discarded-attempt isolation,
   numeric types, source hashes and incomplete runs.
3. Freeze selection, execute bounded native replays and retain result identities.
4. Independently review the full source/report and independently recompute actual
   conformance counts; investigate material differences rather than editing the
   expected observations to fit.
5. Record results and limitations in research documentation, #312 and working.log.
   Package portable conformance data if space permits; retain raw evidence either
   way and do not label unarchived data as published.

## Outcome

Completed the finite native batch: 1,112 inputs and 46,306 block positions passed
all three-mode comparisons, with 2,546 fresh native invocations and 790 reused
Full Shadow reports. Independent source and raw-receipt verification passed.
The file-only reporter is retained in Raiko, and Atlas PR #40 carries a separate
immutable collector-conformance fixture. See the
[result and limitations](../../research/2026-11-30-unzen-guard-collector-conformance.md).
No tariff, guest, SP1 actual, activation policy or production setting changed.
