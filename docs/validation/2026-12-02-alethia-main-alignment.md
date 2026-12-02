# Canonical Alethia dependency upgrade verification

The direct Alethia dependencies now use canonical main `516bcb98c79ea79443882db698964263e0a81dd5` (1.5.1), replacing `59e06d04`. This adopts OP Reth 2.7, Alloy 2.5 and Rust 1.99 while retaining ordinary Unzen metering. It includes the 32-bit wide-operand fix (#269) and canonical Unzen header checks (#273). No guard collector or pricing feature is enabled.

## Fixed input and execution

The saved mainnet proposal 41455 contains 192 blocks, 12556056–12556247. Its JSON is `tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json`, SHA-256 `20c76ab78f7bde77612f28d82f734912247ee905fd682de0568d9013053cc575`. The expected public commitment is `0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`, independently pinned by the existing Atlas fixture.

| Run | Result | Workload |
| --- | --- | --- |
| Candidate native | Expected commitment matched | Native validation; no PGU measurement |
| Candidate RISC0 3.1.0 | Expected commitment and derived image ID matched | 2,038,760,559 user cycles; 2,487,222,272 padded; 2,372 segments |
| Candidate SP1 6.8.1, local CPU | Expected commitment matched; exit 0 | 2,105,188,187 prover gas; 2,232,612,252 instructions |
| Saved Raiko main `c2db759f` SP1 bundle, same current launcher/input | Expected commitment matched; exit 0 | 2,106,378,680 prover gas; 2,234,416,811 instructions |

The SP1 counter is the SDK 6.8.1 `prover_gas` metric. The candidate differs from the saved main bundle by −1,190,493 PGU (−0.05652%) on this input. This establishes successful replay and saved-input compatibility for this proposal. It is not a general schema compatibility statement, pricing calibration, application holdout, proof-generation result or proving-capacity certification. RISC0 cycles and SP1 PGU are separate units.

## Guest programs and registration digests

Both backend families were genuinely rebuilt, including proposal, aggregation and packaged lab programs. Both source/artifact freshness checks pass. The same `guest-digests` implementation independently derived the baseline and candidate summaries. All six digest representations changed, including both aggregation programs; source changes cannot be treated as preserving verifier identifiers. Aggregation adapters were unit-tested; no aggregation proof was generated.

| Backend / stage / representation | Saved main `c2db759f` | Candidate `516bcb98` |
| --- | --- | --- |
| risc0 / aggregation / image_id | `0x5fee817e954089c6123ff7356f448031fd5d28628463bfba09d3572951d48efa` | `0xe792c313e7ce3a3d2115bd532838d54b38f3081010bc871adfc9a3d3c919aa72` |
| risc0 / proposal / image_id | `0xbdef9b67c00d367ba001fc32a2f6a24bd6d500ff865307bd8be843d51e3b19b9` | `0x9ca6c26fb0d755e736e9ece5318fc73b441347459261faed01534048432d138c` |
| sp1 / aggregation / vk_bn254 | `0x0071ddf506df20dbdca08715774787e8736d01b20f40165be5097af5ce45300f` | `0x00758d3aedcaaa13c72efe694eb6990c029f85d37b9a4ae92091113361fdbf71` |
| sp1 / aggregation / vk_hash_bytes | `0x38eefa8337c836f71410e2ae74787e871b680d903d00596f4a12f5eb4e45300f` | `0x3ac69d7672aa84f165dfcd296b6990c014fc2e9b6e692ba44122226661fdbf71` |
| sp1 / proposal / vk_bn254 | `0x00c97a2da9129fdef9b18fae12db4aea5fb02dd90fa5a8999bee3b945d6c9aca` | `0x00e4918f1a33027ae4d19f79f96e1e41cb62cdf43f55de143cd27807ebc49cd4` |
| sp1 / proposal / vk_hash_bytes | `0x64bd16d444a7f7be3631f5c22db4aea57d816ec83e96a26637dc77285d6c9aca` | `0x7248c78d0cc09eb91a33ef3f16e1e41c5b166fa17d57785079a4f00f6bc49cd4` |

## Reproduction

Run from the intended checkout. Rebuild the local SP1 toolchain image when changing the
host Rust pin; the image cache probe checks the SDK tag. With shared Cargo targets, follow the [compiled-root cache note](../solutions/performance-issues/cargo-worktree-root.md) before relying on a freshness skip.

```sh
just build-guest all
CARGO_PROFILE_RELEASE_OPT_LEVEL=1 cargo run --release --locked -p xtask-build-guest --bin xtask-build-guest -- all --check
CARGO_PROFILE_RELEASE_OPT_LEVEL=1 cargo build --release --locked \
  -p guest-launcher -p xtask-build-guest --features xtask-build-guest/digests \
  --bin guest-launcher --bin guest-digests
validation_target="${CARGO_TARGET_DIR:-target}"
validation_dir=$(mktemp -d)
fixture=tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json
RAIKO2_GUEST_ELF_DIR="$PWD/crates/guests/elf" \
  "$validation_target/release/guest-launcher" --stage proposal --input "$fixture" \
  --proof-type sp1 --mode execute --sp1-prover local --json-out "$validation_dir/sp1.json"
"$validation_target/release/guest-digests" --guest-elf-dir "$PWD/crates/guests/elf" \
  --output "$validation_dir/digests.json"
```

Use `--proof-type risc0 --mode execute` for the RISC0 run, and `--proof-type native --mode prove --output <mock-output>` for native validation. The measured VM runs used separate transient CPU scopes with 2 CPUs and a 14 GiB memory limit. Wall time is an observation, not an acceptance gate.

## Additional validation and release boundary

- `cargo clippy --workspace -- -D warnings` passed at Rust 1.99 with the lock fixed.
- Foundation: 270 passed, one existing ignore. Provider/pipeline/preflight: 131 passed. Queue/runtime: 187 passed. Engine without local backends: 34 passed. These lanes used the ordinary test profile.
- Prover plus released-receipt and aggregation-adapter tests: 90 passed. Guest launcher: 22 passed. Build-tool unit tests: 34 passed. These used `cargo test --release`, `CARGO_PROFILE_RELEASE_OPT_LEVEL=1`, and the warm release SDK cache.
- All tests used `--locked --offline`; formatting, locked metadata and independent source/behavior review passed.

No fork, fee, limit, image publication, on-chain registration or deployment was performed. A later release must register the changed verifier identifiers and coordinate stored proposal subproofs with their aggregation program. Local SGX source compiles in the workspace check, but the rebuilt enclave measurement and its eventual registration are outside this verification. The externally pinned Gaiko provider is unchanged.
