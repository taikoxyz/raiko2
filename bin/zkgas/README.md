# Native Unzen guard replay

Replay an ordinary Shasta proposal locally from its canonical GuestInput bincode.
The host validates the proposal through the normal stateless reconstruction path.
Select the collector and admission profile explicitly and use a fresh output path.

```sh
cargo run --locked -p zkgas --bin zkgas-unzen-guard-native -- \
  --input-bincode proposal.bin --collector reserves-only \
  --execution-profile legacy-unzen --output reserves.json
```

`legacy-unzen` preserves production admission. The offline `evm-gas-only` profile
replaces the fresh Unzen meter's block limit with `u64::MAX` for explicitly
labelled experiments. Both profiles retain EVM gas limits and proposal validation.

`disabled` records the public output and ordered raw Unzen scores. `reserves-only`
also records committed and attempted reserves, and quotes the committed work under
`linear-key` and `pair-aware`. Each proposal total is the sum of per-block ceilings,
in PGU-equivalent units. Failed observations or quotes have null values and
diagnostics. Native elapsed nanoseconds cover proposal reconstruction and validation.
Measured SP1 gas and proof time require a separate measurement.

Reports record the SHA-256 and length of the exact canonical input and the SHA-256
of the running executable. Builds may additionally supply `ZKGAS_SOURCE_REVISION`
and `ZKGAS_SOURCE_DIRTY` for source labels. Format version 1 retains the historical
comparison fields and identifies this implementation as `standalone-unzen-guard`.
The `full-shadow` reference runs in its separately pinned historical executable.

Rust callers can use `raiko2_unzen_guard::collect_proposal_guard_receipts(&input,
collector, execution_profile)` directly.

## Draft integration

The dependency on Alethia Reth PR #280 is temporarily pinned to its reviewed
development commit `df56dbb432fe668d92d702e3acd8f227b5ef829d`. Landing requires
repinning to the reviewed canonical main revision. The workspace now uses OP Reth
2.7, Alloy 2.5 and Rust 1.99. These changes affect both guest dependency closures
and source fingerprints. Packaged guest programs, verification keys and provenance
belong to the previous inputs. Both backend guest builds and provenance checks are
required before treating the dependency upgrade as release-ready.
