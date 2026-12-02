# Etna fixed-runtime SGX validation

The user deferred compact main HTTP/task integration and authorized local SGX
image validation. Continue the existing Etna worktree and reuse build caches.
No registry publication, chain transaction, registration, cluster deployment or
GitHub merge belongs to this batch.

## Frozen inputs and rules

- Etna baseline: c4232680b04770fcb508c5ca6ac69a43cdbedccd, PR305 draft.
- Upstream integration: b24d4997, containing #309's fixed encrypted-mount key
  handling and blob-candidate checks. The later gaiko2/RISC0 SDK upgrades are
  outside this SGX-only batch. Preserve both parents' intended behavior and
  resolve all three lockfiles with Cargo metadata, without guest compilation.
- Preserve exact caller p/h/Q, DA, native/guest acceptance and operator limits.
  No new EVM/trie, consensus, queue or HTTP architecture.
- Test the same genuine `(18697,18797]`, Q8885 packet: 100 blocks,252 user
  transactions, digest843b6e33f448913dce06af2a201258a642dc06c6df71e9fe24ef4c0b3ae88cfb.
- Use a fresh application instance in immutable `TEE_SECRET_DIR`, never migrate
  the old pre-#309 key state. The local enclave signer is disposable, not the
  protected Taiko release signer. Never print or inspect secret-key contents.
- Use the canonical SGX Dockerfile and documented local Compose path, existing
  BuildKit cache and distinct loopback port/container names. Preserve existing
  services and their state. Do not compile ZK SDKs/ELFs or create another Cargo
  target directory.

## Three tasks

- [x] **G01 — Integrate the fixed runtime.** Merge the exact upstream checkpoint
  into the existing development branch without rewriting reviewed history.
  Preserve early Tee-path validation, no-follow/regular-file key I/O and all
  upstream regressions alongside Etna's CLI/env/budget behavior. Independently
  review the merge result against both parents, run focused SGX/stateless/Etna
  checks and commit the coherent integration before freezing an image archive.
- [ ] **G02 — Build and bootstrap the isolated local image.** Build one non-EDMM
  SGX variant from the clean frozen commit, capture immutable image/OCI revision
  and public measurement metadata. Bootstrap a new instance in the enclave and
  start TEE/Etna with a 100-block budget on a separate loopback port. Read back
  image/mode/config/device/mount/health state. No old instance-state reuse.
- [ ] **G03 — Verify actual acceptance and persistence.** Submit the frozen real
  packet, independently recover and verify its signature/domain/instance and
  image/quote binding, and reject mutated public responses. Restart the new
  service and confirm instance/signature persistence without re-bootstrap.
  Exercise invalid Tee directory configuration without reading keys. Record
  exact checks and distinguish quote consistency from complete Intel DCAP/TCB
  trust and actual L1 verifier acceptance. Update PR305's evidence and progress;
  keep it draft and pause after this batch.

## Completion boundary

A build or health response alone does not complete G03. Source integration,
independent review, actual enclave verification/signing, new image identity and
restart evidence must agree. If complete DCAP verification is unavailable, name
that limitation rather than claiming attestation trust. Registration and Inbox
landing remain separate authorized work.

## G01 source checkpoint

The exact upstream merge resolves all six conflicts and preserves existing
package versions and sources. Cargo metadata resolved the three locks offline;
only already-pinned libc/Alethia dependency edges were added. Incoming prebuilt
ZK artifacts are exactly upstream, not regenerated for the Etna graph and not
claimed Etna-ready.

Focused tests pass390/390 (guest-common184, pipeline106, SGX runtime64,
stateless36); an independent run passes all64runtime cases, including the fixed
Tee paths and seven filesystem guards. Production SGX/stateless/pipeline Clippy,
formatting and diff checks pass. The optional actual100-block native HTTP test
and fresh hardware signing remain the next verification stage. Independent
whole-merge review found no material issue. No guest SDK/ELF compilation occurred.
