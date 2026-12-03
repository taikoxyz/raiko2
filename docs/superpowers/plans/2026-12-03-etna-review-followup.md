# Etna PR305 Review Follow-up Implementation Plan

> For agentic workers: use the existing engineering workflow with one implementation owner, independent complete-diff review, and independent behavioral verification. Keep one Cargo owner and reuse the existing linked worktree/shared target.

**Goal:** Resolve the six new main-service review findings and establish focused Unzen compatibility evidence before deciding main-branch merge readiness.

**Architecture:** Preserve the existing Engine/RuntimeManager, owned artifact lifecycle and fork-specific preflight. Add small admission/configuration checks, repair immutable input content through existing publication, bound retries around the already-encoded Etna SGX submission, and use header-only lookback RPCs. No new scheduler, persistence service or proof relation.

**Tech Stack:** Existing Rust/Tokio/Axum provider, prover, engine, runtime and configuration crates; retained canonical post-Unzen fixtures and immutable native replay executables/images where provenance is established.

**Spec:** User authorization on 2026-12-03 to handle PR305 review correctness and Unzen regression before baseline merge, with cost/performance calibration deferred. Original review comments: r4778542888 (route override), r4778542901 (GCS content repair), r4778542908 (deployment hash), r4778542916 (unsettled limit), r4778542926 (header-only ancestors), r4778542933 (single-flight backend). Review URLs are under https://github.com/taikoxyz/raiko2/pull/305#discussion_ followed by the respective comment ID.

## Constraints

- Starting head `5283e36b464ca8c0eac97da313b979e8ff46369c`, existing `codex/etna-shared-proving` worktree; actual main target `b24d4997364bcdeacdb49fcb82b3b5b85ef62fee` at assessment. Preserve unrelated work and the draft until merge gates are resolved.
- Do not change or restart the running devnet main host, registered SGX backend, image/measurement, encrypted instance state or API credentials. No chain transactions, Inbox upgrade, bootstrap, cleanup or merge in this work batch.
- Gramine tightening, FI, gaiko2, Merge/Lift, zkVM cost/throughput measurement and production release/registration remain separate work. Do not refresh guests/ELFs or hide artifact provenance failures.
- SDK-free/offline/locked native checks only, reuse the primary shared target and cached profile; no duplicate targets, SDK/GPU builds, new external dependency versions or unsolicited downloads. Coordinate with other shared compiler users.
- A owns coherent product changes and focused implementation tests. Root owns this plan/master progress and publication. B reviews the complete final diff. C independently verifies source/behavior and owns any explicitly coordinated separate regression file. Agents are not alone; do not revert others' edits.

## Review focus

1. Explicit route overrides that omit `sgx/remote` disable Etna even with a file profile, while no override preserves Etna-only configuration. An explicit `sgx/remote` selection retains the established legacy SGX configuration/validation contract and enables a configured Etna lane. The trusted Etna pair designation must continue rejecting legacy proposal admission.
2. GCS descriptor/manifest existence is distinct from readable content. Repair must retain exact-byte identity and cancellation/incarnation/descriptor fencing.
3. Cheap policy checks precede root persistence and expensive work; authenticated checks at Q remain mandatory.
4. Busy retries retain immutable encoded bytes and share one submit deadline across slot waiting, backoff and network attempts. Cancellation frees resources and deadline exhaustion must not repeat preflight/native work.
5. Header-only ancestry preserves the exact BLOCKHASH window and linkage to the covered body range. Existing legacy provider behavior must remain compatible.

## Task 1 — Admission and operator configuration

Files: `bin/raiko2/src/config/{prover.rs,mod.rs}`, `bin/raiko2/src/server/{state/mod.rs,ready.rs,handlers/proof_api/v4/etna.rs}`, focused configuration/router tests, and existing protocol config hash helper exports only where necessary.

