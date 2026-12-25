# Etna Per-block QC Verification Implementation Plan

> Superseded on 2026-12-25. The guest verifies only the commits that PROOF-6.2-17
> requires. See [required commits](../specs/2026-11-17-etna-shared-proving-design.md#required-commits-2026-12-25).

> **For agentic workers:** Use superpowers:subagent-driven-development for one
> implementation owner, independent adversarial review and independent behavior
> verification. Steps use checkbox syntax. Reuse the existing isolated worktree.

**Goal:** Prove actual per-block QC validity instead of inferring it from a later
committee's signature over the prefix.

**Architecture:** Keep the existing execution, witness, HTTP and upstream native
signature implementation. Verify each canonical embedded LastCommit against its
actual predecessor header and authenticated active committee. Existing standalone
required commits retain endpoint/change-point coverage, including the final block.
No additional client witness API should be necessary.

**Tech Stack:** Existing Rust guest-common/protocol-etna, shared native Comet
verifier, cached SDK-free test graph and captured native acceptance examples.

**Spec:** The user's 2026-12-04 instruction: every block's actual QC must verify
with strictly more than two-thirds voting power, without relying on committee
members honestly checking predecessor certificates. This instruction supersedes
the unresolved fewer-QC proof-goal assumption for Raiko2 acceptance.

## Global Constraints

- BASE `ede73d56fc3037bf62ee067b4a279e1b065a2043`, branch
  `codex/etna-per-block-qc`, stacked on #322; #305 upstream/main merge hold remains.
- Preserve the existing EVM/trie implementation, DA/anchor/FI/origin predicates,
  registered artifacts, dependency pins and request/statement schemas. No live
  services, image rebuild/publication, registration, deployment or merge.
- Reuse upstream `etna_core::comet::verify::verify_native_commit`; do not
  duplicate signature, threshold, signer-slot or signing-domain algorithms.
- Inputs are untrusted. Actual embedded certificates must match their exact
  predecessor; an independently valid detached QC cannot excuse an invalid
  embedded LastCommit. All covered blocks must have a verified QC.
- For the first block above an arbitrary starting parent p, verify the embedded
  QC(p) against authenticated parent header/active committee, because its flags
  affect miss accounting. For the first block of a generation, retain only the
  explicit existing origin+1/no-LastCommit exception.
- Use successor embedded LastCommit for covered interior blocks and the existing
  standalone terminal QC for h. Retain existing detached change-point checks;
  duplicate work at those few endpoints can be optimized separately.
- No flag or host-native bypass of the stronger guest predicate. Historical
  fewer-QC benchmark bytes remain immutable and must be labelled historical.
- Existing primary target and cached dependencies only. One Cargo/VM owner at
  once; keep at least 8 GiB free. Bounded offline commands, at most two jobs;
  do not build SDK/kernel/GPU or create another target. Python uses the existing
  managed environment. No credentials/private environment reads.
- New files and examples use portable paths, neutral labels and no personal
  absolute paths. Independent review and independent behavioral verification are
  required for this proof-correctness change before readiness claims.

## Review Focus

1. Middle certificates must actually be verified even after the terminal header
   and QC are correctly resealed; ancestry hashing alone must not pass them.
2. The first incoming parent QC and final outgoing QC must be covered exactly
   where needed; generation start is the only no-parent exception.
3. Active-set selection must be correct across H+2 and A-to-B-to-A transitions;
   a real signer under a different set/height/hash/domain is invalid.
4. Nil/Absent handling and voting-power threshold reuse native behavior; more
   than two-thirds means voting power, not signer count or >= two-thirds.
5. Existing genuine packets and HTTP/SGX callers must use the stronger common
   acceptance function; no optional wrapper can retain the old weaker behavior.

## Task 1 — Complete guest verification and regression coverage

**Ownership:** Implementer owns production Rust and closely related Rust tests
under `crates/guest-common/src/etna/` and, only if needed, narrow
`crates/protocol-etna/src/coverage.rs` / its tests. Root owns docs/plan and PR.
Independent tester owns separately added tests in an explicitly agreed new file.
Do not edit unrelated source or reset others' changes. No subagents from workers.

**Interfaces:** Existing `ConsensusWitness`, original canonical blocks,
`ParentConsensusWitness`, derived active/next schedule and standalone required
commits. Public request and statement layouts remain unchanged. Actual call chain
must enforce the checks in `verify_blob_range_statement_consensus`, which is used
by the full native/SGX acceptance relation.

- [x] First add a regression that changes an interior actual LastCommit signature
  to invalid bytes, correctly recomputes affected header/body identities and
  terminal QC, and requires full acceptance to reject. Observe semantic RED on
  the old code; the old intentionally passing malformed-signature test is a
  direct starting point, not sufficient merely to rename without observing RED.
- [x] Add focused controls for missing/under-quorum embedded commits, wrong
  height/BlockID/domain/member, committee change, first incoming parent QC,
  final standalone QC, singleton and generation start. Reuse existing valid
  deterministic signing fixtures; preserve outer validity when isolating inner
  certificate failures. Explain any case already covered by a relevant test.
- [x] Implement predecessor/committee binding and call the existing native QC
  verifier on every actual embedded LastCommit. Keep original standalone
  required-QC verification. Do not change the protocol's fewer-standalone helper
  into a second consensus implementation or fetch redundant detached QCs when
  the existing body already carries the actual certificate.
- [x] Run focused native tests, then relevant SDK-free package suites and
  production Clippy/fmt. Record exact commands, fail/passes and expected QC
  counts. Use the existing target and keep compile/VM lane ownership explicit.
- [x] Report exact changed files, root cause, observed RED/GREEN, genuine input
  compatibility assumptions and unresolved scope. No commit/push by worker.

## Task 2 — Independent verification, documentation and publication

**Ownership:** Root owns design/API/integration/benchmark caveats and publication;
reviewer independently reads entire patch; tester independently validates actual
behavior and captured packets using the same stronger common entrypoint.

- [x] Independently review actual complete diff and original user requirement;
  resolve every confirmed material finding and have its author recheck the fix.
- [x] Independently test valid singleton/multi-block/generation/committee-change
  and invalid embedded/final certificates, including resealed-suffix negatives.
  Replay available genuine 2/35/100-block captures with full native acceptance;
  report actual number of QCs/signatures now verified and any missing witness.
- [x] Update authoritative design and integration wording: per-block actual QC
  verification is required; fewer standalone certificates only saves duplicate
  witness data, not signature verification. Do not claim historical 6.94–13.39%
  measurements represent this stronger relation. Keep raw historical evidence.
- [x] Run scoped checks and complete independent gates. Check no side path
  weakens native/SGX enforcement, no schema/API/pin/artifact changes were added,
  and all added paths/names are portable. Report any unavailable guest rebuild
  honestly; do not assign old image/ELF identity to the new predicate.
- [ ] Commit and open a scoped stacked PR, read back exact head/body/base, keep
  draft until fresh CI/external review gates pass. Report native/source success
  separately from SGX image rollout or refreshed SP1 cost measurements.

## Verification record

Root implemented after the implementation agent was unavailable before making
source changes. Independent source review and independent behavioral verification
remain separate. The reviewer identified missing full predecessor part-set
binding during design inspection; the implementation and regression tests now
include it, and the reviewer rechecked the fix.

Qualified RED: six correctly resealed embedded-certificate controls returned
success on the old relation, failing their new rejection assertions. The first
GREEN exposed an old synthetic positive with exactly two of three equal-power
Commit votes; it now correctly expects quorum rejection. No production check
was relaxed to preserve that old expectation.

Checks run on the stronger source:

```sh
cargo test --locked --offline --profile dev -p raiko2-guest-common \
  -p raiko2-protocol-etna -p raiko2-stateless --no-default-features \
  --lib --tests -- --test-threads=2
cargo clippy --locked --offline -p raiko2-guest-common \
  -p raiko2-protocol-etna -p raiko2-stateless --no-default-features -- -D warnings
cargo fmt --all -- --check
```

The tests passed **418/418 across 19 suites**, production Clippy passed, and
formatting/diff/path/link checks passed. Commands reused the primary target,
two jobs, incremental disabled and offline dependencies; deep tests used a
16 MiB stack. No additional target, SDK, kernel, image or GPU build occurred.

`xtask-build-guest all --check` and a separate `sp1 --check` both report stale
source fingerprints (RISC0 and SP1 respectively), as expected after changing
shared guest-common source. This is an **unresolved artifact/release gate**,
not a passing check. Preserve both checks and existing artifacts. Do not claim
old SGX services, registered programs or the historical benchmark ELF enforce
this source correction. Artifact rebuild/alignment, deliberate SGX image
replacement and stronger-relation cost measurement remain follow-ups.

## Independent replay and software SGX evidence

Independent verifier built the current native example with:

```sh
cargo build --offline --locked --profile dev -p raiko2-sgx-runtime \
  --no-default-features --example verify_etna_request
cargo test --offline --locked --profile dev -p raiko2-sgx-runtime \
  --no-default-features --lib
```

The SDK-free native build took 7.23 seconds. Each archived packet was passed to
`verify_etna_request --request "$packet" --max-blocks 100 --l1-chain-id 32382
--inbox 0x3b5c873f4b22c96d835d0d15fd6d1b132a068c05` without witness changes.
All four returned the exact original bare landing digest:

| Packet | QC calls | Non-Absent signatures verified | Native result |
| --- | ---: | ---: | --- |
| Genuine 2 empty blocks | 3 | 12 | PASS |
| Genuine 35 blocks / 99 user tx | 36 | 144 | PASS |
| Genuine 100 empty blocks | 101 | 404 | PASS |
| Derived 2 blocks / terminal 3-of-4 | 3 | 11 | PASS |

Counts include the actual incoming QC(p), all covered interior actual QCs and
the terminal QC(h); these captures have no signing-set change. Existing detached
change-point certificates add duplicate-height calls in changing-set fixtures.
The terminal 2-of-4 variant rejects specifically for insufficient Commit power.
[Portable native readbacks and source/binary/input hashes](../../../experiments/etna-pos-workload/results/2026-12-04-per-block-qc/README.md)
retain this evidence separately from the old gas campaign.

The independent tester reran its four resealed certificate controls: **4/4 PASS**
(they are a subset of the 418 tests, not additional unique coverage). Software
SGX library tests passed **67**, failed **0**, with **1 pre-existing ignored**
generated-fixture test. No genuine enclave/image rollout or stronger-relation
zkVM workload measurement is implied. An initial command used an unavailable
`etna-host` feature on sgx-runtime and exited before compiling; the corrected
feature-free command above passed. No feature or dependency was added to fix it.

## Task 3 — SP1 workload after per-block QC (2026-12-05)

The author requested new workload measurements and explicitly deferred RISC0.
Reuse the existing four-mode diagnostic, fixed packets and primary SP1 target;
production artifact refresh and rollout remain separate. David's source-review
request for #323 was recorded while the PR stayed draft. CI prover failure was
an external HTTP503 dependency download; xtask failure was the documented stale
RISC0 source fingerprint. No failed check is waived here.

- [x] Freeze source df283618, the stronger common verifier, diagnostic inputs,
  compiler/SDK/runtime and one new experimental ELF; verify locked identities.
- [x] Run one excluded warmup plus two measured E/C/A/D quartets for each prior
  case (2empty,35/99tx,100empty,derivedterminal3of4), fixed before execution.
  Preserve original worker/driver budgets and at least8GiB free disk.
- [x] Independently audit all raw journals/counts/maps, hashes, warmup exclusion,
  actual embedded+standalone signature counts and ratio arithmetic. Check one
  independent positive replay and existing invalid-root/terminal-QC controls on
  the new ELF after releasing the exclusive VM lane.
- [x] Publish raw measurements/provenance and a new report, keeping old gas data
  historical. Distinguish within-ELF increments from cross-ELF compiler effects,
  PGU from adjusted instruction estimates and VM execute from proof generation.
- [ ] Publish the measurement update and track fresh-head readiness. Keep draft
  and existing artifact/deployment holds; no RISC0 work or live changes.

The [new measured report](../../research/2026-12-05-etna-per-block-qc-workload.md)
and [raw evidence](../../../experiments/etna-pos-workload/results/2026-12-05-per-block-qc-sp1/README.md)
record the separate stronger-relation campaign. RISC0 work remains deferred by
the author; neither the benchmark ELF nor these results waive production
artifact, SGX image or external review gates. Review was requested from David
while #323 remained draft, with the exact df283618 head read back.

## Mainline integration (2026-12-06)

The integration combines the per-block QC verifier and tests with the
[mainline Alethia Reth alignment](2026-12-03-etna-review-followup.md#mainline-alethia-alignment-2026-12-06),
including its decoder and Unzen header fixes. The reported native replays,
software SGX results and SP1 counters above retain their recorded source,
dependency and executable identities. The pre-QC Unzen guest identities in the
alignment notes describe the artifacts before this source merge. The combined
source requires a canonical rebuild and provenance check of both existing Unzen
guest inventories. The RISC0 deferral above applies to the Etna workload
experiment. The recorded SP1 counters describe only the experimental ELF.
