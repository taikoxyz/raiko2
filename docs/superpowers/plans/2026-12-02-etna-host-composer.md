# Etna conditional host composer implementation plan

> Execution: implementation owners work in the existing isolated Etna worktree; independent source review and behavioral verification follow the complete diff.

**Goal:** Given the existing caller-owned EtnaHostRequest and trusted operator sources/policy, fetch the witnesses and assemble the existing Raiko2EtnaRequest for exactly that conditional range.

**Spec:** docs/etna-client-integration.md; docs/superpowers/specs/2026-11-28-etna-proving-api-design.md. The caller explicitly authorizes arbitrary supported conditional ranges. No latest-checkpoint selection or landed-parent preflight gate belongs here.

**Base:** Raiko2 a2e00ffcc6328479289a5e2b4d27bb1cb135c24a; unchanged guest relation and Etna-core pin4864d39f.

## Invariants and scope

- Preserve exact p/h/Q, domain, expected digest and original ordered blobs. Blob contents must represent the entire requested range; never silently clip or change the range/Q.
- Proving can start at an unlanded p. Existing L1 land rules decide eligible retained origins/frontiers. Do not promise eventual landability or change guest/L1 validation.
- Reuse existing core projection, native codecs, committee/certificate rules, MPT, EVM replay, Provider execution collection and SGX framing. No BatchBuilder snapshot/live-tip/U gate or backward anchor-carrier discovery.
- Handle p==generation origin without fetching genesis Comet data; p>origin needs hash-open archived active/next sets. Parent-only committee anchors are not unused covered-history openings.
- Derive dynamic missing-validator key-to-seat targets in addition to the 258-word snapshot. Preserve required standalone certificates, LastCommit/miss checks, per-anchor FI/context, terminal/cuts and strict replay.
- Operator configuration owns RPC/beacon endpoints, trust/profile, staking/U, verifier CHILD address and resource limits. No request-supplied URLs, budgets, schema/profile, signer or host-approved flags.
- Keep new collection/schema dependencies host-only behind an etna-host feature. Guest sources/locks/artifacts, EVM/trie, Unzen paths and serving image are unchanged.
- First live PoC supports the existing trusted internal-devnet profile and Fulu recent beacon ring (8192 slots), plus direct Q. Unsupported history/profile and unavailable resources fail explicitly. Older historical-summary production remains deferred; existing guest history verification is unchanged.
- Reuse the primary ignored Cargo target with one coordinated Cargo lane; no RISC0/SP1/ELF/image rebuild.

## Interfaces and ownership

1. Provider owns typed read-only Comet/L1 resource methods and returns existing protocol-etna owned data. Pipeline prepares exact consensus/context/staking resources and uses the existing execution collector. Composer remains in prover to avoid a pipeline-to-prover cycle.
2. Provider history module exposes an EtnaHistorySource trait with a bounded BeaconHistoryProvider implementation. Request consists of chain ID, exact Q number/hash/raw header, sorted distinct covered raw anchor headers and L1HistoryLimits; result is the existing AnchoredL1Blocks. It runs verify_l1_history before returning.
3. Prover exposes prepare_etna_request(job, sources, policy, verifier_address) -> RaikoResult<Raiko2EtnaRequest>. The history seam is injectable for deterministic tests; normal CLI wiring uses the real Rust beacon provider. The existing H03 sender remains unchanged.

## Tasks

- [x] **H04: Conditional resource collection.** Add provider/etna Comet and exact-hash L1 adapters, pipeline resources and prover assembly. Use the existing pinned native codecs/types and narrow read-only transports. Importing the full client crates would force unrelated dependency repins and is excluded. Obtain Q origin/generation/config proofs; derive covered anchors and direct parent anchor; authenticate fallback preimages; collect exact original native bytes/required QCs and archived parent sets; derive all staking targets and reuse execution collection. Protect the Etna supplemental-proof path against number/hash mismatch without changing Shasta semantics.
- [x] **H05: Rust beacon witness producer.** Add provider/etna/history private fixed Fulu schema, bounded JSON SSZ hashing/branches/minimal helpers and network transport. Use existing serde_json/sha2 and compiled profile verifier. No Python runtime or new process. Verify state/body roots against fetched headers, retain skipped-slot checks, support dense/sparse recent anchors and direct-Q, and never allocate at declared SSZ maximum capacities.
- [x] **H06: Complete acceptance and integration.** Wire a bounded host-only example/entry point from compact caller input to the existing packet; run unit/failure cases and cold real-range native acceptance then existing SGX HTTP sender. Cover arbitrary subrange/unlanded-parent semantics, generation origin, changing anchors, dynamic staking targets, wrong identities/retention/timeouts/budgets, and preserve every guest check. Independently review the complete diff and verify actual behavior before commit/push to draft PR305. Record remaining main HTTP/async admission separately.

