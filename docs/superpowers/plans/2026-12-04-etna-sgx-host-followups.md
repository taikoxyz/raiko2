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
- [ ] Publish and read back the stacked PR, with actual evidence and limits;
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

## Other TODOs outside this batch

These remain future work rather than unfinished parts of the three changes:

- [ ] Reconsider nested RPC retry depth and separate queue-wait/prove budgets
  with explicit latency policy; preserve current absolute submit deadline here.
- [ ] Improve packet capacity/preflight budget accounting and ancestor-window
  deduplication without silently changing the witness wire format.
- [ ] Reject Etna bodies before parsing when the route is unconfigured.
- [ ] Revisit the diagnostic example's duplicate validation and optional local
  SGX-signature checking as separate small improvements.

FI, alternative ancestry modes and Etna ZK entrypoints retain the parent plan's
explicit staging. Upstream Alethia integration, production SGX measurement and
registration/cutover are outside this host-only stacked PR.
