# Standalone Unzen reserve pricing

The user approved implementation and creation of all simplified-model PRs from
Raiko issue #312: B1 Reth metering, B2 Raiko integration, B3 Raiko tools, with
existing Atlas #40 as the data PR. Preserve complex-model #260/#284/#296 and
the experiment branches. New PRs remain Draft / do-not-merge, without activation.

## Goal and boundary

Extract Unzen plus the frozen ECMUL, access-list and container reserves from the
complete-model experiment into independently reviewable code based on current
canonical main. Default Unzen metering, transaction selection, public results,
state-root calculation and ordinary proving remain authoritative. No complete
opcode/memory/payload/MPT pricing implementation is imported. No source decoder,
container replacement, new fit, limit selection, deployment or guest artifact
refresh is part of these PRs.

The immutable reference implementation is Reth
`661e2da5219d104bf79990d0a2f0d9958a388be3` and Raiko
`ff994b3c659eff3e4930923c6549ff1fa9737ae8`. Its conformance corpus contains 1,112
inputs / 46,306 block positions; fixture data is in Atlas #40. Old actuals remain
research ELF b76 / SDK 6.3 observations, not a certificate for current main.

## Frozen semantics

For each block, quote `ceil(k * raw_Unzen + reserves)` with checked arithmetic,
then sum block ceilings for a proposal. `k=33858680912/8514368607`; the output
unit is PGU-equivalent, while raw Unzen retains its own score unit. Retain both
profiles: linear-key and pair-aware (zero raw-key tariff, other tariffs equal).

| Observation | PGU-equivalent per unit |
| --- | ---: |
| successful ECMUL reduced-scalar bit length plus popcount | 572936 |
| effective access-list item | 8192 |
| raw access-list key | 913612 linear-key; 0 pair-aware |
| access-list same-low32 pair | 384 |
| other access-list key pair | 96 |
| access-list address pair | 128 |
| persistent/transient storage journal work | 384 |
| account journal work | 128 |
| account-cache work | 128 |
| storage-transition work | 384 |

Observe physical work directly, never by inverse pricing. Count successful
precompile work before external inspectors can rewrite its result; nested work
survives parent EVM reverts. Keep transaction-committed and attempted receipts
separate, including work from discarded attempts only in attempted. Preserve
system-call suspension and block/transaction reset boundaries. An observation or
arithmetic error stays an explicit unavailable/error result; it is never a zero
price. Non-enforcing collection must not turn that error into a consensus halt.

## Reth interface

Export `zk_gas::unzen_guard` with `UnzenGuardMode::{Disabled, Shadow}`,
`UnzenGuardProfile`, `UnzenGuardInput`, `UnzenGuardReserves`,
`UnzenGuardBreakdown` and a standalone error type. The pure profile evaluator
retains the original field names and integer semantics. Keep any required
observation constants in this module, independent of the full model's generated
route tables or `ZkGasModel`.

Provide `TaikoBlockExecutor::new_with_unzen_guard(evm, ctx, spec,
receipt_builder, mode)` with current main's existing argument types plus mode.
`execute_derived_block_with_unzen_guard` retains the original derived executor
arguments plus trailing mode. Outcome adds `unzen_guard_reserves` and
`attempted_unzen_guard_reserves`, each
`Option<Result<UnzenGuardReserves, UnzenGuardError>>`, and
`attempted_transaction_count: Option<u64>` with precise counting semantics.
Existing constructors/helpers stay Disabled.

All derived helpers share one execution body. Also expose
`execute_derived_block_with_unzen_guard_and_meter` with a final
`FnOnce(Option<&mut ZkGasMeter<'static>>) -> Result<(), BlockExecutionError>`
callback invoked on the fresh meter before any execution. Existing helpers use
a no-op callback. The host owns explicit diagnostic execution profiles; the
Reth pricing module does not own a cap override. This seam avoids duplicating
derived execution/state-root logic just to qualify workload fixtures above the
old Unzen cap. New collection itself never changes that cap. Tests establish
ordinary equivalence, callback ordering and observation failure behavior.

## Raiko interface

A host-only `raiko2-unzen-guard` crate uses the existing GuestInput reconstruction
callback and wraps a plain native block executor. It must not use test-utils or
copy the stateless/guest-common business logic. A thin `bin/zkgas` CLI accepts
canonical GuestInput bytes and exposes per-block Unzen/reserve/profile data plus
an explicitly scoped sum of block scores. It does not invent prover completion,
MPT or startup charges. Preserve the useful existing native-report file contract
where possible without retaining complete-model runtime code.

The standalone native CLI offers Disabled and Reserves Only; Full Shadow remains
an external immutable reference executable. B3's file-only conformance reporter
must support different explicitly pinned executable hashes for that reference
and the new candidate, while retaining the existing single-hash manifest as the
same-executable case. Old references never silently certify new native code.

## Dependencies and artifacts

Current B1 base is Reth main `f6b79c034c66a9ab9d70113447e34775952c8646`
(OP-reth 2.7, Rust 1.99). B2 base is Raiko main
`80ed73d69db1d6f05a4d93824002367b70ba0a65` (OP-reth 2.6, Rust 1.95).
Align required dependency/toolchain/API compatibility explicitly and keep one
Reth version across workspace, explicit consumers and lockfiles. Temporary exact
PR pins are documented development dependencies; final Raiko integration must
pin a reviewed immutable Reth main commit after upstream landing.

Inspect guest fingerprint inputs when pins change. Keep packaged ELF/VK bytes
unchanged in these draft host-tool PRs and report freshness gaps honestly; do not
claim guest conformance or weaken freshness checks to make CI green. If an
artifact rebuild becomes necessary for readiness, record that dependency rather
than changing it incidentally or manufacturing a passing fingerprint.

## Delivery and evidence

B1 contains runtime observation, pure quoting, focused tests and model docs.
B2 contains host-native integration, minimal CLI and integration tests/docs.
B3 stacks on B2 and contains the necessary model-independent fixture/sampler/
report tools and usage; do not copy the complete historical research tree.
Atlas contains immutable fixture data and provenance only.

Run focused unit/integration, formatting and lint checks. Independently review
actual complete diffs and independently verify behavior, including default-path
equivalence, failure handling and the frozen corpus where compatible. Record
upstream execution differences explicitly instead of silently changing golden
values. Missing environmental checks can be recorded on Draft PRs but cannot be
reported as passes or merge readiness.

## December 2 follow-up

The initial frozen port preserved the prior guest assets. The current follow-up separates
canonical production dependency alignment from optional diagnostic collection, makes the
collector default-off at compile time, and includes genuinely rebuilt development bundles.
Both backend fingerprints and same-input execution controls pass. Program identifiers changed
and need explicit release handling. The original research conformance/accuracy records retain
their original source and ELF identities; no old actual is reassigned to these new programs.
See the [runtime-control report](../../validation/2026-12-02-unzen-guard-runtime-control.md).
