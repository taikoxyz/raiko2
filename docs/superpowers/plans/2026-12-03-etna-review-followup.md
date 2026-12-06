# Etna PR305 Review Follow-up Implementation Plan

> Latest dependency alignment and artifact identities: [2026-12-06 update](#mainline-alethia-alignment-2026-12-06). Earlier evidence is retained at its recorded source head.

## Current scope decision (2026-12-03)

Retain the existing [SSZ-only internal-devnet SGX profile](../../etna-client-integration.md#l1-ancestry-profile)
for PR #305. Defer parentHash/EIP-2935 compatibility and specification alignment
to the [post-305 TODO](#post-305-l1-ancestry-todo); do not implement them before
#305 merges. This supersedes earlier spec-gate language in this historical
ledger for the PoC scope, without claiming full normative witness conformance
or reviewer acceptance. Artifact/release CI and external approval remain
required. The ancestry-scope decision itself changed only documentation; the
later existing-Unzen artifact repair is recorded below.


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
- [x] Root inspect final scoped diff, commit and ordinary fast-forward publish to PR305; reply to each original review thread with exact-source tests/evidence and read back actions. Request renewed external review. Do not mark production release or merge ready while relevant unresolved findings, required checks or compatibility assumptions remain.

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


The six-fix batch was published at `bd2ac4064501d66b1215cd58522ff62c6674c27b`.
David confirmed all six fixes in round 13; the original inline threads were
resolved. Source review acceptance does not close the release/spec gates.

## Main synchronization and ready-state request

User request: synchronize main/fix conflicts, then remove Draft. This authorizes
ready-for-review status; it does not waive failed CI, the existing normative
SSZ/profile decision, external approval or the final merge checks.

Starting author head: `bd2ac4064501d66b1215cd58522ff62c6674c27b`.
Incoming main: `c2db759f4613ad488de339ab11677784daa39d69`, with merge base
`b24d4997364bcdeacdb49fcb82b3b5b85ef62fee`. The two incoming commits are:

- #311, `80ed73d69db1d6f05a4d93824002367b70ba0a65`: gaiko2 provider pin
  `42f7509980a5d0b1b0fe8971fe96dbb424e13911` for Unzen derivation parity.
- #313, `c2db759f4613ad488de339ab11677784daa39d69`: RISC0 SDK/guest 3.1.0,
  binfmt 3.0.6, platform 2.2.3 and circuits 4.1.0, upstream receipt compatibility
  tests, refreshed main-branch RISC0 artifacts and workflow changes.

The automatic no-commit merge had **zero text conflicts**. This is a main sync,
not a manual conflict rewrite. Etna pins and the six reviewed fixes remain
intact. No package identity in the merged locks is absent from both parents;
the SP1 guest lock is unchanged. All three manifest metadata checks passed
without changing the locks:

```sh
cargo metadata --offline --locked --format-version 1 \
  --filter-platform x86_64-unknown-linux-gnu --manifest-path Cargo.toml
cargo metadata --offline --locked --format-version 1 \
  --filter-platform x86_64-unknown-linux-gnu --manifest-path guests/risc0/Cargo.toml
cargo metadata --offline --locked --format-version 1 \
  --filter-platform x86_64-unknown-linux-gnu --manifest-path guests/sp1/Cargo.toml
```

The two RISC0 ELFs, ten SP1 ELF/VK files and both provenance JSON files are
byte-identical to incoming main. **Inherited artifact bytes are not refreshed
provenance for the merged Etna dependency graph.** No local guest/ELF, SDK or
image build was performed. The artifact-provenance CI gate remains required;
its current failure cannot be bypassed by removing Draft.

Independent source review compared the result with both parents and found no
material source or semantic merge issue. The independent final merged-tree
native suite passed all **790 tests** (394 main, 35 engine, 123 pipeline,
51 prover, 39 provider, 148 runtime), with zero failed/ignored. The implementer
also ran the same suite, warnings-denied six-package production Clippy and
formatting successfully. The commands and shared-target limits are the same
as those recorded above; no guest/SDK backend was enabled.

The independently compiled SDK-free xtask guard binary passed **66 tests**.
The compilation/test entrypoint, using the same shared target and resource
limits, was:

```sh
cargo test --offline --locked --profile dev --manifest-path xtask/Cargo.toml \
  --no-default-features --features image-release,tee-provider-release
```

Its first invocation exposed a test-environment interaction: the inherited
build-only `CARGO_TARGET_DIR` redirects a temporary checkout fixture's default
target directory. Rerunning that exact binary with build-only environment
variables removed passed all 66, with no source modification or second target.
This guard suite is not `build-guest all --check`; merged-tree artifact
provenance remains a separate CI gate. An existing cached artifact checker
compiled from a different checkout was not used as evidence for this tree.

Running host/SGX services, registration and chain state are outside this
synchronization and remain untouched. Removing Draft is explicitly requested;
external approval and all actual merge gates remain required.


## Post-305 L1 ancestry TODO

Start only after #305 merges. The current PoC keeps SSZ-only historical
ancestry and direct-Q identity checks; none of the items below is implemented
or required as an additional feature before this PoC PR merges.

Release condition agreed in review: before any registration beyond the internal
devnet, either implement PROOF-6.2-34/34a or amend the normative spec to define
SSZ beacon-history links with conformance vectors. This remains a release
condition, not merely an optional compatibility enhancement.

- [ ] Add parentHash-chain and EIP-2935 history-link witness modes alongside
  SSZ, retaining SSZ as the default. Reuse existing raw-header and MPT
  verification primitives and return the same authenticated L1-header set.
- [ ] Extend host witness production and the owned backend witness schema;
  keep every anchor bound to the same caller-selected Q and preserve compact
  caller API semantics where possible.
- [ ] Cover disconnected/mismatched headers, EIP-2935 address/codeHash/slot and
  8191-window boundaries, mixed EL links, resource budgets and unchanged SSZ
  rejection behavior. Arbitrary three-way mixing and automatic cost selection
  are not required for the first compatibility increment.
- [ ] Reconcile normative PROOF-6.2-34/34a and related resource budgets with the
  supported witness profiles, including explicit SSZ permission and conformance
  vectors. Do not treat implementing EL modes alone as upstream approval of SSZ.
- [ ] Independently review and verify the added modes; plan any changed guest
  artifacts, SGX measurement/image and registration before deployment.

This is a recorded author scope decision, not a statement that the current
normative spec has changed or that external review threads are resolved.


## Basic logic and SGX delivery; existing Unzen artifact compatibility

Author direction: keep #305 focused on basic Etna acceptance and the SGX
pipeline. Etna zkVM entrypoints, backend integration, aggregation and performance
work belong to a subsequent PR. The existing RISC0/SP1 bin inventories contain
only the maintained Shasta/Unzen programs and diagnostic labs, not Etna programs.

Independent source audits confirmed that a feature gate alone cannot preserve
main's Unzen guest provenance: those programs still compile the changed shared
Alethia/Reth/Alloy graph and shared local sources. Fingerprints also cover root
manifests, toolchain, locks and builder code. Retaining two execution dependency
graphs would be a larger architectural change and is not selected.

The selected repair is to rebuild and verify the **existing Unzen artifacts**
on the final shared source graph, while adding no Etna ZK entrypoint. This is
legacy compatibility work, not delivery of an Etna ZK proving backend. Use the
existing toolchain images/backend targets; do not fabricate provenance, waive
checks or claim native execution is a zkVM execution/proof.

- [x] Synchronize main #319 at `673f014cf34cb1507d4649127c2f6681e6dd2748`;
  preserve its measured-input pins while selecting Rust 1.99 with a registry-
  verified immutable builder digest. Resolve only the actual SGX Dockerfile
  conflict and preserve the original acceptance logic.
- [x] Refresh existing RISC0/SP1 ELF/VK artifacts through the canonical builder
  and run `build-guest all --check` on the exact candidate source closure.
  Retain the existing artifact inventory and record all identities/fingerprints.
- [x] Run a bounded real zkVM execution comparison against the same complete
  Unzen fixture where the cached executor supports it. Compare the appropriate
  common transition commitment, accounting for backend signature/public-input
  domains. Record execute, full proof and real SGX registration separately.
- [x] Independently review and verify the final delta, run relevant native,
  xtask/pin/format/lint checks, and record exact evidence and remaining limits.
- [ ] Obtain renewed external approval and required CI on the published head
  before the merge decision. Deployment and genuine proof release checks retain
  their separately documented scope.

Initial disk headroom is approximately 18 GiB. Keep an 8 GiB reserve and run
backends sequentially with bounded concurrency and deadlines. No new duplicate
target, GPU/full-proof workload, new toolchain image, running service change,
registry publication, registration or chain transaction is included.

### Etna ZK follow-up

Start in a subsequent PR after the basic-logic/SGX delivery:

- [ ] Define and implement Etna RISC0/SP1 guest entrypoints and host/backend
  integration using the retained common acceptance relation.
- [ ] Build and identify those Etna ELF/VK/image artifacts, measure execution
  cost, generate and verify genuine ZK proofs, and define their release and
  verifier/registration cutover independently of the current SGX PoC.


### Artifact repair evidence

This user-authorized repair supersedes the earlier batch's no-ELF-refresh hold
for existing Unzen programs only. No Etna ZK entrypoint was added.

Main parent is `673f014cf34cb1507d4649127c2f6681e6dd2748`; author parent is
`89cec9940ee8eb2d45f88834157e20fd7ed80d36`. The sole conflict was Dockerfile.sgx.
The resolved Rust 1.99.0 builder uses official OCI index
`sha256:114c7a4425406451c2866b6aafe69fe29b1b298832db1277d411ac73c82d04d6`
(linux/amd64 child `sha256:b36c246742b4d323472588f789601be34eb4af053255e2af53969078ee8dcec7`).
Main's Gramine digest, snapshot repositories and Intel version pins are retained.

The correct-worktree canonical builder ran SP1 then RISC0 using the existing
backend targets/toolchain images, offline and without pulls. Guest containers
used frozen tracked source, two CPUs/jobs and 7 GiB memory; a disk guard retained
at least 9 GiB. Missing exact public cache entries were copied from existing
host caches, with no new dependency downloads. Host launcher optimization did
not override the guest recipes. Existing cross compilers 1.96.0-dev (SP1 6.8.1)
and 1.97.0-dev (RISC0) completed their normal recipes successfully.

```sh
xtask-build-guest sp1 --force
xtask-build-guest risc0 --force
xtask-build-guest all --check
```

The launcher was compiled from this worktree and used the shared existing target;
a binary compiled from another checkout was not used to check provenance.
SP1 refresh took 172.39 s, RISC0 97.20 s. Both generated manifests now pass the
canonical check, independently repeated. All twelve artifact SHA-256 values
match the manifests, and the inventory remains two RISC0 ELFs and five existing
SP1 ELF/VK pairs. The diagnostic lab programs are retained; there is no Etna bin.

| Backend | Source fingerprint |
| --- | --- |
| SP1 | `cb3de322acf7f846c1802640e290a0a6c828b5618ecefe0853658c4729320493` |
| RISC0 | `3aad79876ec9a8f4e447b83e4b0c483b5731b090664c727f60d580761eff5c0c` |

| Existing Unzen program | Identity kind | New identity |
| --- | --- | --- |
| RISC0 proposal | Image ID, binfmt 3.0.6 | `b5b87ae9fc4f448b44eaeadf73fd236a44ffcff89af042e1f9f84db394d6013a` |
| RISC0 aggregation | Image ID, binfmt 3.0.6 | `67b080361508cb116878f38a80fb17392a1560459a898aecb55369ee2de8572a` |
| SP1 proposal | `vk_bn254` / SDK `bytes32()` | `0x00d5b501fa9ea5bff5241c9b7b5c9825b458c21106a7a21d3e957e513e50f3fd` |
| SP1 aggregation | `vk_bn254` / SDK `bytes32()` | `0x00da6d42a0514318e72ca56021cc3a694440f33dc8332b07e36bac30c430dfa7` |

The SP1 rows above are the BN254 field representations. The distinct raw
`HashableKey::hash_bytes()` identities used by the registration records are:

| Existing Unzen program | `vk_hash_bytes` |
| --- | --- |
| SP1 proposal | `0x6ada80fd27a96ffd2483936f35c9825b22c610881a9e88747d2afca23e50f3fd` |
| SP1 aggregation | `0x6d36a1501450c6396594ac041cc3a694220799ee20ccac1f46d758614430dfa7` |

Do not interchange `vk_bn254`, `vk_hash_bytes`, or the SHA-256 of the serialized
VK file. Both SDK representations were independently recomputed from the fresh
VKs. Artifact file hashes remain in the generated provenance manifests.

### Real SP1 execution comparison

Used the unchanged maintained mainnet proposal 41455 fixture (SHA-256
`20c76ab78f7bde77612f28d82f734912247ee905fd682de0568d9013053cc575`):
192 post-Unzen blocks, 192 anchors and seven user transactions. The fresh SP1
proposal ELF SHA-256 is
`caf756365cf2b52adadb49c22573021e6864ccc92789fc8ccf8477dc893815f2`.

The initial cached CPU-prover CLI attempt timed out after 120 s during proving
node initialization without producing a journal. It is not a failed guest
semantic test. A scratch runner then linked the existing SDK 6.8.1 libraries
and used its real `LightProver` executor, avoiding full prover initialization.
It ran in an isolated read-only/no-network container with two CPUs, 8 GiB memory
and an external deadline; no mock execution or proof generation was used.

The real VM completed in **5.194 s** and committed exactly
`0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`,
matching the independently derived four-word Unzen journal from the same carry.
Its backend-neutral transition hash is
`0x667e2b1fda60c84aba24ec0fc5303730bbe856f52de4c05d240429e3007be35d`.
This compares the legacy Unzen relation; it does not compare an Etna SGX
five-word signer wrapper with a ZK journal.

One first-block state-root bit flip completed in 1.371 s without committing a
success journal. The required 32-byte journal/equality check rejected it. With
`calculate_gas(false)`, this SDK returns a default report, including zero
counters/default status even for that rejected input; do not call it an SDK
error/panic or treat its counters as measured zero cost. VM journals and the
normal acceptance check provide the stated positive/negative evidence. No
prover gas/cycle benchmark, full ZK proof, RISC0 VM execution or new hardware
SGX replay is claimed by this test.

Independent native regression passed 790 tests, and the SDK-free xtask guard
suite passed 67 in a clean runtime environment. The known build-only
`CARGO_TARGET_DIR` temporary-fixture interaction was excluded by running the
same current-built test binary without that variable, without a source change.
These checks do not authorize a deployment. Production image measurement,
registration/cutover and genuine proof verification remain governed by the
[release boundary and plan](../../etna-client-integration.md#production-release-boundary).


Final independent checks also passed production six-package Clippy with
warnings denied, SDK-free xtask all-target Clippy, formatting and staged/unstaged
diff checks. The additional changed-xtask lint command was:

```sh
cargo clippy --offline --locked --profile dev -p xtask \
  --no-default-features --features image-release,tee-provider-release \
  --all-targets -- -D warnings
```

The final complete-diff reviewer rechecked source, all twelve artifact hashes
against both manifests and staged Git blobs, and the execution/release wording;
no material finding remained in this source-repair scope.


The whole PR's shared Alethia bump also includes #269's 32-bit RISC0 Unzen
zk-gas adapter fix. Rebuilding that backend does not by itself validate its
changed execution behavior; RISC0 execution/proof and targeted wide-operand
regressions remain release work. The SP1 comparison above covers its own target,
not the RISC0-only adapter. This preserves the release review's behavior-change
qualification while keeping Etna ZK entrypoints deferred.


## Validation alignment and remaining work (2026-12-04)

The author clarified that updating ZK alignment means recording the completed
verification, not changing the upstream Alethia pin. PR #305 stays on its current
Etna dependency revision while upstream integration proceeds. Follow-up work
will use a stacked PR based on this author branch, without rushing #305 into main.

| Item | Status and boundary |
| --- | --- |
| Existing Unzen artifact/source alignment | Complete: canonical rebuild, both provenance checks current, all 12 artifact hashes verified; reviewer independently reproduced them byte-for-byte in round 16. |
| SP1/native SGX-path transition alignment | Complete for the exact 192-block fixture: fresh SP1 real VM journal matches the same carry/domain and prior native SGX-path replay; invalid state-root control cannot commit a success journal. This is not new hardware SGX replay or a full proof. |
| Artifact IDs and both SP1 VK encodings | Recorded above, including distinct field and raw hash representations. |
| Fixture-server compile fix | Two test-helper `S: PipelineSpec + 'static` bounds now match Engine. Actual E0310 RED reproduced; the same offline check passes. No Engine/runtime behavior change. |
| Fixture runtime CI | Must pass on the published follow-up head; the local run type-checked this feature but did not execute its runtime suite. |
| Alethia upstream integration | Waiting: current pin `9ecf843d` is on the Etna branch, not main. No repin or upstream merge is performed in this record update. |
| Deployment/release work | RISC0 real execution/proof qualification, a new pinned SGX image/MRE and registration/cutover remain deployment-time conditions per round 16, not new merge blockers for this internal-devnet PoC scope. |

Compile command (shared existing target, locked/offline/dev profile, two jobs):

```sh
cargo check --offline --locked --profile dev -p raiko2 \
  --no-default-features --features etna-host,fixture-server \
  --bin raiko2 --tests
```

It reproduced all three E0310 diagnostics before the two-line fix and completed
in 8.09 s afterward. `fixture-server` itself enables local prover dependencies;
this was a compile check, not a linked test run or a new guest/proof build.
Formatting and canonical `all --check` passed; the helper-only change leaves
guest fingerprints and artifacts unchanged.

## R17 fixture-server linkage follow-up (2026-12-04)

- [x] Confirm current #305 head `acac2d949258c34ba454298e991034e21204ab95`
  already includes merged #320's three host changes and comment lint fix.
- [x] Read the real failed `rust-test-xtask` job at that exact head. The
  fixture-server step fails to link eight `risc0_circuit_*_cpu_*` symbols with
  `RISC0_SKIP_BUILD_KERNELS=1`.
- [x] Extract the existing Etna-pair routing decision into a small pure helper
  used by the production factory; avoid duplicate test-only selection rules.
- [x] Retain the native override regression without calling production
  `AppState::new` from the bin test. A designated Etna pair with Etna disabled
  must still not fall through into an Unzen pipeline.
- [x] Validate file-only Etna, override, missing config, wrong pair and legacy
  boundaries, including feature gating; independently review and verify.
- [x] Publish the child PR and require the actual fixture-server CI step to
  link and execute successfully before calling the link failure resolved.

The cause is link reachability from a test to the production local-prover
builder, not actual RISC0 proving at runtime. Do not build the omitted CPU
kernels, drop/cfg-disable the regression, change dependency pins, or refresh
guest/image artifacts to work around this test dependency.

This follow-up used `codex/etna-fixture-followups` stacked on #305's author
branch before the [mainline repin](#mainline-alethia-alignment-2026-12-06).
The remaining ordered host TODOs stay in the SGX host follow-up plan. This
repair does not implement those queued optimizations or the staged ZK/FI work.

### R17 implementation and local checks

The real factory now consumes `pair_pipeline_selection` directly. Its three
outcomes preserve the old behavior: legacy routing, a designated Etna pair
with its prover disabled (reserved; no Unzen fallback), and active Etna SGX
with the original profile. The retained
`etna_review_native_override_disables_the_remote_lane` test is synchronous
and checks this production decision rather than constructing `AppState`.
It also checks each individual pair mismatch and missing Etna configuration.
No new test exclusion, workflow change or kernel build was introduced.

The final independent seven-package SDK-free run passed **871 tests,
0 failures, 1 existing ignored generated-fixture test**. Counts are 395 main,
35 engine, 123 pipeline, 64 prover, 39 provider, 148 runtime and 67 SGX runtime.
This rerun covers the final selector and the test-fixture correction below;
it supersedes the initial pre-correction implementation run.

```sh
cargo test --offline --locked --profile dev \
  -p raiko2 -p raiko2-engine -p raiko2-pipeline -p raiko2-prover \
  -p raiko2-provider -p raiko2-runtime -p raiko2-sgx-runtime \
  --no-default-features --features etna-host,chain-spec-json \
  --lib --bins --no-fail-fast
```

The cached fixture-server check with omitted RISC0 kernels also passed:

```sh
cargo check --offline --locked --profile dev -p raiko2 \
  --no-default-features --features etna-host,fixture-server \
  --bin raiko2 --tests
```

This is type checking, not default-feature executable linkage. The old
failure is evidenced by the actual exact-parent CI run
[47252982152](https://github.com/taikoxyz/raiko2/actions/runs/47252982152).
Full local SDK codegen/link would require uncached SDK libraries; it is not
performed to preserve disk/cache scope. At that local checkpoint the child
PR's real fixture-server CI link and runtime tests still required verification;
the later CI result
below closes this gate for the recorded head.

Additional no-Etna compatibility checks passed:

```sh
cargo check --offline --locked --profile dev -p raiko2 \
  --no-default-features --bin raiko2 --tests
cargo clippy --offline --locked --profile dev -p raiko2 \
  --no-default-features --bin raiko2 -- -D warnings
```

The initial helper attempted to import a feature-gated config type, caught as
E0432 in the no-Etna check. The final helper avoids that import and represents
the disabled Etna reservation explicitly; the active variant and factory arm
share the `etna-host` gate. Both feature configurations now type-check.

Independent parallel regression also caught an inherited test-fixture race:
the unavailable-backend test released its temporary TCP port before probing,
so another parallel mock could reuse it. The observed failure was an unexpected
redirect response; no individual peer was recorded. The initial full run was
870 passed / 1 failed / 1 ignored, and isolated success alone was not accepted
as a fix. The test now retains the listener until the probe finishes and closes
accepted connections without HTTP responses, then aborts and joins the task.
All original transport-error and userinfo/endpoint redaction assertions remain.
The final parallel rerun above passed. Production transport is unchanged.

Independent complete-diff review found no remaining material source issue.
Formatting and diff checks passed. No new target, SDK/guest codegen, dependency
pin, lockfile, image, registration or live-service operation is included.
#322 initially remained a draft pending the linked fixture-server CI gate;
the recorded run below subsequently passed.


### R17 CI closure

At head `be43fc813f2dc12c1e01df5365b870282c906a05`, all required PR CI
passed. The real `rust-test-xtask` fixture-server step linked and ran
**479 passed, 0 failed**, verified from the
[actual job log](https://github.com/taikoxyz/raiko2/actions/runs/47270685590/job/144832537538).
The external reviewer independently reproduced the same no-kernel command
and 479 passing tests, found no issue, and verified that a disabled-pair
legacy-fallback mutant fails the retained regression. This closes the R17
fixture-link TODO at that exact head. Later source changes require their own
checks and do not inherit this CI result automatically.

## Mainline Alethia alignment (2026-12-06)

Alethia [#248](https://github.com/taikoxyz/alethia-reth/pull/248) is merged at
`91ab570a28abc2f4ca8df3d3528ea56b176332de`. Source commits `977ebac0` and
`6031051a` update #305 to that reviewed mainline revision. This clears the
upstream-integration hold. Fresh-head CI and external review still gate merge;
the deployment and registration requirements below remain release requirements.

### Source and compatibility

- Updated the direct Alethia pins in the workspace, guest-common and xtask,
  with Cargo-resolved workspace, SP1 and RISC0 lockfiles. The unrelated Alethia
  lineage brought in by the separately pinned Taiko client protocol is retained.
- Replaced the removed `alethia_reth_primitives::EtnaExtraData` wrapper with
  `etna_core::extra_data::ExtraData`. The exact 29-byte layout, fee byte of 100,
  full generation equality and big-endian uint48 anchor extraction remain
  enforced. The complete header still commits every miss-bitmap bit.
- Added zero generation/anchor coverage; existing max uint48, malformed-length,
  fee and generation rejection cases remain. No EVM/trie, FI, QC coverage or
  external API redesign is included.
- Independent testing found that the existing transaction-root rejection fixture
  omitted Unzen's zero blob-gas fields and empty requests hash. Upstream now
  checks these first. The fixture supplies the canonical fields and still
  requires exactly `BodyTransactionRootDiff`; production checks were unchanged.

### Native and SGX verification

All commands below used Rust 1.99.0 and the existing shared target, with offline,
locked resolution and two build jobs. No second target directory was created.

| Check | Result |
| --- | --- |
| `cargo test --offline --locked --release -j2 -p raiko2-protocol-etna` | 169 passed |
| `cargo check --offline --locked --release -j2 -p raiko2-protocol-etna -p raiko2-guest-common -p raiko2-stateless --no-default-features` | Passed |
| `cargo test --offline --locked --release -j2 -p raiko2-guest-common -p raiko2-stateless -p raiko2-sgx-runtime --all-targets` | 311 passed, one explicitly ignored HTTP case |
| Exact ignored generated-fixture SGX HTTP test | One passed; 100-block fixture, software test signer |
| Captured devnet ranges `(7650,7652]` and `(7650,7750]` | Both accepted with their original client digests |
| Seven captured semantic mutations and a 99-block budget for the 100-block request | All rejected for the expected reason |
| `cargo clippy --offline --locked --release -j2 -p raiko2-protocol-etna -p raiko2-guest-common -p raiko2-stateless --lib -- -D warnings` | Passed |
| `cargo clippy --offline --locked --release -j2 -p raiko2-sgx-runtime --all-targets -- -D warnings` | Passed |
| Formatting and complete-diff whitespace checks | Passed |

The captured ranges have no user transactions. The synthetic HTTP test performs
real local EVM/MPT/QC validation with a software signer. Neither establishes a
new hardware measurement, production image compatibility or live L1 landing.

### Existing Unzen artifacts

The new source closure correctly failed the canonical stale-provenance checks
before refresh. Both existing backend inventories were genuinely rebuilt and
their manifests regenerated by `xtask_build_guest::run`: SP1 then RISC0, with
the existing offline toolchain images, Cargo/compiler caches and backend
targets. No SDK/kernel/toolchain-image rebuild was needed. An explicit-root
launcher reused the cached, byte-unchanged canonical builder library; it never
used a cached CLI's checkout-specific `repo_root()`. Independent review checked
all 653 frozen tracked build inputs against `6031051a`.

Guest containers used read-only frozen source, no network, two CPUs/jobs and
7 GiB memory, with an 8 GiB disk reserve. The first attempts exposed only
container/cache file-permission issues; the completed export used the required
file-access capabilities and preserved the compiler recipes. Host launcher
cache-miss builds were interrupted in favor of library reuse. After the cached
SP1 compilation, its successful build/export invocation took 46.50 s; RISC0
refresh took 52.65 s. These are build times, not proving latency.

Canonical `all --check` passes for both backends. All twelve artifact SHA-256
values match the manifests; the inventory remains two RISC0 programs and five
SP1 ELF/VK pairs, without an Etna ZK entrypoint. The new source fingerprints are:

| Backend | Source fingerprint |
| --- | --- |
| SP1 | `248c263459e5c4abed37a978d6a74153e3e0a2b2ec54e770bdc321ca16f03291` |
| RISC0 | `e24f41718b494774c650aa629650b4fecc7ccffb631ee9528ff60ff7ef21ed46` |

| Existing Unzen program | Identity | Value |
| --- | --- | --- |
| RISC0 proposal | Image ID | `80178857c4a07e1cefd1c65e4ad0291f483d4a59a98defa016306f7b0233e02b` |
| RISC0 aggregation | Image ID | `fcaaaa2f159ee663d5eb5ff8ec565b6c9cd8ed2978b8f57924ba0d58cb30037a` |
| SP1 proposal | `vk_bn254` | `0x00f32eafdb49ed6b70958932f6d8e1205832532830afce355a25efdf5a00933b` |
| SP1 proposal | `vk_hash_bytes` | `0x799757ed527b5adc12b1265e6d8e12054192994142bf38d5344bdfbe5a00933b` |
| SP1 aggregation | `vk_bn254` | `0x005053e4635eaf5d5df63ca5c6ccbebb55bd60e017cb5545c14b7443efbabb59` |
| SP1 aggregation | `vk_hash_bytes` | `0x2829f23157abd7573ec794b86ccbebb52deb07005f2d55170296e8876fbabb59` |

The fresh SP1 proposal ELF has SHA-256
`80969125a20b5765b952faf695a7d890d3e638ebb2bb5d798f61d5323868f98b`.
Real SDK 6.8.1 `LightProver` CPU execution of the unchanged 192-block mainnet
proposal 41455 fixture completed in 5.276 s and returned exactly
`0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`.
An independent checker recomputed that four-word Unzen journal from the supplied
carry; its backend-neutral transition hash remains
`0x667e2b1fda60c84aba24ec0fc5303730bbe856f52de4c05d240429e3007be35d`.
The first-block state-root bit-flip control returned no journal in 1.381 s and
fails the exact-journal acceptance check. Gas profiling was disabled, so the
SDK's default zero counters/status are not measurements or evidence of success.
No full proof, RISC0 VM replay, fresh SGX image/registration or deployment is
claimed. The two SP1 key encodings above remain distinct identities.

### Remaining gates

- Fresh-head CI and external approval are still required. The integrated #322
  selector fix addresses the fixture-server link failure at `acac2d94`. The
  [479-test CI result](#r17-ci-closure) applies to `be43fc81`.
- An additional guest-common all-target test-lint run found two existing
  `cloned_ref_to_slice_refs` warnings at `crates/guest-common/src/lib.rs:1701` and `:1721`; that file
  is unchanged from the original PR head. The selected CI lint scopes above pass.
- The existing devnet service and registered SGX identity were not changed.
  New images require measurement, registration and cutover checks. FI, Etna ZK
  integration, the wider ancestry profile and the other recorded follow-ups keep
  their existing scope and priority.
- #322's [Etna workload measurements](../../research/2026-12-04-etna-pos-workload.md)
  apply to the frozen experiment ELF and source checkpoint recorded there.
  The campaign exercised one required terminal QC per sample and measured SP1
  VM execution. The mainline repin has no new workload measurements.

## Combined fixture and per-block QC integration (2026-12-06)

PR #322 was squash-merged into this author branch at
`8966ae5ea96c97625bfc352b12bfecd5e5af7848`. Source checkpoint
`63b3563344a1a3acacdeff047e58a36273951175` also incorporates #323 and reconciles
that actual base. Its source tree equals the tested `4602cfbb` tree.
The canonical Alethia mainline pin, decoder checks and Unzen header fixture
from the earlier December 6 update remain unchanged.

The acceptance relation now verifies every actual embedded predecessor QC,
including the incoming QC for a non-origin starting parent. It binds the
predecessor header, authenticated active committee, deployment domain and
strictly greater than two-thirds Commit voting power. Covered predecessor
part-sets are recomputed from their original canonical bodies. The explicit
origin-first exception and standalone terminal/change certificates remain.
No witness schema, ABI, EVM/trie implementation or caller API changes are added.

### Combined-source verification

Independent source review passed for both integration stages. Independent
release-mode, offline, locked tests of protocol-etna, guest-common, stateless
and SGX runtime on the combined source passed 488 tests. The separately enabled
100-block generated software SGX HTTP test also passed. Freshly built native
replay accepted the genuine 2-, 35- and 100-block packets and the derived
3-of-4 sample with their expected digests. The derived 2-of-4 sample, seven
retained semantic mutations, wrong Inbox and over-budget controls all reject.
The 35-block packet contains 99 user transactions; the other two genuine
packets contain no user transactions. These are local validation results,
not a fresh hardware deployment or live landing.

The source controls also reject resealed invalid intermediate signatures,
wrong-domain signatures, exactly two-thirds voting power, signed wrong
part-set hash/count, and invalid incoming parent signatures. A detached valid
QC cannot replace an invalid actual embedded QC. All 31 experiment driver
tests pass; both historical campaigns retain matching evidence checksums.
Their measured workloads apply only to their frozen source and experiment ELF,
not to a new performance run of this combined mainline-pinned source.

### Canonical existing-guest refresh

The pre-refresh provenance check rejected the changed source fingerprint.
The unchanged canonical builder then rebuilt the existing SP1 and RISC0
Unzen inventories from a frozen tracked-source snapshot of `4602cfbb`, whose
complete tree matches `63b35633`. Existing offline toolchains, shared backend
targets and compiler caches were reused, with an 8 GiB disk reserve. SP1 took
85.78 s and RISC0 took 50.65 s; these are build times, not proof latency.
Both `all --check` statuses are current and all twelve artifact SHA-256 values
match the generated manifests. No Etna zkVM entrypoint/backend was introduced.

| Backend | Combined source fingerprint |
| --- | --- |
| SP1 | `94839542d9c262804f0503f1b428145a3b1aa2ee24023b0a784893c2e7f54f82` |
| RISC0 | `d27bc00a518689fb93f0b3d0cd809d62cff46b947551139d9f9b5af25ebc98da` |

| Program | Identity | Value |
| --- | --- | --- |
| RISC0 proposal | Image ID | `90cc3c862755b26ba7529f62d2fe75c91182e42e0f7e00f5a9c4e8a9b35ced96` |
| RISC0 aggregation | Image ID | `fcaaaa2f159ee663d5eb5ff8ec565b6c9cd8ed2978b8f57924ba0d58cb30037a` |
| SP1 proposal | `vk_bn254` | `0x00588c2c404915218097aaf5da4ad261fdf02dd95249a35ddbdd7bb09bf58f9a` |
| SP1 proposal | `vk_hash_bytes` | `0x2c4616201245486012f55ebb24ad261f6f816eca49268d7737baf7611bf58f9a` |
| SP1 aggregation | `vk_bn254` | `0x005053e4635eaf5d5df63ca5c6ccbebb55bd60e017cb5545c14b7443efbabb59` |
| SP1 aggregation | `vk_hash_bytes` | `0x2829f23157abd7573ec794b86ccbebb52deb07005f2d55170296e8876fbabb59` |

The current SP1 proposal ELF SHA-256 is
`b724a8cedc88d6bf014ebe79a275ffd8429d81bdb87ae7dfbc1d9eb6363561d6`.
Real SDK 6.8.1 CPU execution over the maintained 192-block mainnet Unzen
fixture took 6.423 s and returned exactly
`0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`.
The unchanged carry independently derives that journal and transition
`0x667e2b1fda60c84aba24ec0fc5303730bbe856f52de4c05d240429e3007be35d`.
A one-bit first-block state-root mutation returned no journal in 2.015 s.
The SDK's default zero status is not an acceptance signal; the mandatory exact
journal check rejects that result. Profiling was disabled. No full ZK proof,
RISC0 VM execution, gas measurement or hardware SGX refresh is claimed.

### Merge and release boundaries

Final exact-head CI and code-owner approval still gate the main merge. The
fixture routing fix is now integrated; its actual linked CI result must be
read at the final head. A single historical benchmark source checksum received
an exact-path AND exact-digest exception to the existing CI rule; default rules
and other values/paths are unchanged. No scanner was invoked locally.
Image measurement, registration, cutover, FI, Etna ZK integration and other
recorded follow-ups remain separate from source merge readiness.
