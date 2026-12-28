# Development Guide

This guide covers local development, fixture-backed API testing, guest builds, and benchmarking.
API request and response contracts live in [API.md](API.md), and the canonical config shape lives in
[`config.example.toml`](../config.example.toml).

See also:

- [Docs index](README.md)
- [README](../README.md) for the project overview
- [Operations guide](operations.md) for runtime and deployment workflows

## Local Workflow

The example config enables a combined production route set. Before running locally, edit the copy
to set `enabled = true` only for the desired proof-type tables and fill every setting, credential,
and endpoint required by those enabled backends.

```bash
cp config.example.toml config.toml
$EDITOR config.toml
cargo run -r -p raiko2 -- --config config.toml
```

Dev-profile builds (`cargo build`, `cargo test`, `cargo clippy`) are tuned for compile speed:
`opt-level = 0` with line-table-only debug info. Always use `--release` (unchanged settings) when
runtime performance matters, such as serving real proving traffic or benchmarking.

Recommended checks before opening a PR:

```bash
cargo fmt --all
cargo clippy --workspace -- -D warnings
cargo test -p raiko2-primitives -p raiko2-primitives-shasta -p raiko2-protocol -p raiko2-protocol-shasta
cargo test -p raiko2-provider -p raiko2-pipeline -p preflight
cargo test -p raiko2-queue -p raiko2-runtime
```

## Alethia Reth Integration Workflow

