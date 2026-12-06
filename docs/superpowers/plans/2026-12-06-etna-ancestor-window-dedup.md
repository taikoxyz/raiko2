# Etna Ancestor Window Deduplication Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans. Steps use checkbox syntax for tracking.

**Goal:** Avoid hashing identical overlapping ancestor headers repeatedly within one Etna range while preserving existing acceptance and witness format.

**Architecture:** Keep a private bounded range-local normalization cache in guest-common, pass canonical headers to the existing stateless path, and populate the next cache only after successful verification. No new provider fetch/cache path is needed.

**Tech Stack:** Rust 1.99, existing Alloy headers, existing stateless verification and canonical SP1/RISC0 builder.

**Spec:** `docs/superpowers/specs/2026-12-06-etna-ancestor-window-dedup-design.md`; approved host queue item 6; GitHub #324/#325.

## Global Constraints

- Reuse the existing isolated worktree and primary shared target; no duplicate target or SDK/kernel build. Preserve an 8 GiB disk reserve; no cleanup of unrelated data.
- No public API, witness/JSON/bincode format, dependency, stateless/EVM/trie or Unzen path changes.
- Reuse a hash only for equality of complete full headers; lookup from full-header fields, never host metadata. Compact/missing headers remain invalid. Equal height alone is insufficient.
- Preserve every current parent/state-root, chain/order, BLOCKHASH, anchor/Q, DA/QC and resource check; preserve existing short/suffix window semantics.
- Cache state is range-local and retains at most 256 headers; no globals or shared/cross-request cache.
- No packet-size/deserialization-hash or full-proof performance claim. Refresh generated artifacts canonically, never by hand. No deployment, registration or live service changes.
- You are not alone in the codebase: preserve unrelated edits. Root owns GitHub publication; no force push or branch deletion.

## Review Focus

- Same-height differing full header must not reuse a hash; forged metadata must remain irrelevant.
- Genesis, singleton, full-window roll and valid truncated/suffix windows preserve validation behavior.
- Cache advancement happens only after successful block execution and expected commitment comparison.
- A later malformed/missing/reordered/disconnected window cannot be hidden by cache reuse.
- Genuine request digests, state roots and current Unzen behavior stay unchanged despite regenerated artifact identities.

### Task 1: Implement and qualify range-local normalization reuse

**Files:** modify `crates/guest-common/src/etna/execution.rs`; create private `crates/guest-common/src/etna/execution/ancestor_window.rs` if helpful; extend `crates/guest-common/src/etna/tests/execution.rs`; update the checked-in host queue and this plan. Keep unrelated files unchanged.

**Interfaces:** consume borrowed per-block `EtnaBlockExecutionWitness` full headers and already verified current execution header/hash; produce the same canonical `Vec<WitnessHeader>` consumed by `validate_block_with_witness_resources`. Keep cache/helper types private and avoid stateless API changes. Expose a private/test-only hash observation seam only as needed for deterministic call counts.

- [x] Read the source/spec and baseline log. Add deterministic overlap/rolling tests that count actual canonicalization hash computations, plus adversarial full-header substitution and metadata cases. Observe the optimization assertion fail against the old relation/uncached path before implementing.
- [x] Implement bounded private reuse based on full-header equality. Rehash nonmatching full headers; retain existing errors and stateless checks. Advance using successfully verified data only.
- [x] Cover genesis/short/suffix windows and 256-header rolling histories; cached metadata forgery, same-height changes in any relevant header field, compact headers, missing/duplicate/reordered/disconnected windows, and independent range invocations. Compare old normalization semantics with the new normalized outputs/errors where practical.
- [x] Run the focused existing multi-crate release/offline/locked feature graph and new tests; run targeted production Clippy and formatting. Update queue progress without claiming wire-size savings or new proof throughput. Self-review the complete diff and commit coherent source/doc changes. No push.

The uncached two-block native replay reached the expected digest and failed the normalization
hash-count assertion with three calls. With reuse it reached the same digest with one call
per invocation. The rolling test counted 256 hashes for the first window and zero for each
of the next two, and compared every normalized header with uncached construction. Coverage
also includes a 257-header supplied window, a short suffix, and re-expansion after older
headers leave the cache.

Release unit tests ran offline and locked for `raiko2-guest-common`, `raiko2-protocol-etna`,
`raiko2-sgx-runtime`, and `raiko2-stateless`, with 325 passes and one existing SGX test that
requires a generated request ignored. Production-library Clippy for the same packages passed
with warnings denied, as did workspace formatting and the diff check.

### Task 2: Refresh compatibility artifacts, independently verify and publish

**Files:** canonical generated outputs only under `crates/guests/elf`, validation notes in this plan, and issue/PR metadata.

**Interfaces:** use the exact committed source tree from Task 1. Reuse cached unchanged canonical builder with explicit source root and existing offline backend toolchains/cache volumes. Root owns source snapshot, canonical export and GitHub publication; tester/reviewer independently qualify the actual complete diff and behavior.

- [ ] Independently review Task 1 and verify native/SGX semantics, call-count evidence and genuine 2/35/100-block plus rejection-control digests. Fix demonstrated in-scope findings and have raiser recheck.
- [ ] Demonstrate stale provenance before canonical rebuild, then regenerate both existing Unzen inventories using the shared caches. Check all hashes/identities and real fresh SP1 Unzen positive/negative execution as before. No full SDK/kernel rebuild or Etna zkVM guest target.
- [ ] Record exact validation and limitations, complete whole-branch independent review, check path hygiene and baseline/main drift, and publish a scoped PR against main closing #325. Link it from #324 and read back all GitHub mutations. Request external review; no merge is requested in this task.
