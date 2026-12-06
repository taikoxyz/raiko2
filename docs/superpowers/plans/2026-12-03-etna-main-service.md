# Etna Main-Service Preflight Integration Implementation Plan

> For agentic workers: implement the three dependent tasks through the existing engineering workflow; independent whole-diff review and behavioral verification are required. Keep the branch reviewable and reuse the existing isolated worktree/shared Cargo target.

**Goal:** Client submits a compact Etna range to the normal Raiko2 HTTP service, receives a durable task ID, and obtains a genuine SGX proof through the existing preflight/proving/task-polling lifecycle.

**Architecture:** Add an explicit Etna SGX pipeline/task family to the existing generic Engine, pipeline factory, RuntimeManager and object store. Existing witness collection becomes the fork-specific preflight stage; complete native validation precedes the existing SGX transport. No new composer service, scheduler, guest relation or fictitious Unzen proposal ID.

**Tech stack:** existing Rust/Tokio/Axum, pipeline/engine/runtime/queue/provider/prover crates and deployed SGX backend.

**Spec:** User-approved integration direction (2026-12-03), existing `docs/etna-client-handoff.md` data contract, and the independently traced engine/runtime/HTTP source map recorded in the review artifacts.

## Constraints and decisions

- Base `db1ed9beacb9e997097525f49d6c5a652a9c7cc8`, branch `codex/etna-shared-proving`, existing clean isolated worktree. Update PR305; preserve draft and no merge.
- Direct Q-bound SGX landing-range only. FI-disabled acceptance, current built-in devnet/history profile. No Q-free children, Merge/Lift, ZK/ELF rebuild, trie replacement or client vote collection.
- Existing per-PipelineKey Engine/MemoryStore projection is normal architecture; add EtnaSgx rather than a separate orchestrator or Shasta/Etna input union solely to share one object.
- Append typed persisted enums; preserve existing Unzen/Shasta serialized identities, routes and request fields. Do not fill proposal fields with synthetic IDs for Etna.
- Reuse immutable compact model exactly; original statement/Q/blob bytes stay caller-owned and unchanged. HTTP v4 wrapper may select proof type; only SGX is supported initially and other modes reject explicitly.
- Add compact admission on existing listener at `/v4/proof/etna`, shared `/v4/tasks/{id}`, status/clear, ACL/rate limits, namespace/runtime fencing and publication recovery. Etna POST response reports range/task identity, never invented proposal numbers.
- Keep old proposal body cap1MiB. Apply a route-local compact cap2MiB (six hex blobs exceed1MiB); preserve separate64MiB SGX backend cap and positive operator block/RPC limits.
- Configured URLs, supported pair/genesis/profile, staking/U and SGX child/domain belong to operator configuration. No request-selected RPC endpoints or arbitrary chain spec.
- Persist bounded compact JSON as an immutable input object using EXISTING RuntimeManager raw artifact bytes publication (same pattern as aggregate input artifacts). Metadata stores ref/hash/domain/range/descriptor only, not original blobs or assembled21–59MB witness packet. Publish input after root registration with owned incarnation permit, attach queue only after persistence success; exact duplicate repair/recovery and descriptor-safe cleanup reuse existing mechanisms. Distinguish ALL input/output refs from ROOT OUTPUT refs so an input object can never signal proof completion.
- Task identity binds normalized compact job, ordered actual original byte fingerprint and resolved SGX child/deployment/profile. Load verifies hash/schema/identity before fetching. Configuration changes must not silently reuse/rebind another domain's task/artifact.
- Native verification is blocking CPU work under the worker execution lifetime; invalid request is terminal, transient provider/transport/publication failures follow explicit bounded existing retry rules. Publication-only retry never proves twice.
- User clarified that endpoint matching, not TCP listener changes, is required. At admission select the correct fork pipeline using endpoint plus trusted operator/network configuration; reject cross-fork payloads and unsupported profiles. Validate actual block/header-derived fork context during preflight before wrong execution or signing; never accept a caller fork label as authority. Keep existing listener and worker startup unchanged. Local test launch uses a clean cwd/config and distinct namespace; do not replace existing services.
- One Cargo/build owner at a time, shared primary target, no new dependency versions/SDK download/new target. No credentials, L1 transactions, Inbox upgrade, existing service replacement, cluster changes or cleanup.

## Review focus

