# Replay one Etna range offline

Use a saved ETN9 packet and trusted local binaries. This runs the production SP1 range
guest in execute mode. The optional ZisK comparison requires the experimental exporter
and guest from [Raiko2 #384](https://github.com/taikoxyz/raiko2/pull/384).
No RPC, proof generation, aggregation or landing is involved.

## Run

From the repository root, follow the [single-block example](../../../docs/etna-sp1.md#reproduce-a-single-block-check)
to set the five fixture variables. For other packets use the actual policy and SP1 child.
Set `PYTHON_BIN` to a Python 3.11+ interpreter. Build the example once with matching
SP1 guest artifacts. Keep packets, temporary storage and output files private.

```bash
cargo build --locked --release -p raiko2-prover --example prove_etna_sp1 \
  --no-default-features --features sp1,etna-host,chain-spec-json
export RAIKO2_GUEST_ELF_DIR="$PWD/crates/guests/elf"
args=(
  --sp1 "${CARGO_TARGET_DIR:-target}/release/examples/prove_etna_sp1"
  --request "$ETNA_PACKET" --l1-chain-id "$L1_CHAIN_ID" --max-blocks "$MAX_BLOCKS"
  --inbox "$INBOX" --verifier "$SP1_CHILD"
)
runner=experiments/etna-pos-workload/shadow/replay.py
"$PYTHON_BIN" "$runner" "${args[@]}"
```

When an independent source supplies the expected digest, also pass
`--expected-statement "$DIGEST"`. Without this check, `statement_pinned` is false.
A saved packet alone cannot establish canonical chain history or sample coverage.

For paired replay use a build of the example with `--zisk-input`, the corresponding
SP1 artifacts and the ZisK range ELF. Follow the [ZisK build instructions](https://github.com/taikoxyz/raiko2/blob/98f7da0bb77a453b5fda94a3955ff948f5a6861d/guests/zisk/README.md#build).
Put ZisK 1.5.0-alpha `ziskemu` and `zisk-estimate` on PATH and set `ZISK_ELF` to
the built `zisk-etna-range`.

```bash
"$PYTHON_BIN" "$runner" "${args[@]}" --zisk-elf "$ZISK_ELF"
```

The same SP1 invocation checks the journal and exports its private input for
ZisK. Compare runs within the same `zisk.encoding` group. The exporter normally
uses the private SP1 encoding of its source, which is EP10 at the revision linked above
and EP12 in this checkout. It falls back to ETN9 when alignment exceeds the packet budget.
The runner checks the 32-byte public value and all unused output words
before estimating. The timeout is 600 seconds per command by default. Adjust it
with `--timeout`. Errors exit nonzero with no measurement on stdout. Track failures
separately when sampling a workload. Tool logs and temporary witness exports are
discarded. Run the underlying CLI privately to diagnose failures.

## Read one JSON line

- Identify the input by packet SHA-256 and statement hash. Keep the verifier, program
  ID, circuit version and artifact hashes alongside any results. Compare matching
  inputs and pin the tools and policy for a campaign. Metadata bytes exclude the
  eight-byte ETN9 prefix.
- `sp1.pgu` is the SDK gas estimate from execution. The instruction count is separate.
  `execute_cli_seconds` includes native checks, key setup and any export.
- `zisk` is null for an SP1-only replay. Paired runs record the framed input hash,
  emulator steps and modeled STARK seconds with 1 and 16 workers, coordinator on
  worker zero, using the estimator's embedded coefficients. The runner rejects
  reported memory alignment overflow and the 1.5.0-alpha missing-price warning.
  The model can miss other CPU fallbacks. These seconds exclude the final SNARK.
  Neither backend's figures establish GPU throughput or end-to-end latency.

Run the offline tests without guest builds or ZisK tools from the repository root.

```sh
"$PYTHON_BIN" -m unittest discover -s experiments/etna-pos-workload/tests -p 'test_shadow_*.py'
```