- [x] Reproduce explicit `native/local` override creating an Etna SGX engine, stale rehashed deployment config admission, and invalid `unsettled_limit` startup with failing tests.
- [x] Normalize explicit operational override into Etna enablement once; preserve the trusted fork pair when disabled and preserve file-only Etna with no override. Apply enabled state consistently to factory/admission/readiness.
- [x] Reuse the canonical deployment hash and chain-policy validator for early hash and limit checks; keep authenticated preflight validation unchanged.
- [x] Pass exact-boundary/config/admission tests plus legacy route controls; investigate regressions before proceeding.

## Task 2 — Immutable input recovery and SGX submission

Files: Etna admission above, `crates/prover/src/gaiko2/{mod.rs,etna.rs}`, minimal existing Etna engine error classification where needed, runtime/store seams and focused integration tests.

- [x] Reproduce a surviving GCS manifest with missing content and repeated identical submissions failing to repair it; use the actual GCS test seam rather than a memory-only stand-in.
- [x] Check readable content and exact descriptor or re-enter existing typed owned publication. Never bypass cancelled/stale owners or implement manual GCS deletion/replacement.
- [x] Reproduce concurrent requests and busy responses causing whole-node retry/failure.
- [x] Serialize only the encoded submit stage per actual backend instance, retain immutable encoded bytes for typed transient retries, and bound slot waiting/backoff/request work with one configured deadline. Preflight remains concurrent. Deadline exhaustion ends the prove stage without redoing the whole range; publication-only recovery remains unchanged.
- [x] Pass duplicate/content-loss/crash/cancel/replace tests, concurrent-busy-to-success tests, deadline/cancellation controls, exact-body reuse assertions and unchanged legacy transport controls.

## Task 3 — Header-only ancestors, Unzen replay and final gates

Files: `crates/provider/src/{lib.rs,network/*}`, `crates/pipeline/src/forks/etna/execution.rs`, focused provider/collector tests, the existing canonical Unzen fixture/harness where a small reusable regression is needed, API docs if behavior descriptions change.

- [x] Add a regression demonstrating ancestry requests unnecessarily include full bodies. Introduce a minimal `batch_l2_headers` trait seam with a backward-compatible default; concrete NetworkProvider must use the existing bounded client with `eth_getBlockByNumber(..., false)`.
- [x] Fetch lookback headers separately from covered full blocks; retain header identity/parent hash continuity, full 256-block lookback and byte budgets. Verify the wire boolean at the concrete provider seam, not just a mock method name.
- [x] Run a genuine post-Unzen supplied fixture through the changed execution graph, with source/image/binary provenance and expected block/state/receipt/difficulty/anchor/fee checks. Compare with the intended baseline where a valid baseline executable exists; state precisely if only a golden/regression comparison is available. Synthetic JSON parser fixtures are not EVM replay evidence.
- [x] Run focused normal and zk-gas overflow/mismatch regressions without guest/SDK regeneration. Header counters are not measured zkVM costs; Etna QC/SSZ/system-call costs remain later calibration.
- [x] Independently review all fixes and independently verify important failure paths; fix or evidence-rebut findings and have the originator recheck. Run appropriate cached native regression, formatting, production Clippy, docs and path hygiene checks.
- [ ] Root inspect final scoped diff, commit and ordinary fast-forward publish to PR305; reply to each original review thread with exact-source tests/evidence and read back actions. Request renewed external review. Do not mark production release or merge ready while relevant unresolved findings, required checks or compatibility assumptions remain.

## Ledger

- Initial assessment: exact remote head matches local clean worktree. Six original comments have been read; independent review confirmed the route override P1 and the need to distinguish build/provenance changes from Unzen execution semantics. Existing native tests do not substitute for the requested Unzen replay.
- Active plan: three coherent tasks for this batch. Source changes have not started at plan creation; no runtime or image changes are authorized here.


## Completed source and verification checkpoint

All six findings are fixed in this follow-up. Independent complete-diff review
and independent behavioral verification found no remaining material issue in
this six-finding scope. This is source readiness for renewed external review;
it is not approval of the entire PR or a production release.