1. Persisted old roots and enum encodings survive; every metadata/recovery/observer/status/artifact consumer understands typed Etna.
2. Wrong/missing input bytes, changed raw blobs or verifier domain cannot deduplicate into an earlier proof.
3. Cancellation/replacement/shutdown fences preflight, SGX completion and all input/output writes; namespace isolation unchanged.
4. Input objects cannot be mistaken for output proofs and cleanup cannot delete a replacement generation.
5. HTTP auth/body/fork-endpoint behavior fails before costly work or existing service side effects.

## Task 1 — Typed Etna preflight, validation and SGX pipeline

Files: `crates/pipeline/src/lib.rs`, `crates/pipeline/src/forks/etna/*`, `crates/prover/src/remote_prover/*`, new focused Etna spec/adapter module in an existing crate following dependency direction, minimal common request/context seam if needed, and focused tests.

- [x] Establish RED regression(s) and bounded SDK-free baseline before behavior edits; record actual command/result.
- [x] Add typed EtnaSgx route/spec preserving legacy identities. Avoid cyclic pipeline→prover dependency: keep existing host model authoritative and use a minimal request seam.
- [x] Existing collector/preflight obtains all witnesses; extract/reuse CLI full native validation as shared authoritative validation, no duplicated verifier.
- [x] Existing Gaiko2 Etna sender produces the unchanged89B registered-domain proof. Keep block/bytes/profile gates and no fake native success proof.
- [x] GREEN focused tests: real signed/mocked-source acceptance, unlanded parent, shape/digest/blob/QC failures before signing, old pipeline regression.

## Task 2 — Durable Etna input and ordinary execution lifecycle

Files: `crates/engine/src/{tasks.rs,lib.rs}`, `bin/raiko2/src/server/{task_metadata.rs,request_identity.rs,proof_artifact.rs,lifecycle.rs,state/*,handlers/proof_api.rs}`, existing runtime APIs reused, focused tests.

- [x] RED identity/recovery/publication tests using normal memory-backed RuntimeManager and object store.
- [x] Explicit typed Etna key/plan/stage tasks load compact input by validated immutable ref. No proposal placeholders and no packet in durable CAS state.
- [x] Root admission + owned input publication + queue attachment; duplicates repair the same input, partial failure is observable and never queues without input.
- [x] Observer ownership/stage timings, restart, polling, status/clear, retention/cleanup and output publication-only retry all use ordinary lifecycle.
- [x] GREEN tests for exact-byte restart, missing/corrupt/wrong-domain input, duplicate/race/cancel/clear/replacement/drain fences and legacy mixed roots. Publication failure does not resubmit proof; input never counts as proof.

## Task 3 — Unified HTTP/configuration, fork endpoint checks and regression

Files: `bin/raiko2/src/server/{routes/v4.rs,handlers/proof_types/v4.rs,handlers/proof_api/v4.rs,app.rs,state/setup.rs}`, existing config files/features/Cargo path-dependency edges only as required, `README.md`, `config.example.toml`, `docs/API.md`, `docs/etna-client-handoff.md` and main plan.

- [x] RED route/body/auth/fork-matching tests before implementation; normal HTTP task submission/polling and existing Unzen response preserved.
- [x] Add typed compact Etna admission/shared polling, opt-in resolved operator profile/source policy and route-only2MiB bound. Reject unsupported proof type/config and apply ACL before body/fetch/storage writes.
- [x] Reject Etna payloads on the Unzen endpoint and Unzen payloads on the Etna endpoint; reject disabled or unsupported fork/network/profile before wrong pipeline work. Trusted configuration and actual preflight/header verification govern fork, not untrusted request labels. No TCP bind-order or worker-startup refactor.
- [x] GREEN main HTTP→preflight→native→SGX→durable proof→poll tests with mock sources/SGX backend and representative failures, no fixture-server/SDK requirement.
- [x] If endpoint availability permits, root-run clean-cwd isolated local host with existing registeredSGX19091 and a freshly selected compact devnet job. Verify actual listening address+health+authenticated admission+poll+proof/domain; no actual landing. Do not claim an old assembled witness packet as cold preflight.
- [x] Update client spec to normal HTTP trigger (CLI stays diagnostic), deployment/config and task status/error contracts. Validate docs/source/commands.
- [x] Independent complete-diff review and independent behavioral verification, recheck fixes by originator; focused tests/fmt and appropriate warnings-denied library/host Clippy. No SDK/guest build for unchanged guest/SGX image relation.
- [x] Root review, commit scope and PR305 summary/handoff prepared with exact tested source and remaining limits. Publish by ordinary fast-forward push and read back the resulting head; preserve draft, no merge or chain action.


