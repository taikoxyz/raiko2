# Standalone Unzen guard PRs implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development with independent review and behavioral verification. Execute the already approved scope without another approval checkpoint.

**Goal:** Implement and open B1/B2/B3 from issue #312, retaining Atlas #40 and all old model references.

**Architecture:** Reth owns a standalone non-enforcing reserve collector and pure checked evaluator. Raiko's host-only integration replays ordinary GuestInput through the existing reconstruction seam, and a separate tools commit/PR owns constructors, SP1 sampling and file-only comparison. No complete pricing tree is imported.

**Tech Stack:** Rust/Cargo, existing Python environment, Git worktrees, gh CLI.

**Spec:** `../specs/2026-12-01-unzen-guard-standalone.md` (user-approved #312 scope plus concrete interface rulings).

## Global Constraints

- Frozen conversion and tariffs, both profiles, committed/attempted distinction, no inverse pricing.
- No activation, new limits, deployment, container replacement or guest ELF/VK refresh; leave default Unzen behavior intact.
- No full-model runtime/generated-route dependency; no test-utils in production code.
- Keep old PRs/experiments and unrelated checkout changes untouched.
- New PRs are Draft / do-not-merge; explicit temporary pins and missing checks remain visible.
- Use a single shared Cargo target, dev debug/incremental disabled where needed, bounded build concurrency and no uncontrolled disk growth.
- Python runs through the managed existing environment; no package installation or new venv.
- Independent reviewer and tester must inspect original requirements and actual source/behavior. Up to two material review/fix iterations per user AGENTS.

## Review Focus

1. Disabled/default metering, state roots, transaction selection and system calls must retain current main behavior.
2. Successful nested ECMUL, failures, inspector changes, reverted parents and committed/discarded attempts must be observed correctly.
3. Counter/price overflow and unavailable observations cannot become zero quotes or new consensus halts.
4. The host must not mix Reth/Alloy versions or depend on test-only utilities; GuestInput wire format stays unchanged.
5. Cross-executable reference comparisons must bind each mode to its own hash and preserve unmeasured/failing cases.

### Task 1: B1 standalone Reth implementation

**Ownership:** all changes in isolated Reth `feat/unzen-guard-metering`; no Raiko edits.

**Files:** add `crates/evm/src/zk_gas/unzen_guard/` (pure types/evaluator, ledgers, accumulator and minimal observation constants/tests); modify the existing EVM/runtime/adapter and block executor/factory/derived hooks needed by optional collection; add model docs. Avoid unrelated node/RPC/consensus changes.

**Interfaces:** exported types named in the spec; a current-main-compatible opt-in executor API, committed/attempted typed receipt results, existing defaults unchanged. Publish the exact API to the controller before B2 starts.

- [ ] Add failing focused tests for frozen arithmetic, raw scalar/access-list/container observations, reset/revert/discard/inspector/system-call cases, errors and Disabled equivalence.
- [ ] Extract minimal required ledger logic/constants from the immutable experiment, removing all full-model dependencies; wire non-enforcing hooks without altering current main transaction selection.
- [ ] Run focused EVM/block tests, formatting and required lint/doc checks; record baseline/environment limitations rather than refactoring unrelated code.
- [ ] Self-review and commit; independent source review and behavioral verification follow before publishing B1.

### Task 2: B2 Raiko native core

**Ownership:** `feat/unzen-guard-core`, based on current Raiko main; no B3 bulk tools yet.

**Files:** create `crates/unzen-guard/` and minimal `bin/zkgas/`; align required workspace/explicit dependency pins, lockfiles, toolchain and direct compatibility uses; add API usage/tests/docs. Preserve guest and ordinary stateless/guest-common logic.

**Interfaces:** consume Task 1's committed/attempted receipt API and `execute_derived_block_with_unzen_guard_and_meter` callback. The host owns explicit `legacy-unzen`/`evm-gas-only` profiles; the latter changes only a fresh Unzen meter's block limit and is never implicit. Export an ordinary GuestInput-native report with Disabled/Reserves Only collection, raw scores, reserve observations and both profile quotes. No Full Shadow implementation is included; its file-only reference stays external.

The host API is `collect_proposal_guard_receipts(&GuestInput, GuardCollectionMode,
ExecutionProfile) -> Result<GuardProposalObservation>`, with collection modes
Disabled/ReservesOnly and explicit kebab-case profile labels. The typed result
contains public output, ordered block identity/raw Unzen, committed and attempted
reserve observations and both committed profile quotes. Use the existing
`prove_shasta_proposal_with_reconstructor` and stateless executor callback, whose
executor calls Task 1's shared derived helper; no duplicate state/root pipeline.
The labelled fresh-meter profile application is exported for B3 fixture use.

The native CLI retains `--input-bincode`, `--collector`, `--execution-profile`
and fresh `--output`; unsupported `full-shadow` is an error. Preserve canonical
hash/length, executable identity, scope/unit and existing useful native report
field names. The old optional `full_model_node_pgu` field may be absent for the
new candidate; do not import any full-model type or fabricate a value. Keep
profile labels `linear-key`/`pair-aware` and collector labels
`disabled`/`reserves-only` distinct from the library's Shadow enum.

Use only bounded regular-file decoding and atomic no-replace output helpers
needed by the CLI. B3 will reuse these helpers, not another copy. Its fixture
feature dependencies can be declared when required, but no constructor or SDK
code belongs in B2's default dependency path. Root owns plan/spec files; retain
them when committing this worktree.

The dependency bump must cover all directly exchanged types: Alethia root5 +
guest-common3 + xtask1 explicit pins; all25 OP source entries with the exact
`op-v2.7.0-1` tag spelling; traits0.8.1, Alloy2.5/primitives1.6.1/hardforks0.4.9
and Rust1.99 host build entrypoints. Resolve root and both guest lockfiles via
Cargo, never manually purge transitive historical protocol crates. Preserve
ELF/VK bytes and freshness checks and report the expected Draft readiness gap.

- [ ] Add failing core/CLI tests for exact identities, canonical decoding, mode equivalence, unavailable/overflow reporting and immutable bounded outputs.
- [ ] Align to B1's exact reviewed development revision and OP-reth 2.7 dependencies coherently; document pending canonical-main repin and guest artifact freshness.
- [ ] Implement thin native integration through existing reconstruction callbacks and pure Reth pricing, with no schema/vendor/decoder/workaround layer.
- [ ] Run focused integration tests and required workspace checks where feasible; independently review/verify and commit B2.

### Task 3: B3 regression and comparison tools

**Ownership:** new `feat/unzen-guard-tools` worktree/branch stacked on coherent B2.

**Files:** minimal needed `bin/zkgas/bench`, fixture helpers and independent sampler/report tooling, usage/evaluation docs; do not import the complete old fitted-model tree or bulk historical documents/data.

**Interfaces:** use B2's canonical GuestInput/native report. Conformance manifests explicitly identify old Full Shadow reference versus new candidate executable; existing single-executable fixtures remain readable without another pricing implementation.

- [ ] Write failing tests for cross-executable binding, source/gzip/type/failure guards and file-only comparison; preserve existing meaningful reporter/constructor/sampler tests.
- [ ] Extract/adapt only reusable execution and finite-regression tools, preserving composable file interfaces and explicit SP1 program provenance.
- [ ] Run the frozen corpus with Disabled/Reserves Only and old reference receipts; investigate compatibility/execution differences, do not silently rewrite expected results.
- [ ] Independently review/verify, commit B3, and preserve exact portable evidence/provenance in Atlas if new data is produced.

### Task 4: Publish the three draft PRs and update tracking

**Ownership:** root only; no merges/deployments/reviewer notification unless separately requested.

- [ ] Re-read each complete intended-base diff, current remote heads, test evidence and review outcomes. Confirm artifact and path hygiene, source pins and missing checks.
- [ ] Push only the three owned branches, open B1/B2 against main and B3 against B2, apply appropriate do-not-merge labels and read back exact PR heads/bodies.
- [ ] Update #312 placeholders, dependencies and verified progress; preserve dated comparison snapshots and unchanged old PRs.
- [ ] Record exact commands, results, material findings and limitations in working.log and report the actual PR list.

## December 2 follow-up

The initial frozen port preserved the prior guest assets. The current follow-up separates
canonical production dependency alignment from optional diagnostic collection, makes the
collector default-off at compile time, and includes genuinely rebuilt development bundles.
Both backend fingerprints and same-input execution controls pass. Program identifiers changed
and need explicit release handling. The original research conformance/accuracy records retain
their original source and ELF identities; no old actual is reassigned to these new programs.
See the [runtime-control report](../../validation/2026-12-02-unzen-guard-runtime-control.md).
