# Etna SP1 workload experiment

For offline workload forecasts, [compare threshold alerts and fixed review budgets](pricing/README.md).

For current full-range measurements, [replay a saved request on SP1 and optionally ZisK](shadow/README.md).

See the [witness encoding comparison](transport/README.md) for full-range SP1 costs and Go interoperability after ETN9.

See the [ordered state checks](state-growth.md) for the 2026-12-15 matched storage sweep, SP1 replay limits and conditional table bounds.

The published 2026-12-04 campaign is historical endpoint/change-point QC data
from `ede73d56fc3037bf62ee067b4a279e1b065a2043`. Reproduce those exact numbers
from that source revision. The 2026-12-05 campaign verifies every actual embedded
QC at its own frozen source and ELF identities. See the
[correction plan](../../docs/superpowers/plans/2026-12-04-etna-per-block-qc.md).

Both campaigns predate the 17-word statement and two-item envelope. Reuse
their manifests only at the recorded revisions. A current run needs a fresh
packet, digest and experimental ELF.

The same experimental ELF receives the same frozen Etna packet in four fresh
SP1 VMs. Mode E checks the original Comet blocks to obtain the transaction
envelopes and runs execution with its blob, history and anchor checks. Mode C
adds the existing off-EVM Comet consensus verification. Mode A runs the complete
acceptance relation, including Q-state and final contextual checks. Mode 3
performs the shared setup and returns the fixture digest without verification.
The 49-byte benchmark journal contains `ETNA-WORKLOAD-V1`, mode byte 0/1/2/3
and the bare landing digest. A mode-3 journal is only evidence of setup. The experiment ELF and journal have independent identities from
production programs.

## Prepare the guest

Set `PYTHON_BIN` to the Python executable from the existing managed environment.
Set `experiment` to the absolute path of this experiment directory and
`snapshot` to the disposable source copy.

Start from a disposable copy of the exact checkout. The Python driver derives
the experimental guest manifest and copies the production SP1 lock into that
copy.

```sh
"$PYTHON_BIN" "$experiment/bench.py" derive-workspace "$snapshot"
```

Run these metadata commands in the existing SP1 toolchain image, with the
disposable copy mounted read-write at `/work` and the cached Cargo volume.

```sh
cd /work/experiments/etna-pos-workload
cargo +succinct metadata --offline --format-version 1 \
    --filter-platform riscv64im-succinct-zkvm-elf >/dev/null
cargo +succinct metadata --offline --locked --format-version 1 \
    --filter-platform riscv64im-succinct-zkvm-elf >/dev/null
```

On the host, check the resolved scratch lock before building.

```sh
"$PYTHON_BIN" "$experiment/bench.py" check-lock "$snapshot"
```

For the compiler run, mount the disposable copy read-only at `/work`, the
existing SP1 Cargo target at `/target`, and a separate experiment output
directory at `/output`. Use the locked SP1 6.8.1 compiler setup and offline
Cargo/sccache volumes from the ordinary guest build. Record the exact image ID,
compiler version and SHA-256 of the guest, manifests, locks and exported ELF.
For a bounded build use two CPUs/jobs, a 7 GiB memory limit, an 8-minute
deadline and at least 8 GiB free disk.

```sh
cd /work/experiments/etna-pos-workload
export CARGO_TARGET_DIR=/target CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
export CARGO_NET_OFFLINE=true
export CARGO_TARGET_RISCV64IM_SUCCINCT_ZKVM_ELF_RUSTFLAGS='-C passes=lower-atomic -C link-arg=-Ttext=0x00200800 -C panic=abort --cfg getrandom_backend="custom"'
export CC_riscv64im_succinct_zkvm_elf='riscv64-unknown-elf-gcc -specs=picolibc.specs'
export CXX_riscv64im_succinct_zkvm_elf='riscv64-unknown-elf-g++ -specs=picolibcpp.specs'
export AR_riscv64im_succinct_zkvm_elf=riscv64-unknown-elf-ar
cargo prove build --ignore-rust-version --features etna --binaries sp1-etna-workload \
    --output-directory /output --locked --workspace-directory /work
```

With sccache enabled use the existing recipe's `sccache` prefix for CC/CXX,
`SCCACHE_DIR=/sccache` and `SCCACHE_BASEDIRS=/work`. Keep guest compilation and
execution offline. The cached native executor needs executable temporary space.
Use a private 5 GiB shared-memory mount for the SDK’s default gas trace ring
within an 8 GiB runtime memory limit. Permit the runner to write only its
scratch result and temporary files. Use the actual compiler link output as the only input ELF.
See [the existing SP1 recipe](../../xtask/build-guest/src/lib.rs).

## Prepare and verify a sample

Use a fresh [v9 packet](../../docs/etna-sp1.md) for current runs. The
[archived fixture](fixtures/genuine-two-blocks.manifest.json) requires its
original revision. Recheck the exact native digest with the existing
[`verify_etna_request` example](../../crates/sgx-runtime/examples/verify_etna_request.rs).
The same block budget goes to all four modes. `prepare.rs` reads and verifies
the origin storage witness under the statement's exact Q header and prints the
origin height supplied to the baseline modes.