## Required checks

Observe targeted regression failures before implementation and passing results afterward. Run workspace formatting, focused host libraries/tests and warnings-denied library lint with SDKs disabled and feature-gated host collection enabled. Use captured public resources only for deterministic unit fixtures; cold end-to-end must fetch its actual witness resources rather than reuse a full packet. Independent review must inspect the original requirement and complete diff and recheck material fixes. No live chain transaction, deployment, registry push or cleanup.

## Rulings

- Arbitrary means any range accepted by the existing single-generation/fork/FI-disabled guest relation and available history within configured budgets. It does not disable soundness checks or make every origin landable.
- Full BeaconState schemas are absent from existing dependency pins. The host-only fixed-schema producer supplies untrusted witnesses, then the existing authoritative history verifier checks them; no new guest acceptance rule is introduced.
- The standalone compact composer and cold regression are this batch; the durable main HTTP/task API remains the next bounded task. No new queue architecture.

- Dependency ruling: the full pinned client HTTP crates require incompatible
  async-trait/Alloy/Alethia versions. Keep the existing dependency graph and use a
  narrow JSON-RPC transport over the existing core RawBlock/Commit serde+codec,
  L1HeaderView and fallback ABI. Preserve field/timestamp presence and test exact
  canonical bytes. No workspace/guest dependency versions are repinned.

- Resource-bound ruling: the old execution Provider buffered whole-range data
  before the new packet cap. Add an explicit Etna-only bounded HTTP transport
  constructor and metered/chunked execution collection; preserve existing normal
  constructors, shared parsing and Shasta behavior. Check oversized streamed L2
  responses before JSON and stop fetching when the aggregate budget is exhausted.

## Completed three-task checkpoint

H04-H06 are implemented and independently reviewed. The host preserves arbitrary
supported caller-owned conditional p/h/Q and original DA; it introduces no landed-
parent admission gate or new guest/EVM/trie relation. Two review findings were
fixed: seek fallback preimages at Q before an ancient origin read, and bound L2
responses plus chunk/meter execution acquisition before retaining a whole range.

Verification completed:

- Focused host libraries: 44 passing Etna tests (provider13, pipeline13, prover18).
- Independent public-API history integration: 13 passing tests, including two
  actual pre-Q anchors and the age-zero/reference-slot case. Full Fulu schema
  declarations were independently compared with the pinned consensus specs.
- Genuine signed-QC/MPT/execution MockSources: full composition and native
  acceptance pass for unlanded `(2,4]` and generation-origin `(0,1]`; blob and
  terminal-QC mutations reject. No landing-record lookup or Comet height-zero
  call occurs.
- Fresh real cold job `(18697,18797]`, Q8885: 100 blocks and 252 published
  transactions, 59,430,308-byte packet, full native and actual hardware-SGX
  success in84,713ms. Independent public-proof checking rejects11mutations.
  Diagnostic Q MPT proves checkpoint18654 and no parent18697 landing record;
  that diagnostic is not a host input/gate.
- Warnings-denied Clippy passes for all three changed production libraries and
  the example. Workspace formatting and diff checks pass. The focused library
  tests retain one pre-existing Shasta-test deprecation warning.

The old7650-range's current proof-retention failure is recorded separately;
the job was not rewritten. This new run does not prove arbitrary historical
resource availability or L1 acceptance. The disposable pre-#309 image must never
be registered/allowlisted. Preserve the review gates for fixed-runtime rebase,
new encrypted-mount bootstrap/image identity, attestation and L1 registration.

The next bounded task is mounting compact caller jobs in the existing main
HTTP/runtime lifecycle, not another composer or queue architecture. Historical-
summary witness production, normative SSZ reconciliation, FI and ZK/Merge/Lift
remain separately tracked. Pause after this three-task checkpoint.
