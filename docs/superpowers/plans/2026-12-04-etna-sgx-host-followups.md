# Etna SGX Host Follow-ups Implementation Plan

> **For agentic workers:** Use the existing implementation, independent review
> and independent behavioral verification workflow. One Cargo owner at a time;
> reuse the current linked worktree and primary target. Track each task below.

**Goal:** Fix three confirmed SGX/host review TODO groups in a stacked PR based
on #305, preserving the working SGX PoC and deferring Etna ZK integration.

**Architecture:** Keep existing Engine/RuntimeManager and exact encoded-request
transport. Make transient upload retries consistent, offload bounded pure CPU
preparation, and verify Etna capability through the existing backend route.
No new scheduler, witness format, enclave endpoint or proof relation.

**Tech Stack:** Existing Rust/Tokio/reqwest/Axum provider/prover/runtime code and
SDK-free tests; no guest, image, SDK or GPU rebuild.

**Spec:** [Current client integration](../../etna-client-integration.md),
[API contract](../../API.md#etna-range-tasks), and the concrete #305 review
threads for HTTP 408, synchronous KZG/serialization, and fork readiness.

## Global constraints

- Base PR #305 branch `codex/etna-shared-proving`, exact initial base
  `f0abb12f6ed05d57e62a85c3e53f42451b9a1951`; this follow-up branch is
  `codex/etna-sgx-host-followups`. Do not target main or merge either PR here.
- Keep the current Alethia pin; no upstream alignment, Etna ZK entrypoint,
  FI/ancestry compatibility, guest artifact refresh, SGX health API/manifest
  change, registration, deployment or running-service update.
- Preserve exact range/Q/blobs, encoded-body identity and backend domains.
  Keep legacy Unzen retry/readiness behavior compatible.
- Use bounded cached checks, two build jobs and existing shared target. Do not
  create another target or build images. Keep source and test ownership distinct.

## Review focus

1. HTTP 408 must retry only in the existing Etna transient path, with the same
   immutable encoded bytes and absolute submit deadline.
2. A timed-out or cancelled async caller cannot release CPU capacity while its
   blocking closure is still running. Waiting/queued work must remain bounded.
3. Offloading cannot clone/re-encode a different statement or remove packet,
   witness, KZG or publication checks. Existing Engine encode/validation
   blocking guards remain authoritative and unchanged.
4. Capability probing is non-proving. Idle Etna GET `/prove/etna` returns 405
   with POST allowed; because the existing MethodRouter layer also wraps the
   fallback, an occupied Etna gate can return canonical 503 PROVER_BUSY. Both
   must be recognized without accepting a generic 503 or Shasta's 404.
5. New readiness must work with the existing SGX image. A fork field or new
   image is unnecessary for this host-only compatibility check.

## Task 1 — Retry timed-out Etna uploads

Ownership: implementer for `crates/prover/src/gaiko2/{mod.rs,etna.rs}` and its
focused implementation tests.

- [x] Reproduce HTTP 408/BODY_TIMEOUT being terminal despite remaining submit
  time; cover structured and non-JSON transient responses where relevant.
- [x] Add REQUEST_TIMEOUT only to the existing Etna retry classification.
- [x] Verify 408-to-success reuses exact bytes and persistent 408 exhausts the
  existing absolute deadline without re-running native/preflight work.
- [x] Retain terminal invalid-proof/domain behavior and legacy transport tests.

## Task 2 — Offload bounded pure CPU preflight work

Ownership: implementer for
`crates/prover/src/remote_prover/etna_host.rs`, the existing preparation helper
and minimal related test seams only.

- [x] Identify the actual synchronous KZG and packet-counting serialization
  calls and reproduce async scheduling/timeout obstruction with meaningful
  deterministic controls.
- [x] Offload both operations with bounded blocking work. Acquire capacity
  before spawning and retain its permit inside the closure until completion,
  including caller cancellation. Reuse existing infrastructure where its
  dependency direction allows; do not replace Engine's current guards.
- [x] Preserve the owned original request/result across the thread boundary;
  keep all byte/count/cryptographic checks and existing error classifications.
- [x] Verify a responsive async runtime, bounded queued/running CPU work,
  cancellation before/after spawn, eventual permit release and unchanged
  accepted/rejected preparation results. No performance claim from these tests.

## Task 3 — Check the existing Etna backend capability

Ownership: implementer for Gaiko2 readiness transport and
`bin/raiko2/src/server/ready.rs`; SGX server test-only changes if needed to
exercise its actual route/gate behavior.

- [x] Reproduce a healthy Shasta backend passing Etna readiness.
- [x] Add an Etna-only, non-proving capability probe using the existing route;
  require the expected idle 405/Allow response or bounded canonical busy
  response. Generic health behavior remains valid for legacy backends.
- [x] Verify wrong fork, missing route, malformed busy responses, unavailable
  service and healthy idle/busy Etna. Include the actual occupied MethodRouter
  fallback regression, not just a mocked 405 response.
- [x] Preserve request URL redaction, response bounds and timeouts. No new
  enclave endpoint, key read or image/registration migration.

## Final gates

- [x] Independently review the complete diff against the stacked base and fix
  or evidence-rebut material findings; have their originator recheck.
- [x] Independently verify the important retry, cancellation, capacity and
  wrong-fork failure paths. Maintain one compiler owner and no live operations.
- [x] Run appropriate focused/full SDK-free tests, relevant warnings-denied
  Clippy, formatting, diff/path hygiene and unchanged guest-provenance checks.
- [x] Publish and read back the stacked PR, with actual evidence and limits;
  keep #305's upstream pin hold and release conditions explicit.


## Completed three-task checkpoint

All three product changes are implemented. The implementation tests observed
semantic RED cases for 408 handling, synchronous CPU execution and wrong-fork
readiness before the fixes. A subsequent review found a Basic-auth corner case:
Reqwest moves URL userinfo to the Authorization header, so capability redirect
checks now compare against the built request's effective URL. The deterministic
regression confirms Basic auth and rejection of responses from a redirected
target.

The readiness check uses one bodyless GET, a five-second total deadline and a
4 KiB streamed-response bound. It recognizes idle 405/Allow: POST and the
existing canonical busy envelope. The existing MethodRouter can produce that
busy response for GET too. There is no new SGX health field or runtime API.
Legacy health probing and legacy transport retry behavior remain unchanged.

KZG and actual packet-counting serialization use a process-wide two-slot CPU
gate. Capacity is acquired before spawn and stays inside the blocking closure,
including when a caller drops while queued or running. The packet is returned
by ownership after counting, without allocating a second encoded copy. Existing
Engine validation/encoding guards are unchanged.

Independent final seven-package suite: **871 passed, 0 failed, 1 pre-existing
ignored generated-fixture test**. Counts: main 395, engine 35, pipeline 123,
prover 64, provider 39, runtime 148 and SGX runtime 67. All seven independently
added route/chunked-response/deadline/CPU controls passed, alongside the ten
focused implementation regressions. The ignored fixture requires separately
generated genuine data; it was not silently treated as a pass.

Command, with the existing shared target, two jobs, incremental compilation
disabled and a 16 MiB Rust thread stack:

```sh
cargo test --offline --locked --profile dev \
  -p raiko2 -p raiko2-engine -p raiko2-pipeline -p raiko2-prover \
  -p raiko2-provider -p raiko2-runtime -p raiko2-sgx-runtime \
  --no-default-features --features etna-host,chain-spec-json \
  --lib --bins --no-fail-fast
```

The final seven-package production Clippy passed with warnings denied, as did
formatting, diff and unchanged-provenance checks. A broader `--lib --tests`
Clippy attempt hit the pre-existing `missing_docs` lint in the RISC0-disabled
integration crate `crates/prover/tests/aggregation_adapter_risc0.rs:1`, unchanged
from the base. Full test-target Clippy is therefore not claimed as passing;
that unrelated file was not changed to broaden this batch. Guest fingerprints
remain current; no guest, SDK/image or proof build was performed here.

## Prioritized follow-up queue (2026-12-04)

Process one item at a time. Confirm the current source and review feedback,
record focused validation, and request review before advancing. A confirmed
correctness regression takes precedence over the optimization items below.
The three completed host changes above remain the first completed batch.

| Order | Priority | Task | Completion criterion / dependency |
| --- | --- | --- | --- |
| 1 | P0 | Fix the SGX runtime test module's `doc_markdown` CI failure. | Format `MethodRouter` as code and pass the actual SGX-runtime all-targets Clippy lane. No behavioral change. |
| 2 | P0 | Repair the inherited fixture-server link failure in the new stacked follow-up based on #305. | Preserve coverage of the native override and remote-lane decision without unnecessarily linking local RISC0 kernels into the SDK-light fixture test. Reproduce and pass the affected lane; do not merely remove the regression. A narrow CI/test dependency fix in the new child PR; do not modify or merge the parent as part of it. |
| 3 | P1 | Reject requests before body parsing when Etna is unconfigured. | Confirm route/middleware order and test that the disabled route does not parse a large or malformed Etna body; retain the enabled route's existing limits and API behavior. |
| 4 | P1 | Audit nested RPC retries and queue/prove timeout budgets. | First demonstrate actual retry multiplication or deadline consumption. State the latency policy before changing it; retain one absolute submission deadline and avoid an unnecessary new configuration surface. |
| 5 | P2 | Improve packet capacity and preflight memory accounting. | Measure retained/peak buffers and serialized-byte limits, then remove demonstrated waste without weakening admission or resource limits. Existing correctness checks remain mandatory. |
| 6 | P2 | Deduplicate ancestor-window work. | Identify actual repeated fetch/validation work, retain all anchor/Q linkage checks and keep the witness wire format stable. Reuse item 5 measurements where applicable. |
| 7 | P3 | Simplify diagnostic duplicate validation and consider local signature checking. | Keep diagnostics distinct from production acceptance. Add local signature checking only if it closes a demonstrated diagnostic gap rather than duplicating the verifier path. |

Status:

- [x] 1: SGX-runtime all-targets Clippy fix verified; included in this update.
- [x] 2: Fixture-link fix verified at `be43fc81`: actual CI linked and ran 479 tests.
- [x] 3: Disabled-route early rejection implemented and independently verified in #322.
- [ ] 4: Retry/deadline budget audit and justified fix, if needed.
- [ ] 5: Packet memory/capacity accounting.
- [ ] 6: Range-local ancestor normalization reuse implemented and qualified by native unit
  tests. Independent replay and guest artifact refresh are tracked in #325 and the
  [implementation plan](2026-12-06-etna-ancestor-window-dedup.md).
- [ ] 7: Diagnostic cleanup.

#320 merged into #305 at `acac2d949258c34ba454298e991034e21204ab95`.
The next queue item uses #322, child branch `codex/etna-fixture-followups`, based
on that exact parent head. The user requested a new stacked PR for continuing
the queue. Changes stay on the child; #305 is its base, not the destination main.

The parent remains unmerged into main and its current Etna pin stays fixed.
Etna ZK, FI, alternative ancestry modes, upstream pin integration, new SGX
measurement/registration and production hardening are separate staged work;
this queue does not add them to the host follow-up scope. Items 3–7 are ordered
follow-ups, not claims that the currently reviewed three-task batch already implements them.

## Validation of the first priority item

The review's `doc_markdown` finding was confirmed against the CI command and
fixed by adding backticks to the test module's `MethodRouter` documentation.
Focused self-review confirmed this changes only a comment. The exact
SGX-runtime all-targets lane passed locally (offline, locked, existing shared
target, two jobs, no guest rebuild):

```sh
cargo clippy --offline --locked -p raiko2-sgx-runtime --all-targets -- -D warnings
```

The later #322 fixture-link CI closure is recorded in the parent follow-up
plan; this earlier lint result alone did not establish it. The separate
RISC0-disabled prover integration-test lint limitation recorded above also
remains distinct from the now-passing SGX-runtime lane.


## Task 3 — Reject disabled Etna before body extraction

This next task stays on #322, based on #305. Keep the existing route and
`prover.submit` ACL/rate-limit check. Immediately after authorization, require
`enabled_etna()` before applying the Etna body limit or polling/deserializing
its JSON. Reuse the current HTTP 400 `unsupported_proof_type` error. An explicit
native-only override counts as disabled. Enabled Etna retains its current
2 MiB limit, schema, proof-type, network/profile and durable admission checks.

- [x] Reproduce disabled-route JSON/body consumption before the fix.
- [x] Move only the config guard; no new config, route or parser framework.
- [x] Verify absent config and route override reject malformed, over-limit and
  pending bodies without consuming them; retain authorization/rate-limit order.
- [x] Keep enabled-route negative tests on an enabled profile, checking their
  actual error codes rather than accepting any generic 400 response.
- [x] Independently review and verify focused HTTP behavior and SDK-free
  regressions. Publish the recorded update for a fresh external review.

No guest, dependency, backend, resource budget, image or live-service change.
The remaining retry/budget, packet memory, ancestor deduplication and diagnostic
items remain queued after this task.


### Task 3 validation checkpoint

The production change only moves the existing enablement guard after the
unchanged ACL/rate check and before limit application/JSON extraction. The
prior head `be43fc81` is this task's comparison base. No production factory,
engine, parser, config shape or proof logic changed.

Actual focused RED: both direct-handler tests failed with the old ordering.
Malformed disabled input returned `invalid_request`, oversized disabled input
returned 413 `request_too_large`, and a stalled body left the handler pending.
After the guard move both regressions passed, including a single-poll check
that the disabled handler completes without waiting on request body trailers.

Independent actual-router tests additionally verified zero consumed body
frames for absent config and a native-only override, including a stale retained
engine. Missing/incorrect ACL keys return 401, forbidden keys 403, an authorized
disabled request 400 `unsupported_proof_type`, and the next request 429 under
the existing per-key limit. None registers or attaches a task or writes a proof
artifact. The enabled malformed-body control does consume its frame and returns
`invalid_request`. Two pre-existing schema tests now use an enabled profile
and check specific errors, preventing disabled-route 400s from masking parser
coverage. Existing valid admission, 2 MiB cap and legacy controls also passed.

Final independent SDK-free seven-package suite: **875 passed, 0 failed,
1 existing ignored generated-fixture test** (399 main, 35 engine, 123 pipeline,
64 prover, 39 provider, 148 runtime, 67 SGX runtime). Same shared target,
two build jobs, incremental disabled, 16 MiB Rust stack, offline/locked/dev:

```sh
cargo test --offline --locked --profile dev \
  -p raiko2 -p raiko2-engine -p raiko2-pipeline -p raiko2-prover \
  -p raiko2-provider -p raiko2-runtime -p raiko2-sgx-runtime \
  --no-default-features --features etna-host,chain-spec-json \
  --lib --bins --no-fail-fast
```

Seven-package production Clippy with warnings denied, formatting and diff
checks passed. Independent source review found no material issue. The API
reference records the intentional disabled-request error precedence;
README and config examples retain their existing applicable enablement rules.
The earlier 479-test fixture CI result applies to `be43fc81`; this new source
update requires fresh CI and external review. #305's merge hold is unchanged.


Additional test-lint limit: a main-bin `--tests` Clippy run with warnings
denied reported 60 diagnostics. Eight introduced emptiness assertions in the
new/strengthened independent cases were corrected to equivalent typed-empty
comparisons. The re-run still reports **52 existing diagnostics**, each mapped
to an unchanged source line at `be43fc81` (including similar-name, underscore
binding, lock-across-await, long-test and emptiness-assertion lints). No unrelated
cleanup or lint suppression was added. This broader test-target command is
**not passing**, distinct from the passing production Clippy and behavioral
suite:

```sh
cargo clippy --offline --locked --profile dev -p raiko2 \
  --no-default-features --features etna-host --bin raiko2 --tests \
  -- -D warnings
```