Raiko2 consumes [taikoxyz/alethia-reth](https://github.com/taikoxyz/alethia-reth) from upstream
`main`. The Cargo manifests pin reviewed `main` commits with explicit `rev` values, and the lockfiles
record the exact resolved source used by workspace and guest builds.

Development rules:

- Land every alethia-reth change required by raiko2 on alethia-reth `main` before updating raiko2.
- Point raiko2 alethia-reth Cargo dependencies at explicit `rev` pins from `origin/main`.
- Update raiko2 manifests and lockfiles together when adopting a new alethia-reth `main` commit.
- Rebuild guest ELFs with the normal `xtask`/`just` entrypoints when guest-facing dependencies change.

Do not keep raiko2-required alethia-reth fixes only in stale local branches, one-off PR branches, or
raiko2 workaround layers. Do not route guest or no-std fixes through reth `test-utils` features or
dev-only APIs.

RISC0 guest `getrandom` configuration belongs in the guest build path managed by `xtask`. Do not add a
second Cargo config source for `getrandom_backend`.

## Fixture-Backed API Testing

For manual HTTP testing without external RPC dependencies, run the fixture server:

```bash
cargo run -p raiko2 --features fixture-server -- fixture-server --host 127.0.0.1 --port 8087
```

This fixture-backed server is intended for:

- API upgrade smoke tests that only need stable request/response behavior
- local validation of `/v4/proof/proposal` and `/v4/tasks/{id}` wiring
- development without live L1/L2 RPC or a real prover backend

Do not use it as evidence for:

- preflight correctness
- remote prover integration
- end-to-end proposal regression on a real network window

Submit an asynchronous v4 request:

```bash
curl -X POST http://127.0.0.1:8087/v4/proof/proposal \
  -H 'content-type: application/json' \
  -d '{
    "proof_type": "sp1",
    "aggregate": false,
    "proposals": [{
      "proposal_id": 3,
      "last_anchor_block_number": 0,
      "l1_inclusion_block_number": 1,
      "l2_block_number_start": 3,
      "l2_block_number_end": 3
    }]
  }'
```

Query the resulting task:

```bash
curl http://127.0.0.1:8087/v4/tasks/<task_id>
```

The fixture engine returns deterministic task and proof data without live RPC or prover
dependencies.

## CUDA SDK Smoke

Use this manual check after preparing a GPU machine or changing a zkVM SDK. The tiny fixtures
exercise **SDK execution, local CUDA proof generation and strict local verification only**. They do
not validate full Taiko proposals, Taiko aggregation, outer Plonk/Groth16 wrapping, production
throughput, memory sizing, multi-GPU scheduling or remote-service recovery.

The [fixture README](../tests/fixtures/cuda-sdk-smoke/README.md) records the programs, exact expected
journals and upstream provenance. The SP1 case reuses the small opcode-lab ELF; RISC0 uses an upstream
loop program. Neither needs L1/L2 RPC, proving-network credentials or a running raiko2 service.

First validate both fixed inputs on the CPU (no CUDA feature required):

```bash
cargo run -r -p guest-launcher -- --stage sdk-smoke --proof-type sp1 --mode execute
cargo run -r -p guest-launcher -- --stage sdk-smoke --proof-type risc0 --mode execute
```

An execute success is a CPU fixture precheck, not a generated proof or a GPU pass.

On a CUDA development host with the supported NVIDIA driver, CUDA toolkit and SDK runtime
requirements described in [GPU operations](operations.md#nvidia-gpu-proving), run:

```bash
cargo run -r -p guest-launcher --features cuda -- \
  --stage sdk-smoke --proof-type sp1 --mode prove
cargo run -r -p guest-launcher --features cuda -- \
  --stage sdk-smoke --proof-type risc0 --mode prove
```

SP1 uses its pinned `sp1-gpu-server` on device 0; RISC0 uses the first visible CUDA device. Run the
checks separately. The SP1 server binary must be installed at the location/version required by its
SDK. A CUDA image built from a revision containing this smoke stage includes that binary, the
launcher and the fixtures, so it can run the same checks without installing a Rust/CUDA development
toolchain. Older images may not include the launcher:

```bash
docker run --rm --gpus all --entrypoint guest-launcher <cuda-image-digest> \
  --stage sdk-smoke --proof-type sp1 --mode prove
docker run --rm --gpus all --entrypoint guest-launcher <cuda-image-digest> \
  --stage sdk-smoke --proof-type risc0 --mode prove
```

Prove mode requires the launcher `cuda` feature and verifies a real SP1 Compressed proof or RISC0
Succinct receipt against the program identity and exact expected journal. Network, mock and CPU
proving are not alternatives in this stage; a CPU-only build rejects `--mode prove`. RISC0 development
receipts are rejected even when `RISC0_DEV_MODE` is set.

The default inputs are embedded; optionally select their checked-in copies with
`--input tests/fixtures/cuda-sdk-smoke/sp1-add.json` or `--input tests/fixtures/cuda-sdk-smoke/risc0-loop.json`.
This stage accepts only these fixed tiny cases. Use the normal launcher stages for other inputs.
Add `--json-out <report.json>` for the result and `--output <proof.json>` to retain a generated proof.

A successful image build checks CUDA compilation, not GPU execution. This manual smoke check must
finish with successful proof verification and the expected journal before recording a GPU pass.
Keep that result separate from CPU prechecks and full-proposal regression results. It is not run as
an automatic GPU test in the default CI suite.

## Generate A Latest Proposal Request

Use the legacy `xtask` helper to discover the latest onchain proposal and emit a
`/v3/proof/batch/shasta` JSON body. The default server router no longer mounts v3 routes, so prefer
v4 request construction for active clients.

Print a mainnet request to stdout:

```bash
cargo run -r -p xtask -- latest-proposal-request --profile taiko-mainnet
```

Write a Hoodi request to a file with explicit RPC overrides:

```bash
cargo run -r -p xtask -- latest-proposal-request \
  --profile taiko-hoodi \
  --l1-rpc-url https://ethereum-hoodi-rpc.publicnode.com \
  --l2-rpc-url http://<l2-rpc-host>:8545 \
  -o target/latest-proposal/hoodi.json
```

The helper scans recent L1 `Proposed` logs to find the newest proposal, then scans recent L2 block
headers to recover the contiguous `l2_block_numbers` range for that proposal.

## Check guest state collections

SP1, RISC0 and ZisK use the [Alloy adapter](../guests/ordered-primitives/alloy/src/map.rs)
for ordered evm2 state, witness nodes and Reth's hashed post-state. All three guests
use the same evm2 bytecode decoder as the host. The host uses the published
Alloy collections.

When upgrading Alloy, match the adapter version and Git revision to
the published crate's `.cargo_vcs_info.json`. Refresh the lockfiles for
`sp1`, `risc0`, `zisk` and the test-only `risc0-zk-gas-width` guest together.
Check the concrete state types before rebuilding the ELFs.

```bash
cargo test --locked --manifest-path guests/sp1/Cargo.toml --lib --test ordered_state
cargo test --locked --manifest-path guests/risc0/Cargo.toml --lib --test ordered_state
```

These native tests also replay proposal 41455 against a known commitment.
Run [guest benchmarks](#guest-benchmarking) separately to measure the compiled ELFs.

## Build Guest ELFs

Guest programs live under `guests/` as standalone crates. Use `just` by default:

The RISC0 host and guests use registry SDK 3.1.0, with circuits 4.1.0 and guest
builder `r0.1.97.0`. The SDK bundles its recursion programs; no external
`RECURSION_SRC_PATH` override is needed. Rebuild both RISC0 guests together when
upgrading: the proposal's Keccak path also embeds the recursion control root.
Groth16 encoding uses selector `0xe71e6620`, so verifier registration must match
the new release before using its proofs. The CUDA image installs the matching
`risc0-groth16` rzup component 0.2.0 and locks `sppark` 0.1.12 with `blst` 0.3.16.

Persisted completed proofs are reusable by request identity, which does not include
the SDK version or guest image ID. For a service cutover, stop the old process and
use a fresh runtime namespace or the documented one-shot
[`runtime.startup_cleanup = ["proof"]` procedure](API.md#terminal-proof-cleanup).
Remove the cleanup setting after a successful cutover, as the procedure requires.

```bash
just build-guest all
just build-guest risc0
just build-guest sp1
```

Direct `xtask-build-guest` entrypoint:

```bash
CARGO_PROFILE_RELEASE_OPT_LEVEL=1 \
  cargo run -r -p xtask-build-guest --bin xtask-build-guest -- all
```

`build-guest` updates checked-in ELF artifacts and deterministic provenance manifests under
`crates/guests/elf` when guest sources, transitive local dependencies, toolchain inputs, or current
artifact bytes change. When the tracked provenance already matches, it prints a backend skip
message instead of rebuilding. Use `--force` when you intentionally need a rebuild:

```bash
just build-guest sp1 --force
```

For SP1, the build tool copies the locked evm2 and Alethia EVM sources into
`guests/.sp1-guest` and applies the [SP1 patches](../guests/sp1/patches) there. The patches
reuse checked witness padding, defer jump analysis, reduce per-step meter work and read
the validated block hash window directly. During strict single-block replay, the block cache
retains storage reads, so the outer cache only stores writes. Direct execution keeps its
read cache. The host and RISC0 builds use the original crates.
The build includes the patches in the SP1 fingerprint and rejects a changed engine pin.
When updating either dependency, review the patches and run
`cargo test --locked -p xtask-build-guest locked_sp1_guest_resolves_both_engine_overrides`
before rebuilding. Use the `just` or `xtask` entrypoints above for SP1 guest compilation.

Verify both checked-in guest families without invoking Docker:

```bash
cargo run -p xtask-build-guest --bin xtask-build-guest -- all --check
```

Check mode exits nonzero when a source input, artifact, or provenance manifest is missing or stale.
Refresh locally with `just build-guest <backend>` on a machine with the required guest toolchain and
enough build storage.

Check mode is a drift detector, not a reproducibility attestation: the manifest is recorded by the
same build tooling from local state, so it catches accidental staleness rather than substituted
artifacts. Trust in released artifacts still comes from the release process and on-chain image-id
registration. The source closure covers each local crate's manifest, `src/` tree, and `build.rs`;
compile-time assets included from outside `src/` (for example via `include_str!`) are not tracked.
No such asset currently reaches guest binaries — the chain-spec JSON embedded by
`raiko2-primitives` is behind the `chain-spec-json` feature, which guest builds disable.

The host loads those files from that fixed path at process startup; they are not embedded into
the `raiko2` binary. Set `RAIKO2_GUEST_ELF_DIR` when running a packaged binary from a layout that
differs from the source tree. `build-guest` does not register verifier trust-list entries or
update any external program registry.

For unreleased testing, use `build-guest` so ELFs match the current checkout. Download guest ELFs from
a GitHub Release when you need released artifacts without rebuilding:

```bash
cargo run -r -p xtask -- download-guest-elves --tag <tag> --backend all --dir crates/guests/elf
```

Prerequisites:

- `docker`
- `just`

Repo-managed local toolchain images are used by default:

- `RISC0_TOOLCHAIN_IMAGE=raiko2-risc0-toolchain:local`
- `SP1_TOOLCHAIN_IMAGE=raiko2-sp1-toolchain:local`

The Docker toolchain-image path uses two persistent cache layers by default with the repo-managed
local toolchain images:

- `DOCKER_CARGO_CACHE=volume` mounts a backend-specific Cargo home volume such as
  `raiko2-cargo-risc0`.
- `DOCKER_SCCACHE_CACHE=volume` mounts a backend-specific `sccache` volume such as
  `raiko2-sccache-risc0`, fixes `SCCACHE_BASEDIRS=/work`, and wraps supported guest C/C++
  target compilers through `sccache`. Guest Rust compilation is not wrapped because the measured
  clean-target path had Rust cache misses that outweighed the native C/C++ cache hits.

Custom `RISC0_TOOLCHAIN_IMAGE` or `SP1_TOOLCHAIN_IMAGE` values do not enable `sccache` by default,
because the image may not contain the `sccache` binary. Set `DOCKER_SCCACHE_CACHE=volume` or
`DOCKER_SCCACHE_CACHE_VOLUME=<volume>` to opt in for custom images that provide it.

Disable them independently when diagnosing cache-sensitive behavior:

```bash
DOCKER_CARGO_CACHE=none just build-guest risc0
DOCKER_SCCACHE_CACHE=none just build-guest sp1
```

Override volume names when sharing or isolating cache state across worktrees:

```bash
DOCKER_CARGO_CACHE_VOLUME=raiko2-cargo-sp1-dev \
DOCKER_SCCACHE_CACHE_VOLUME=raiko2-sccache-sp1-dev \
  just build-guest sp1
```

To compare guest build speed, capture cold, warm, and fingerprint-hit runs separately:

```bash
time just build-guest sp1 --force
time just build-guest sp1 --force
time just build-guest sp1
```

The first two commands measure guest rebuild behavior with increasingly warm Docker Cargo and
`sccache` volumes. The third command exercises the guest provenance skip path and prints
per-backend elapsed time when the checked-in ELFs already match the current sources and build
inputs.
RISC0 and SP1 Docker-image rebuilds also print `sccache --show-stats` output so cache hit/miss
rates are visible in the build log.

The `just build-guest` entrypoint lowers the host-side `xtask-build-guest` launcher optimization
level so guest refreshes enter the zkVM build quickly. The launcher is build orchestration, not a
runtime hot path.

To disable toolchain images and use local toolchains instead:

```bash
RISC0_TOOLCHAIN_IMAGE=none SP1_TOOLCHAIN_IMAGE=none \
  cargo run -r -p xtask -- build-guest all
```

## Runtime Image Build Smoke

For local runtime image build checks that must not push an image, use `docker buildx build`
directly. This mirrors the host-only release image feature set:

```bash
time docker buildx build \
  --load \
  --progress=plain \
  --build-arg 'BIN_FEATURES=--no-default-features --features host' \
  -t raiko2-host:local \
  .
```

The `--progress=plain` output includes the `transferring context` size; use it together with the
shell `time` output to compare cold and warm cache runs. The root runtime `Dockerfile` uses
BuildKit cache mounts for Cargo registry, Cargo git, Cargo target artifacts, and `sccache`.
It also defaults to `mold` through `RUSTFLAGS=-C link-arg=-fuse-ld=mold`.

If a local toolchain issue points at the compiler wrapper or linker, override the relevant knobs
for diagnosis:

```bash
docker buildx build \
  --load \
  --build-arg 'BIN_FEATURES=--no-default-features --features host' \
  --build-arg RUSTC_WRAPPER= \
  --build-arg CC=cc \
  --build-arg CXX=c++ \
  --build-arg RUSTFLAGS= \
  -t raiko2-host:local \
  .
```

If a guest ELF changes and the target environment relies on onchain verifier trust lists,
register the new digests explicitly:

```bash
# Registration defaults to the chain spec's SHASTA verifier entry, which is wrong on every network
# that has activated Unzen. Derive the UNZEN verifiers and pass them explicitly. `jq -er` exits
# non-zero when a network has no UNZEN verifier entry, so that case fails here instead of silently
# registering against the wrong contract.
NETWORK=taiko_hoodi        # or taiko_mainnet
PROFILE=hoodi-shasta       # or mainnet-shasta
SPEC=config/chain_spec_list_default.json

RISC0_VERIFIER=$(jq -er --arg n "$NETWORK" \
  '.[] | select(.name == $n) | .verifier_address_forks.UNZEN.RISC0' "$SPEC")
SP1_VERIFIER=$(jq -er --arg n "$NETWORK" \
  '.[] | select(.name == $n) | .verifier_address_forks.UNZEN.SP1' "$SPEC")
echo "RISC0=$RISC0_VERIFIER SP1=$SP1_VERIFIER"   # both must be 0x... before continuing

# Dry run. Previews exactly what the apply below sends.
cargo run -r -p xtask -- register-image --profile "$PROFILE" --backend all \
  --risc0-verifier "$RISC0_VERIFIER" \
  --sp1-verifier "$SP1_VERIFIER"

# Apply.
PRIVATE_KEY=0x... cargo run -r -p xtask -- register-image --profile "$PROFILE" --backend all \
  --risc0-verifier "$RISC0_VERIFIER" \
  --sp1-verifier "$SP1_VERIFIER" \
  --apply
```

> **Why the overrides are mandatory.** `resolve_profile` obtains both defaults from
> `load_shasta_verifiers_from_chain_spec`, reading `/verifier_address_forks/SHASTA/<proof_type>`,
> and `--risc0-verifier` / `--sp1-verifier` are the only things that override it
> (`xtask/src/register_image.rs:335-347`). Running any `hoodi-shasta` or `mainnet-shasta` command
> without them registers the guest digests against the Shasta verifier contracts. On `taiko_hoodi`
> those are different addresses from the live Unzen ones, so the registration silently lands on the
> obsolete contracts while the active verifiers stay unchanged. `taiko_mainnet` currently carries
> identical addresses under both forks, so it is unaffected today, but that is incidental — the
> `SHASTA` path is hardcoded for every profile. Fixing that hardcode is a code change tracked
> separately.


This `register-image` flow only covers zk guest digests (`risc0` image IDs and `sp1` verifier
digests). SGX registration is separate: read `mr_enclave` from the baked
`/opt/raiko2-sgx/etc/attestation.raiko2.json` file in the built `raiko2-sgx` image and use your
external SGX verifier tooling, such as the `taiko-mono` SGX verifier scripts, to register it.

For SP1, `register-image` derives the verifier key from the paired guest ELF at runtime with
`setup(elf)`. The checked-in `*.vk.bin` file is consistency-checked against that derived key, but
it is not the source of the digest registered on-chain. If the check fails, rebuild the guest
artifacts before attempting registration.

## Guest Benchmarking

`bench-guest` measures execution metadata, SP1 prover gas, cycles, and wall time for guest runs.
The checked-in sample input lives at
`tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json` and was
generated from a real preflight run.

Run one cached `GuestInput` and write an aggregate JSON report:

```bash
cargo run -r -p xtask -- bench-guest sp1 \
  --input ./tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json \
  --repeat 3 \
  --json-out /tmp/sp1-prover-gas.json
```

Reuse prebuilt ELFs after a prior `build-guest sp1 --bench`:

```bash
cargo run -r -p xtask -- bench-guest sp1 \
  --skip-build-guest \
  --input ./tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json \
  --repeat 3 \
  --json-out /tmp/sp1-prover-gas.json
```

For live proposals, first use
`scripts/regression/stress_shasta_proposal.py --discover-only --proposal-out` to capture the full
proposal tuple, then run `preflight` once and reuse the generated `GuestInput` here. Keep repeated
`bench-guest` runs on cached inputs so prover-gas research does not depend on live RPC.

`bench-guest` can also run `preflight` for one input when the full tuple is known:

```bash
cargo run -r -p xtask -- bench-guest sp1 \
  --network taiko_dev \
  --l1-network taiko_dev_l1 \
  --proposal-id 730 \
  --l1-inclusion-block-number 20802 \
  --last-anchor-block-number 20734 \
  --l2-start 239062 \
  --l2-end 239445 \
  --skip-build-guest \
  --repeat 1 \
  --json-out /tmp/proposal-730.sp1-prover-gas.json
```

Run a suite of cached `GuestInput` files:

```json
{
  "cases": [
    {
      "name": "mainnet-proposal-41455",
      "input": "./tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json",
      "proof_type": "sp1"
    }
  ]
}
```

```bash
cargo run -r -p xtask -- bench-guest sp1 \
  --skip-build-guest \
  --suite ./bench/sp1-suite.json \
  --repeat 3 \
  --json-out /tmp/sp1-suite-report.json
```

If the checked-in SP1 ELF is stale, rebuild it with the benchmark feature:

```bash
cargo run -r -p xtask -- build-guest sp1 --bench
```

This command rewrites the checked-in SP1 ELF artifacts under `crates/guests/elf`. Treat those diffs
as generated artifact refreshes, not source edits. If a `--skip-build-guest` run fails with a guest
panic such as `unexpected hard_forks`, rebuild the SP1 bench ELF so the embedded chain specs match
the current checkout and input.

The JSON report keeps each `guest-launcher` run under `cases[].runs[]` and summarizes each case
under `cases[].summary`. The `gas` field is SP1 prover gas from `ExecutionReport::gas()`, not EVM
gas. The summary also preserves wall time, instruction count, syscall count, touched memory
addresses, total cycle-tracker cycles, and per-label cycle medians.

## Host zkGas Proposal Quote

Experimental host quoting, comparison, and reporting tools are maintained in the companion
[`feat/zkgas-shadow-internal`](https://github.com/taikoxyz/raiko2/tree/feat/zkgas-shadow-internal)
branch with the alethia-reth shadow-pricing APIs. Production `main` pins public alethia-reth `main`
and does not include those APIs or tools. Use the companion branch's documentation for its workflow.
The [draft zkGas evaluation standard](zkgas-evaluation-standard.md) remains the reference for evidence
lanes, unit-safe comparisons, scorecard metrics, and promotion criteria.

The optional `raiko2-stateless/mpt-metrics` feature remains available for companion
[PR #284](https://github.com/taikoxyz/raiko2/pull/284)'s calibration tooling. The normal production
path does not enable this instrumentation.

## Opcode Workload-Metric Experiments

The experiment scaffold under `experiments/opcode-gas/` is for opcode and precompile workload
research. It generates synthetic opcode-lab and precompile-lab inputs, runs cached local execute
cases through `target/release/guest-launcher`, and fits marginal coefficients from JSONL reports.
SP1 runs report software `proverGas`; RISC0 proposal replays report backend-native cycle metrics.

Use the repository Python venv because it provides Python 3.11 `tomllib`:

```bash
cargo run -r -p xtask -- build-guest sp1 --bench
cargo build -r -p guest-launcher --features sp1-sdk/profiling

~/.venv/bin/python experiments/opcode-gas/opcode_gas.py generate \
  --manifest experiments/opcode-gas/manifests/sp1-smoke.toml \
  --out /tmp/raiko2-opcode-gas/fixtures

~/.venv/bin/python experiments/opcode-gas/opcode_gas.py run \
  --fixtures /tmp/raiko2-opcode-gas/fixtures \
  --guest-launcher target/release/guest-launcher \
  --elf crates/guests/elf/sp1_opcode_lab.elf \
  --precompile-elf crates/guests/elf/sp1_precompile_lab.elf \
  --out /tmp/raiko2-opcode-gas/raw-runs.jsonl

~/.venv/bin/python experiments/opcode-gas/opcode_gas.py fit \
  --runs /tmp/raiko2-opcode-gas/raw-runs.jsonl \
  --out /tmp/raiko2-opcode-gas/report
```

V1 keeps the output compatible with alethia-reth's one-dimensional Unzen zk gas table. Warm/cold
storage access, argument-dependent precompile costs, and memory-size sweeps are tracked as future
dimensions, not V1 coefficients.

The `sp1-opcode-lab` guest uses a small interpreter for synthetic opcode cases.
The `sp1-revm-opcode-lab` guest keeps its original name and runs the same generated bytecode
through evm2's transaction dispatcher and interpreter under Prague rules. Use it for opcode
tuning after the smoke suite is stable. The `sp1-precompile-lab` guest measures precompile
bodies with fixed inputs for addresses `0x01` through `0x11`. It excludes `P256VERIFY` at `0x100`.

The labs run without live RPC. Planned measurements include Taiko fork and block settings,
warm and cold storage, CALL/CREATE wrappers, `STATICCALL` dispatch, and per-proposal and
per-application `zk_util`.

The run command groups generated `guest-input.json` files by lab stage and batches each group into
one launcher process via `--input-list` and `--jsonl-out`. This is important for research loops
because SP1 profiling startup is much more expensive than the tiny lab execute bodies.

## GuestInput Replay

The `shasta` in fixture paths, script names, and `xtask` profile names below is a frozen identifier,
not a fork selector. See the `Frozen identifier` entry in
[../CONTEXT.md](../CONTEXT.md).

Future offline proposal regression uses fixed external fixtures from
[`taikoxyz/raiko2-atlas`](https://github.com/taikoxyz/raiko2-atlas), starting at Unzen. The shared
repository owns input bytes, provenance, checksums, semantic expectations, and retained measurement
baselines. Raiko and Gaiko own their runners, adapters, case selection, assertions, backend choices,
and execution frequency. Online regression may follow current software and chain data.

Pin the fixture repository to an immutable commit chosen for the regression. Record that commit,
the fixture ID, and the candidate Raiko/Gaiko revision separately: the software under test may be
newer than the fixture producer. Input-format changes require a new fixture revision. Ordinary
unit/protocol tests retain their local fixtures and require no fixture repository access.

### Acquire and verify the fixture cache

The shared
[`fixtures/regressions/mainnet-unzen-proposal-41455-v1`](https://github.com/taikoxyz/raiko2-atlas/tree/main/fixtures/regressions/mainnet-unzen-proposal-41455-v1)
case references the existing `fixture-mainnet-proposal-41455-v1` Release asset
`guest-input.json.gz`. It contains mainnet proposal `41455`, L2 blocks `12556056..12556247`,
with proposal and all witnesses after Unzen activation. Follow the case README at the selected
fixture commit for its provenance and expectations.

While the fixture repository is private, acquisition requires authenticated access to it. From
the Raiko root, with that repository checked out alongside Raiko at the chosen commit:

```bash
set -eu
: "${FIXTURE_REV:?Set the full immutable fixture repository commit}"
fixture_repo=$(cd ../raiko2-atlas && pwd)
test "$(git -C "$fixture_repo" rev-parse HEAD)" = "$FIXTURE_REV"
fixture="$fixture_repo/fixtures/regressions/mainnet-unzen-proposal-41455-v1"
cache="$PWD/target/offline-fixtures/mainnet-unzen-proposal-41455-v1"
mkdir -p "$cache"
(cd "$fixture" && sha256sum -c SHA256SUMS)
if [ ! -f "$cache/guest-input.json.gz" ]; then
  timeout 120s gh release download fixture-mainnet-proposal-41455-v1 \
    --repo taikoxyz/raiko2-atlas --pattern guest-input.json.gz --dir "$cache"
fi
(cd "$cache" && sha256sum -c "$fixture/archive.sha256")
gzip -dc "$cache/guest-input.json.gz" > "$cache/guest-input.json"
(cd "$cache" && sha256sum -c "$fixture/input.sha256")
```

This verifies cached archives on reruns as well as first downloads. Prepare candidate binaries,
dependencies, and any selected guest ELFs before entering an offline environment; build-time
fetching is separate from replay. The following execution steps need no chain RPC, explorer,
fixture repository connection, or preflight.

### Replay the cached input offline

Use the existing candidate `guest-launcher` binary directly on the verified JSON. Set
`GUEST_LAUNCHER` to a prebuilt candidate binary path when using a different build profile or output
directory; the default below uses `target/release/`:

```bash
"${GUEST_LAUNCHER:-target/release/guest-launcher}" \
  --stage proposal \
  --input "$cache/guest-input.json" \
  --proof-type native \
  --mode prove \
  --output "$cache/native-mock.json" \
  --json-out "$cache/native-report.json"
test "$(jq -er '.public_values' "$cache/native-report.json")" = \
  "$(cat "$fixture/expected/public-output.txt")"
```

Native uses `--mode prove` to run validation and produce mock output; `--mode execute` is
unsupported for this backend. This checks replay and the expected public commitment for the
stored proof-carry context. It is not evidence of ZK or TEE proof generation. Preserve that context
when comparing the expected commitment; proof bytes, signatures, ELF identities, and timings are
not fixed expectations of this case. Consumers may separately select SP1 or RISC0 execute lanes
and their appropriate candidate guest artifacts.

The existing `xtask replay-guest-input` helper is for native-captured inputs whose supplied
proof-carry data matches reconstructed native context, or inputs with default carry data that can
be reconstructed. It rejects this shared case because the stored context differs. Use
`guest-launcher` above to preserve that context; do not rewrite the fixture or its expected result
for the helper. The helper's `input_hash` describes its reconstructed protocol commitment, not the
raw-file SHA-256. Its command requires the default `guest-tools` feature and is absent from a
minimal `--no-default-features` build.

For Gaiko, materialize the consumer request with Raiko's existing adapter before running Gaiko's
native regression:

```bash
cargo run --locked --offline -p raiko2-prover --no-default-features \
  --example dump_gaiko2_shasta_fixture -- \
  "$cache/guest-input.json" \
  "$cache/gaiko-request.json"
```

The adapter expands shared witness references into the request representation. Wrapping the raw
JSON in a request envelope does not perform this conversion. This local preparation command
requires prepared Cargo dependencies; a prebuilt candidate adapter may be used instead. Gaiko
owns its replay command and assertions; conversion alone does not submit a remote proof request.

### Archived local replay inputs

Historical inputs remain under `test/guest_inputs/shasta/<network>/` for provenance. Hoodi
proposals `17460` and `17462` have first-witness timestamps `1776853946` and `1776854714`, before
Hoodi Unzen activation `1781787600`. Mainnet proposal `7857` starts at `1778151287`, before mainnet
activation `1786021200`. They are archived pre-Unzen inputs, not positive replay examples for the
current Unzen-only path. Use the shared post-Unzen case above for positive offline regression.

## Regression Harness

The online file-based regression flow runs discovery/preflight against RPC and lives in
[scripts/regression/README.md](../scripts/regression/README.md).

Setup and run with full post-Unzen proposal metadata captured by the stress discovery helper
(see the regression README):

```bash
scripts/regression/prepare_regression.sh
python scripts/regression/shasta_regression.py \
  --config scripts/regression/config/shasta_regression_devnet.json \
  --proposal-metadata /tmp/proposals.discovery.json

python scripts/regression/shasta_regression.py \
  --config scripts/regression/config/shasta_regression_devnet.json \
  --count 3 \
  --discover-only
```

Artifacts are written under `test/regression/shasta/`.
Use `--discover-only` when you need the latest completed proposal spans for live proof tests without re-deriving them from the latest tip by hand.