## Verified implementation checkpoint — 2026-12-03

The normal service now accepts `POST /v4/proof/etna`, uses the existing task/runtime and owned artifact lifecycle, acquires complete witness input in preflight, performs native acceptance, calls the existing SGX backend and returns proof plus signed input through `GET /v4/tasks/{id}`. Endpoint/fork/profile rejection happens at admission. TCP binding and worker startup remain unchanged.

Independent review of the complete change found no unresolved material finding. Review identified transient SGX errors being classified as terminal and failed roots preventing exact resubmission; both were corrected and rechecked. Independent behavioral tests also exposed compact inputs passing through the canonical Proof validator. Explicit typed input publication now reuses the owned object lifecycle while preserving strict proof-output validation and output-only completion.

Executed validation:

- SDK-free main host tests: `cargo test --offline --locked --profile dev -p raiko2 --no-default-features --features etna-host`: **387 passed**, including 17 independently authored endpoint, authentication, input ownership, cancellation and crash-window recovery tests.
- Shared libraries: `cargo test --offline --locked --profile dev -p raiko2-pipeline -p raiko2-prover -p raiko2-engine -p raiko2-runtime -p raiko2-provider --no-default-features --features etna-host,chain-spec-json --lib`, with `RUST_MIN_STACK=16777216`: **389 passed** (engine 34, pipeline 122, prover 48, provider 38, runtime 147). The stack setting is for the test harness; production native acceptance uses its explicit bounded worker stack.
- Warnings-denied production Clippy across those five crates and the main host, the SDK-free host build, formatting, example TOML and documentation links passed. Existing test-only deprecation warnings are not covered by a warnings-denied test claim.
- Cold actual main HTTP service, isolated memory runtime, fresh compact job `(28520,28535]`, Q **13553**, one blob, 14 cuts, **45 transactions**: host fetched all witnesses and completed strict native plus registered hardware SGX proving in **30.209 seconds**. Exact repost returned the same task ID. Missing ACL and cross-endpoint payloads rejected.
- Returned raw proof is **89 bytes**, instance ID **0**. Independent ECDSA recovery matched the registered enclave and the configured child signature domain. Deployed child and outer accepted by read-only `eth_call` at L1 block **13577**, hash `0xdad9cd83a2b07d08a7d5a6c1be623b05ddbd9249772a009e64cdb291f9cd731f`; changed statement, instance ID and signature reverted.

The smoke used real witnesses and the existing SGX image, with no fixture server, preassembled witness packet, guest/ELF rebuild or chain writes. It establishes the implemented service path, not production durability on GCS, a public service deployment, throughput capacity or actual live Inbox landing. Client adapter, deployment/cutover, FI, historical-summary availability and later proof backends retain their separate gates. PR #305 remains draft.


### Final telemetry correction and second cold proof

Independent inspection of the first live metrics found that the generic Etna wrapper started an `etna_range` counter while final completion decremented `prove`. The engine now skips the generic wrapper start, as it already does for proposal wrappers; actual stages own their accounting. Terminal persisted-input/policy errors are attributed to the already-started preflight stage. A semantic regression failed before this fix and passed afterward. The independent reviewer and original tester rechecked the correction.

Final changed-source tests: main **387/387**, engine **35/35**, independently rerun after the fix. Combined with unchanged shared-library results above, **777 unique tests** passed (main 387; shared 390). Warnings-denied production Clippy and the final SDK-free host build passed again.

The final binary was exercised with another fresh compact job `(28575,28604]`, Q **13585**, **29 blocks / 72 transactions / 28 cuts / one blob**. A clean memory namespace acquired all witnesses and completed genuine SGX proving in **40.218 seconds**. All four real stages started and completed exactly once; every inflight gauge returned to zero and no wrapper counter remained. Independent offline verification recomputed the exact original blob/Comet execution RLP, all cut leaves, all 19 statement words and the registered signer/domain. Actual child and outer accepted at L1 block **13607**, hash `0xb4936fe358b8c659f1249f958a8e8b6afb81d01efae49b64f8d488c92df16bf2`, with the three mutation controls rejected. The live Inbox verifier was still the existing MockProofVerifier. No live landing or chain write occurred.


Nonblocking follow-up: the existing cross-stage retry telemetry can retain an earlier stage tracker when one attempt reaches proving, retries, and the final attempt fails during preflight. This shared observability edge does not change task ownership, proof validation or publication, and is outside the successful-job accounting correction above.