- Admission/configuration: explicit non-SGX route overrides disable Etna but
  retain its fork designation; file-only Etna remains supported. Explicit
  `sgx/remote` retains independent legacy SGX URL validation. Deployment hashes
  are checked before persistence, and startup uses canonical chain validation
  including the `1..=262144` unsettled-limit boundary.
- Input/submit recovery: exact repost repairs missing GCS content through the
  existing owned publication, preserving manifest identity and cancellation
  fences. Corruption and transport failures are not treated as missing content.
  Client clones serialize encoded Etna submissions and reuse the same bytes
  for transient retries under one slot-wait/network/backoff deadline. Exhaustion
  is terminal at the prove stage and does not restart native preflight.
- Witness collection: only covered blocks fetch full bodies; ancestor headers
  use the bounded RPC client with the wire flag `false`. Full BLOCKHASH history,
  cross-boundary linkage and resource-budget checks remain covered.

The independent final SDK-free run passed **790 tests**, zero failed/ignored:
main 394, engine 35, pipeline 123, prover 51, provider 39, runtime 148. It includes
20 independently maintained admission/lifecycle cases. Command, using the
existing shared target with two jobs, incremental compilation disabled and a
16 MiB test-thread stack:

```sh
cargo test --offline --locked --profile dev \
  -p raiko2 -p raiko2-pipeline -p raiko2-prover -p raiko2-engine \
  -p raiko2-runtime -p raiko2-provider --no-default-features \
  --features etna-host,chain-spec-json --lib --bins --no-fail-fast
cargo clippy --offline --locked --profile dev \
  -p raiko2 -p raiko2-pipeline -p raiko2-prover -p raiko2-engine \
  -p raiko2-runtime -p raiko2-provider --no-default-features \
  --features etna-host,chain-spec-json --lib --bins -- -D warnings
cargo fmt --all -- --check
git diff --check
```

Production Clippy passed with warnings denied. API local links and example TOML
parsing passed. Existing test-helper deprecation warnings do not establish
warning-denied test compilation. The GCS regression exercises the actual adapter
with its injected test transport, not a live bucket.

### Genuine Unzen native reference comparison

The maintained fixture
`tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json`
(SHA-256 `20c76ab78f7bde77612f28d82f734912247ee905fd682de0568d9013053cc575`)
contains 192 post-Unzen blocks, 192 anchor transactions and seven user
transactions, with 75% fee sharing. Two existing immutable images ran the real
native acceptance path in disposable isolated containers without network,
hardware, keys or bootstrap:

- Reference image: `sha256:561351a1453b0817cde235c17114d04237c8a70a3717a73a7870fed65f8273f5`.
  Its Git revision is unknown, so this is not an exact-main executable comparison.
- Etna-side image: `sha256:3c9b2883403865401d01bb5b1d388a8422f6a2c3d6de45319f2e5b032f7ebcae`,
  source `cc8524fe192190b11453bd94361366f01c3cfc40`.
  It predates this host fix batch, but independent comparison confirmed that
  guest-common, stateless, protocol-shasta, primitives-shasta, primitives and
  Cargo.lock remain byte-identical in the final tested source.

Both accepted all 192 blocks and returned the same independently recomputed
carry public input
`0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`.
Both rejected seven mutations: state root, receipts root, difficulty increment,
maximum U256 difficulty, anchor signature, base fee and fee sharing (14 rejection
controls total). Maximum supplied difficulty tests commitment rejection, not
internal arithmetic overflow. Declared EVM gas 22,749,959 and header zkGas
259,514,910 are counters, not measured zkVM cost or throughput.

No SGX/SP1/RISC0 reproof, image build, live host update, registration or chain
transaction was performed. Current running services retain their earlier
verified binaries. zkVM cost calibration remains a follow-up; release provenance
and normative SSZ/profile reconciliation remain separate merge gates. At the
starting head, remote xtask CI still failed on stale RISC0 artifact provenance;
its short-circuit did not verify SP1. This batch does not waive that failure.
