# Ethereum workload validation implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Capture real Ethereum blocks once and independently replay, quote, measure and evaluate them.

**Architecture:** An additive Alethia observer shares existing price/ledger code while the ordinary Ethereum executor controls execution. Raiko exposes opt-in Ethereum stateless validation to a standalone benchmark workspace; capture/native/SP1/evaluation exchange canonical input and pinned reports. Dedicated SP1 guest runs without observation.

**Tech stack:** Rust1.99, OP Reth2.7, Alloy2.5, SP1 SDK6.8.1, bincode1.3.3, managed Python.

**Spec:** docs/superpowers/specs/2026-12-03-ethereum-workload-validation.md

## Global constraints

- Preserve original signed Ethereum transactions, canonical Mainnet fork rules and output commitments.
- No changes to current reviewed PR heads, production GuestInput/ELF bytes, prices or admission policy.
- Use one authoritative meter/reserve/quote implementation; no Taiko handler on Ethereum.
- Initial fork domain post-Cancun/pre-Amsterdam. Unsupported/missing/overflow observations remain explicit.
- Source captures bind chain1/block hash and trusted witness roots; never trust host account snapshots.
- Observer disabled in benchmark guest; total SDK6.8.1 PGU remains Ethereum-program evidence only.
- Immutable no-clobber artifacts with exact identities; no credential-bearing URLs or machine paths.
- Bounded resources, existing caches and managed Python. No deploy, live spam or GPU-proof claims.

## Review focus

1. Missing intrinsic/precompile/rollback work despite matching public output: require same-workload quote/counter parity controls.
2. Wrong parent, transaction body, witness, receipt, requests or state root accepted: require focused negative tests.
3. Canonical behavior changed by observer or its arithmetic failure: force overflow and compare plain/observed outputs.
4. Different inputs/programs/units silently joined: fail identity/scope mismatches in evaluation.
5. Interrupted acquisition/execution publishing trusted partial output or leaking endpoint values: bounded IO, atomic output and redacted failures.

### Task 1: Ethereum Unzen observer (Alethia)

Ownership: separate Alethia feat/ethereum-unzen-bench branch, crates/evm/src/zk_gas/unzen_guard and minimal adapter visibility/generic-context changes, tests/docs. Base8f560065. Expose a high-level observer usable with ordinary alloy Ethereum EVM; do not expose private ledger implementation. Preserve existing Taiko APIs.

Produces: an opt-in Ethereum inspector and start/finish/commit/report API; native consumer passes exact TxEnv/prejournal and canonical result.state, receives raw score/receipts. Implementer publishes exact tested signatures to Tasks2/3 before integration.

- [ ] Add semantic parity and unchanged-result failure tests before implementation.
- [ ] Implement shared non-enforcing observation, exact intrinsic/precompile accounting and sticky errors.
- [ ] Verify plain/observed Ethereum parity and existing Taiko raw/reserve parity on equivalent contexts, plus feature-OFF regression.
- [ ] Run focused tests, strict lint/format, independent review and commit.

### Task 2: Canonical Ethereum stateless engine and separate guest

Ownership: Raiko crates/stateless gated module/exports/optional dependencies and bin/zkgas/ethereum/{core,guest}; no host CLI/evaluation edits. Reuse private witness/trie primitives without modifying Taiko execution behavior. Define a public injectable Ethereum executor interface so Task3 can use the same validation/state-root closure with its native observer.

Produces: canonical Ethereum validation result and plain/injected replay functions over StatelessInput; standalone observer-free SP1 guest, metadata and unit fixtures. Coordinate exact signatures and standalone workspace manifest ownership with root before Cargo edits.

- [ ] Add minimal Ethereum positive/negative fixtures and native tests.
- [ ] Implement Ethereum header/body/poststate validation with one shared replay closure.
- [ ] Add dedicated guest reading one opaque input and committing the same result; inspect feature graph OFF.
- [ ] Run focused tests/format and one genuine benchmark guest build; independent review and commit.

### Task 3: Composable capture/native/SP1 host commands

Ownership: root, bin/zkgas/ethereum host/workspace, documentation and integration wiring. Consume Tasks1/2 APIs; use existing execution_witness with EthEvmConfig. Endpoints supplied by env; record no endpoint secrets. Preserve exact bincode bytes and program/source identities.

- [ ] Add failing tests for bounded canonical IO, identity mismatch and atomic no-clobber output.
- [ ] Implement independent capture, native and SP1 CPU-execute commands and pinned reports.
- [ ] Verify chain/block/receipt identity on an actual source, native/plain/observed parity and guest public output.
- [ ] Retain acquisition failures and real resource measurements; independent verification and commit.

### Task 4: Evaluation, frozen corpus and Atlas retention

Ownership: root, bin/zkgas/bench Ethereum report tooling and separate Atlas fixture branch. Consume canonical native/SP1 reports without provider coupling.

- [ ] Add adversarial identity/unit/incomplete-report tests and implement file-only evaluator.
- [ ] Freeze a bounded source block list before PGU results, run it without model fitting and report all outcomes.
- [ ] Measure native observer overhead and preserve all provenance/semantic scope limits.
- [ ] Publish necessary producer code and data/usage docs with independent full-diff review; ping human reviewer after updates. Keep experimental code Draft/do-not-merge. No automatic code merge or deploy.
