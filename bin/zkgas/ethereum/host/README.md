# Ethereum workload commands

Build the three independent commands from the Raiko repository root.

```sh
cargo build --release --locked --manifest-path bin/zkgas/ethereum/Cargo.toml \
  -p ethereum-workload-host --features sp1 --bins
```

Use an archive execution RPC that serves historical Ethereum state, EIP-1186 proofs and, when the witness builder needs it, `debug_storageRangeAt`. Set `ETH_RPC_URL` in the process environment. Pin the block number and independently obtained block hash before capture. The capture command checks chain 1 and rechecks the canonical height after acquiring the witness. It validates the original signed payload, receipts and state commitments before publishing the input and capture receipt. Only the endpoint-free built-in chain metadata is serialized.

```sh
ethereum-block-capture --block-number "$BLOCK_NUMBER" --expected-block-hash "$BLOCK_HASH" \
  --output-bincode block.bin --report capture.json --timeout-secs 1800
INPUT_SHA256=$(jq -r .input.sha256 capture.json)
ethereum-block-native --input-bincode block.bin --input-sha256 "$INPUT_SHA256" \
  --expected-block-hash "$BLOCK_HASH" --output native.json
ethereum-block-native --input-bincode block.bin --input-sha256 "$INPUT_SHA256" \
  --expected-block-hash "$BLOCK_HASH" --collector disabled --output plain.json
ethereum-block-sp1 --input-bincode block.bin --input-sha256 "$INPUT_SHA256" \
  --expected-block-hash "$BLOCK_HASH" --elf "$GUEST_ELF" --elf-sha256 "$GUEST_ELF_SHA256" \
  --max-cycles 1000000000000 --output actual.json
```

For capture failures, add `--diagnostic-out capture-diagnostic.json` to request a separate bounded sidecar. It records only fixed provider stage names, counts and safe error categories/context hints; it never includes endpoint values, arbitrary event fields or provider error text. Destination aliases with the input/report and existing files are rejected before RPC work. One diagnostic capture can be active per process. Worker-thread stage events are scoped to that capture. The option installs a global stage-only subscriber; it fails before capture if another global subscriber is already installed. Ordinary captures without the option install no subscriber.

For block-execution errors, `error.block_detail` distinguishes validation and internal errors, the public transaction hash when available, selected gas/nonce values, and typed nested EVM/database/RPC causes. A database RPC failure inside execution is reported as such. For system-call errors whose typed cause was already discarded upstream, `block_detail` retains only the fixed variant and cannot recover the typed/RPC cause. The separate legacy `context_hint` may match fixed text patterns in an error message; it is a heuristic hint, not typed cause or RPC evidence.

A failed capture remains a failure and can still publish its sidecar without publishing an input. Requested diagnostic publication failure also returns an error; if capture already failed, its original error remains in the returned cause chain. A diagnostic is not a successful witnessed input, and a last observed stage does not identify a failing RPC. Absence of a stage remains explicit. Use fresh output names and retain unavailable captures. Neither this option nor its host-only dependencies require changing or rebuilding the guest.

The native report contains whole-validation and block-executor nanoseconds. The default collector observes included signed transactions under the stock Ethereum handler. A failed observation or quote produces a diagnostic report with null fields and exit code 2. Disabled runs report the control timings and the same validated Ethereum result.

The SP1 command takes a separately built benchmark ELF pinned by SHA-256. It records the SDK 6.8.1 CPU execute report’s prover gas, instructions, syscalls, and elapsed execute time. Public values must match the 112 canonical bytes from independent native validation. The options hash covers compact, sorted-key JSON of the top-level `executor_opts` object, including the actual core options, cycle cap and gas setting. A null gas-worker override selects the pinned SDK default. These measurements cover the full execution-payload program, including witness validation. Proofs, network proving, GPU timing and Taiko proposal capacity are outside the measurement scope.

Each output name must be new. The caller creates destination directories. The input and each RPC response have a 128 MiB ceiling. The input and capture report publish individually in that order. A publication race or process interruption between the two may leave a validated bincode without its report. Only treat capture as complete after confirming the report and its input digest.

The committed small host regression fixture is synthetic. It comes from the stateless package’s signed-transfer fixture and includes one signed EIP-1559 transaction, a withdrawal and an EIP-4788 storage change. Its command-level tests exercise the same executable and wire format used by the file evaluator.
