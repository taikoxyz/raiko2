# Standalone Unzen reserve collector conformance, 2026-12-01

The host-native port replayed all 1,112 previously opened canonical Shasta
GuestInputs under the explicit `evm-gas-only` admission profile. Each input
ran once in Disabled and once in Reserves Only. The comparison used the
retained Full Shadow receipt for the same input. The candidates performed
2,224 native replays across 46,306 distinct block positions.

| Evidence | Result |
| --- | ---: |
| Canonical inputs passing all three report comparisons | 1,112 / 1,112 |
| Ordered block positions passing | 46,306 / 46,306 |
| Mismatched / unavailable input comparisons | 0 / 0 |
| Positions checked by the independent committed-receipt formula oracle under both profiles | 46,306 |

The file-only checks bound executable identity by role, canonical input identity,
admission profile, public output, block order and raw Unzen score. Both collectors
with reserve observations agreed on all committed and attempted counters and on
every linear-key and pair-aware block breakdown and proposal sum. Each proposal
sum uses the per-block ceilings.

| Identity | Revision or SHA-256 |
| --- | --- |
| Candidate Raiko source | `8530fe2db9022b2fa06e8746ef05534b92ae9c45` |
| Candidate Alethia Reth source | `df56dbb432fe668d92d702e3acd8f227b5ef829d` |
| Candidate native executable | `c4fb2d20ee9fc8ad8919a08d988b932a7cf590f587c975df5112949a14f9e6bb` |
| Historical Full Shadow Raiko source | `ff994b3c659eff3e4930923c6549ff1fa9737ae8` |
| Historical Full Shadow Reth source | `661e2da5219d104bf79990d0a2f0d9958a388be3` |
| Historical reference executable | `e1e96b64dfba9f01f4901ee0efb49012627de7ae9dc674035333b086c546ba44` |

This is native implementation conformance on opened evidence. Historical SP1
actuals belong to the research ELF `b76baf2e0f3fa3fe6f8a20fe53dbf82f58601ed14b370dfc0f8d31db2069e034`
with SDK 6.3.0. Current-program execution, holdout accuracy, throughput and
production limit selection require separate evidence. Portable fixture data is
maintained in [Atlas #40](https://github.com/taikoxyz/raiko2-atlas/pull/40).
