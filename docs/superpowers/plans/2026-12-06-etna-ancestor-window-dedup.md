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

- [x] Independently review Task 1 and verify native/SGX semantics, call-count evidence and genuine 2/35/100-block plus rejection-control digests. Fix demonstrated in-scope findings and have raiser recheck.
- [x] Demonstrate stale provenance before canonical rebuild, then regenerate both existing Unzen inventories using the shared caches. Check all hashes/identities and real fresh SP1 Unzen positive/negative execution as before. No full SDK/kernel rebuild or Etna zkVM guest target.
- [ ] Record exact validation and limitations, complete whole-branch independent review, check path hygiene and baseline/main drift, and publish a scoped PR against main closing #325. Link it from #324 and read back all GitHub mutations. Request external review; no merge is requested in this task.


## Validation record

Source checkpoint: `fcf41be3d9625b5a968bf9b2a8b329c2e7039b2b`.
Independent source/spec and code-quality review found no material finding.
The source/API, dependency pins, witness formats, stateless/EVM/trie and Unzen
execution paths remain unchanged outside the private Etna normalization path.

- RED reached the expected two-block statement digest and then failed with
  three normalization hashes where one was expected. GREEN returns the same
  digest with one hash. Three consecutive 256-header windows normalize with
  256, 0 and 0 hash calls. These count the actual canonical-header constructor;
  deserialization and explicit parent-link hashes remain separate work.
- `cargo test --release --offline --locked -j2 --no-default-features` for
  protocol-etna, guest-common, stateless and SGX runtime passed 325 library
  tests. Independent `--all-targets` passed 494, with the single fixture-gated
  HTTP test subsequently enabled and passed separately. Production Clippy with
  warnings denied, formatting and complete-diff whitespace checks passed.
- The explicit 100-block software SGX HTTP test produced a byte-identical
  request to baseline: 21,969,545 bytes, SHA-256
  `e71207e9cc657457e792a73bea00a518d5c007b1d36294479abf1a25f6d8620b`.
- The freshly built native example matched baseline exit status, stdout and
  stderr on 14 original genuine/policy/DA/Q cases plus 14 independently
  authored window cases. Genuine 2/35/100-block and derived 3-of-4 digests
  remain unchanged. The 35-block input contains 99 user transactions.
  Valid two-header suffixes, shortening/re-expansion, 257-header windows and
  forged cached metadata remain accepted. Singleton, compact, empty,
  parent-root mutation, gap/order/duplicate and changed same-height full
  headers preserve their original specific rejection. The malformed oldest
  header of a 257-entry window is still validated and rejected.
- Existing Unzen SP1 and RISC0 artifacts were canonically rebuilt from a frozen
  tracked-source snapshot of the source checkpoint using the unchanged
  `xtask_build_guest::run` library with an explicit root. Existing offline
  toolchain images, backend targets and Cargo/compiler caches were reused;
  no SDK/kernel or toolchain-image rebuild was performed. SP1 took 88.03 s and
  RISC0 44.61 s. An 8 GiB disk reserve was maintained. Both `all --check`
  statuses are current and all twelve artifact hashes match their manifests.
- The fresh SP1 proposal ELF, SHA-256
  `e7e3c3d2c02aef2ff84a6a43244412d6d4493be5c33437fb32dc42d48f95109f`,
  executed the maintained 192-block mainnet Unzen fixture with SDK 6.8.1 CPU
  execution in 5.230 s. Its journal is independently recomputed from the carry:
  `0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`.
  A first-block one-bit state-root mutation returned an empty journal in 1.360 s.
  The SDK default status zero is not acceptance; the exact journal is mandatory.

| Backend | Current source fingerprint |
| --- | --- |
| SP1 | `eec8407b557a400aa5a67fc44c952fdfc15e48c6482037b11b4f013e9ed477a6` |
| RISC0 | `08b2d78dbab0b005aa1049af025502146e7f2c617a9d453bab8d3f0af893ea39` |

| Existing program | Identity | Value |
| --- | --- | --- |
| RISC0 proposal | Image ID | `974c06db112c46dcf364365bb7ce9f9392ccfb552c7a069c9063b0c7c4aa4af4` |
| RISC0 aggregation | Image ID | `fcaaaa2f159ee663d5eb5ff8ec565b6c9cd8ed2978b8f57924ba0d58cb30037a` |
| SP1 proposal | `vk_bn254` | `0x00760384598d28f119bb114c1703ed12691fb4b95da4593d820ca1ac71912c79` |
| SP1 proposal | `vk_hash_bytes` | `0x3b01c22c634a3c4637622982703ed12648fda5ca769164f60419435871912c79` |
| SP1 aggregation | `vk_bn254` | `0x005053e4635eaf5d5df63ca5c6ccbebb55bd60e017cb5545c14b7443efbabb59` |
| SP1 aggregation | `vk_hash_bytes` | `0x2829f23157abd7573ec794b86ccbebb52deb07005f2d55170296e8876fbabb59` |

No packet-size, total zkVM cost, proof-generation throughput, RISC0 VM replay,
new Etna zkVM entrypoint, hardware attestation, deployment or registration
result is claimed. Artifact identities are release inputs; source merge does
not perform a runtime cutover. PR publication and final external review are
tracked in #325, with the remaining queue consolidated in #324.
