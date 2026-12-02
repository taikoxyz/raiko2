# Alethia production dependency alignment implementation plan

## Prepare the dependency upgrade

- [x] Update the direct Alethia, OP Reth, Alloy and Rust pins in `Cargo.toml`,
  `crates/guest-common/Cargo.toml` and `xtask/Cargo.toml`. Keep the root and guest lockfiles in
  place while resolving the new manifests with Cargo. Use `cargo metadata --locked` for the root
  and each guest manifest to confirm the resolved graph.
- [x] Update host and CI toolchains, including `Dockerfile`, `Dockerfile.cuda`, `Dockerfile.sgx`
  and `docker/sp1-toolchain/Dockerfile`. Preserve the existing zkVM compiler selection. Use fully
  populated Unzen headers in the affected stateless fixtures and retain the intended error
  assertions. Apply the Rust 1.99 lint adjustments in the pipeline, prover and runtime.

## Rebuild and verify

- [x] Rebuild the local SP1 toolchain image with `just build-sp1-toolchain-image` if the cached
  image predates the Rust update. The guest builder's image check compares the SP1 SDK tag.
  Run `just build-guest all` from the final source tree and check the generated outputs with
  `CARGO_PROFILE_RELEASE_OPT_LEVEL=1 cargo run --release --locked -p xtask-build-guest --bin xtask-build-guest -- all --check`.
- [x] Run the workspace format and Clippy checks and the foundation, pipeline, runtime and prover
  test lanes in `.github/workflows/ci.yml`. In the rebased Reth #280 at `8f560065`, verify
  `metered_paths_handle_length_operands_consistently`,
  `metered_paths_agree_on_wide_memory_length_charges`,
  `unzen_headers_require_canonical_fork_fields` and
  `osaka_rejects_blocks_above_the_encoded_size_limit` and the i686 lane. No separate local canonical-main matrix is claimed.
- [x] Replay the checked-in mainnet Unzen proposal 41455 fixture with candidate native,
  RISC0 and SP1. Compare `.public_values` with the immutable Atlas expected commitment.
  Run the saved main SP1 ELF with the same current launcher and input as an explicit
  per-fixture compatibility/control measurement. The fixture lives at
  `tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json`.
  See the [offline replay procedure](../../development.md#guestinput-replay) for fixture
  provenance and report arguments.
- [x] Derive both production stages' RISC0 image IDs and SP1 verification digests with
  `cargo run --locked -p xtask-build-guest --features digests --bin guest-digests`.
  Compare the base and candidate digests and record which proof stages need registration
  during a separate release. Record the guest-provenance result and replay evidence on the
  reviewed revision.

## Stack the guard change

The diagnostic integration may stack on this independently reviewed base while both remain
Draft. Final landing still requires upstream review and a canonical-main repin. A future
  Alethia repin and changes to the root workspace manifest affect both guest fingerprints.
  Refresh and verify the artifacts again at the guard revision. Use both standalone guest
  feature graphs to verify that production compiles without the guard.

[Design](../specs/2026-12-02-alethia-production-alignment-design.md)

## Execution record

The base implementation, locked metadata, real RISC0/SP1 exports, both freshness checks,
workspace Clippy, 622 ordinary-profile tests (one existing ignore), and 146 release-profile
tests passed. The release profile reused the matched SDK cache at optimization level 1.
Independent native, RISC0 and SP1 proposal replays match the pinned Atlas commitment. A saved
main SP1 bundle also matches this input under the same launcher; this is per-input evidence.
Both proposal and aggregation digest representations changed.

The exact commands, digest table and execution boundaries are recorded in
[the validation report](../../validation/2026-12-02-alethia-main-alignment.md). Related upstream
wide-operand/header/block-size tests passed in the rebased Reth #280 CI at `8f560065`, including
i686; no separate local canonical-main test matrix is claimed. SGX measurement/registration,
new verifier registration and deployment remain release work.

The guard-disabled core guest bundles were rebuilt separately. Source fingerprints and
actual compiled feature records exclude `unzen-guard` for both backends. Their execution
controls are tracked with the diagnostic PR, rather than treated as pricing calibration.
A shared-target compiled-root cache mismatch was detected before accepting the core skip;
the package was invalidated, a stale-core negative control failed, and only the subsequent
real exports/freshness checks were accepted. See the linked solution note.