For cached builds, compile the two small host Rust files with the checkout's
Rust version and the existing Cargo dependency directories. Link `runner.rs`
with the cached SP1 SDK 6.8.1 built with `blocking` and with `serde_json`:

```sh
rustc --edition 2024 -L "dependency=$sdk_deps" \
    --extern "sp1_sdk=$sdk_rlib" --extern "serde_json=$sdk_serde_json_rlib" \
    "$experiment/runner.rs" -o "$runner"
```

For `prepare.rs`, use `-L dependency` and matching `--extern` rlibs from the
same SDK-free native verification build graph for `alloy_primitives`,
`etna_core`, `raiko2_guest_common` with `etna-wire`, `raiko2_protocol_etna`
and `raiko2_stateless`.
The preparer and native acceptance are outside the VM measurements.

```sh
packet="$ETNA_PACKET"
max_blocks=100
"$native_verify" --request "$packet" --max-blocks "$max_blocks" \
    --l1-chain-id "$l1_chain_id" --inbox "$inbox"
origin_height=$("$prepare" "$packet")
export ETNA_VM_RUNNER="$runner" ETNA_VM_IMAGE="$cpu_runtime_image_id"
"$PYTHON_BIN" "$experiment/bench.py" measure \
    --runner "$experiment/run-isolated.sh" --elf "$elf" --packet "$packet" \
    --output "$output" --origin-height "$origin_height" --max-blocks "$max_blocks" \
    --digest "$expected_digest" --timeout 205
```

Use the fixture manifest's `expected_bare_landing_digest`, `profile.l1_chain_id`
and `profile.inbox` for `expected_digest`, `l1_chain_id` and `inbox`.
Set `native_verify` to the built native example and supply new paths for
`packet` and `output`.
The [derived fixture manifest](fixtures/derived-three-signatures.manifest.json)
records the 3-of-4 terminal QC variant and its independent native qualification.

Set `cpu_runtime_image_id` to the existing immutable local Docker image ID,
including the `sha256:` prefix. The image needs `/usr/bin/timeout` and runtime
libraries for the cached SDK runner. The wrapper sets two CPUs, 8 GiB of RAM,
the private 5 GiB shared-memory mount, no network and a read-only root and
inputs. It defaults to a 180-second worker deadline, with the driver outside
that bound. On error, confirm the exact container ID recorded in the output
has stopped before retrying. If a longer deadline is necessary, record why
before rerunning, set `ETNA_VM_TIMEOUT_SECONDS`, and set the corresponding
driver deadline at least 25 seconds later.

The driver freezes the ELF and packet in a new private output directory. It writes per-mode logs
and raw SDK reports. The top-level `gas` field is normalized SDK gas from
`ExecutionReport::gas()`. Inside `sdk_execution_report`, the SDK serializes
its internal gas field and carries the opcode and syscall maps from the same
execution. The driver publishes a cohort after all four modes produce
the expected journals and positive gas and instruction/syscall metrics.
When optional SDK profiling maps are present, each phase must appear exactly
once with positive cycles. The cached SDK used here omits profiling, and
its empty maps are retained. Output hashes identify the packet, ELF and common
origin/block-budget settings.

For each comparison case, run one warmup quartet and two measured quartets
with distinct output directories and the same input, policy, ELF and runtime.
Keep the warmup raw reports separate from the measured repeats. Report the
median and range over the two measured repeats and retain failed runs without
including them in the reported statistics.

Run the driver and isolation tests with
`"$PYTHON_BIN" -B -m unittest discover -s "$experiment/tests"`.

## Interpret the measurements

Inclusive gas and instruction counts include codec and setup work. The setup
control runs those same steps with the same packet, and its instruction count
is subtracted from E/C/A for the verification cost estimate. Branch dispatch
and framing leave a small residual in that estimate. The gas comparison uses
the normalized SDK gas metric from each entire run. Instruction ratios are
separate from gas ratios and from tracked phase cycles. Modes E and C both
check the original Comet bodies, so C–E is state authentication and votes. A–C includes the
extra acceptance predicates. Current stable committee samples exercise one
terminal required QC, while their carried LastCommits also supply hashed
data and miss bitmaps. Use the actual manifest signature counts with each
sample. Actual signature counts describe the verified work.

The measured workloads are VM executions. They do not time proof generation,
establish mainnet limits, or validate larger committee or transition workloads.

## Measured campaign

See the [report](../../docs/research/2026-12-04-etna-pos-workload.md) and
[raw evidence](results/2026-12-04/README.md). The complete two-block genuine
and derived inputs are included; large captured inputs require the separately
retained packets identified in the report.

## Per-block QC rerun

The [2026-12-05 report](../../docs/research/2026-12-05-etna-per-block-qc-workload.md)
and [raw evidence](results/2026-12-05-per-block-qc-sp1/README.md) measure the
stronger relation using a new ELF at source df283618. The diagnostic source,
manifest derivation, SDK and isolation commands above are reused. Actual
signatures now include embedded LastCommits plus the standalone terminal QC.
The [2026-12-06 mainline integration](../../docs/superpowers/plans/2026-12-04-etna-per-block-qc.md#mainline-integration-2026-12-06)
retains these measurements at their recorded identities. The RISC0 deferral
applies to the Etna workload experiment.
