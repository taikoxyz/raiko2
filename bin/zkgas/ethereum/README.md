# Ethereum execution-payload workload benchmark

Replay a witnessed Ethereum Mainnet execution payload using its original signed transactions, then compare native Unzen quotes with the cost of executing an observer-free SP1 guest. The shared validator accepts Cancun through the last pre-Amsterdam fork and checks the pinned block hash, parent linkage, transactions, receipts, gas, requests and post-state root under Ethereum rules. It rejects block access lists. It also rejects destruction and recreation of a pre-existing account in the same block because that transition requires wiping the old storage. The host uses the stock Ethereum handler for execution and system calls. The raw Unzen score comes from observing included transactions. Ethereum header difficulty plays no part in that score.

These are program-transfer diagnostics. The Ethereum guest charges ordinary Ethereum EVM gas but runs neither Alethia's additional raw Unzen meter nor the reserve collector. The ordinary Taiko Shasta guest keeps its raw Unzen consensus meter even when reserve collection is disabled. The frozen quote conversion was derived from 18 historical Hoodi proposals using a different research program and SDK 6.3; this benchmark uses its own Ethereum program and SDK 6.8.1. Exact input, program and options bindings make the Ethereum observations reproducible. They do not certify compatibility with the Taiko calibration target. Confirm pricing with the intended Taiko guest before changing tariffs or limits.

The native observer does not enforce the old raw Unzen cap. A valid Ethereum block may exceed that cap, so its result also does not describe one admissible Taiko block. No startup cost is inferred from the synthetic control or subtracted from any actual.

## Build

Run from the Raiko repository root with Rust 1.99, Docker and the repository’s SP1 toolchain image. The image can be built with `just build-sp1-toolchain-image`. The guest builder uses the installed image by immutable ID, takes a fresh output directory and writes the ELF and `build.json` there. Set `PYTHON_BIN` to the managed Python interpreter if needed.

```sh
export PYTHON_BIN="${PYTHON_BIN:-$HOME/.venv/bin/python}"
bench=bin/zkgas/ethereum
guest="$bench/artifacts/guest"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
"$bench/build-guest.sh" "$guest"
cargo build --release --locked --manifest-path "$bench/Cargo.toml" \
  -p ethereum-workload-host --features sp1 --bins
export PATH="$CARGO_TARGET_DIR/release:$PATH"
```

## Run one pinned block

Select a block number and independently verified hash before viewing quotes or actuals. Provide an archive Ethereum execution RPC through `ETH_RPC_URL`. It must serve historical state and EIP-1186 proofs for the pinned hashes. Some state transitions require `debug_storageRangeAt`. Give each attempt fresh output names. For SP1 CPU runs, configure a host memory ceiling and a wall-clock timeout appropriate to the machine, in addition to the SDK cycle limit.

```sh
row=campaign/row-1
mkdir -p "$row"
ethereum-block-capture --block-number "$BLOCK_NUMBER" --expected-block-hash "$BLOCK_HASH" \
  --output-bincode "$row/input.bin" --report "$row/capture.json"
input_sha=$(jq -er '.input.sha256' "$row/capture.json")
elf_sha=$(jq -er '.elf_sha256' "$guest/build.json")

ethereum-block-native --input-bincode "$row/input.bin" --input-sha256 "$input_sha" \
  --expected-block-hash "$BLOCK_HASH" --output "$row/native.json"
ethereum-block-native --input-bincode "$row/input.bin" --input-sha256 "$input_sha" \
  --expected-block-hash "$BLOCK_HASH" --collector disabled --output "$row/plain.json"
ethereum-block-sp1 --input-bincode "$row/input.bin" --input-sha256 "$input_sha" \
  --expected-block-hash "$BLOCK_HASH" --elf "$guest/ethereum-workload-guest" \
  --elf-sha256 "$elf_sha" --max-cycles 1000000000000 --output "$row/actual.json"
```

Both native runs validate the same state transition. Compare their `observations.public_values` and the SP1 `public_values`. The collector records raw Unzen and the two frozen reserve quotes. `execution_elapsed_ns` measures the block executor. `native_elapsed_ns` also includes witness and commitment validation. RPC acquisition time falls outside both timers. [Host CLI and publication semantics](host/README.md)

Create the campaign catalog with the selected rows, source hashes, input identities, and relative paths, byte lengths and SHA-256 hashes for the native and actual receipts. Bind the program to the ELF digest from the guest build and the SDK, options digest and policy used by the run. Keep failed captures in the catalog with unavailable input and receipts. The evaluator can then run entirely from files. [Catalog format and evaluation metrics](../bench/ethereum-report.md)

```sh
"$PYTHON_BIN" bin/zkgas/bench/ethereum_workload_report.py \
  --catalog campaign/catalog.json --output campaign/evaluation.json
```

Exit 0 means every row has comparable evidence. An incomplete catalog produces a report and exit 2. Invalid evidence exits 2 before publication.

## Reading the pilot

| Controlled input | Transactions | Ethereum gas | Raw Unzen | Linear-key quote | Pair-aware quote | SP1 prover gas |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Signed synthetic transfer, withdrawal and beacon-root update | 1 | 21,000 | 243,000 | 968,631 | 968,631 | 123,664,963 |

The quotes are PGU-equivalent values calculated from node-observable transaction work. The SP1 measurement covers the entire Ethereum execution-payload guest, including guest startup and witness validation. SDK 6.8.1 applies the integer normalization `raw * 10 / 191` inside `ExecutionReport::gas()`. The reported prover gas is ready to use as returned. Compare the whole guest with the declared quote and preserve its fixed costs. The bundled signed-transfer fixture exercises the measurement pipeline. Its measured ELF SHA-256 was `0dd36cb00f5fa39ced36f50a0ae25535a2664fd3fc198fdb52a6c3fb3e256610`. One control cannot establish pricing accuracy or a baseline to subtract from future runs. The four preselected historical blocks in the initial pilot lacked complete RPC witness acquisition, leaving zero natural comparisons.

These are CPU execute measurements. GPU timing, proof generation, Taiko proposal pricing and production capacity require separate evidence. This draft adds an independently built benchmark ELF. Changes to shared stateless source can invalidate the production guest source fingerprints. The ordinary production artifact checks still apply and this experiment includes no refreshed production ELF.
