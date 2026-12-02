# Native Unzen guard replay

Replay an ordinary Shasta proposal locally from its canonical GuestInput bincode.
The host validates the proposal through the normal stateless reconstruction path.
Select the collector and admission profile explicitly and use a fresh output path.
The CLI checks the destination before reading the input or replaying the proposal;
publication still refuses to replace a file created while replay is running.

```sh
cargo run --locked -p zkgas --bin zkgas-unzen-guard-native -- \
  --input-bincode proposal.bin --collector reserves-only \
  --execution-profile legacy-unzen --output reserves.json
```

`legacy-unzen` uses the pinned dependency revision's authoritative Unzen admission.
The offline `evm-gas-only` profile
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

The production dependency upgrade is reviewed independently in [Raiko #317](https://github.com/taikoxyz/raiko2/pull/317),
which pins canonical Alethia main `516bcb98`. This diagnostic change stacks on that base;
its additional development pin and host-only collector remain subject to upstream review.

The dependency on Alethia Reth PR #280 is temporarily pinned to its reviewed
development commit `8f560065daded2350782dedd592bde0449a73135`. Landing requires
repinning to the reviewed canonical main revision. The workspace now uses OP Reth
2.7, Alloy 2.5 and Rust 1.99. These changes affect both guest dependency closures
and source fingerprints. Guest programs, verification keys and provenance have now been genuinely rebuilt
for this reviewed development pin. Both backend checks and one fixed proposal
execute successfully; see the [runtime control](../../docs/validation/2026-12-02-unzen-guard-runtime-control.md).
A future canonical-main repin still requires fresh checks at that exact revision.

This dependency alignment changes production guest build inputs and behavior.
The guest changes include:

- Alethia #269 restores wide-operand length accounting on 32-bit targets for
  KECCAK256, the COPY opcodes and LOG0–4. Once rebuilt, the RISC0 guest's
  32-bit reconstruction meter result changes for lengths above `u32::MAX`, aligning
  it with the 64-bit node/backends and their canonical header difficulty. This fix
  does not activate guard pricing or change 64-bit node admission.
- Alethia #273 adds Unzen header checks for zero parent beacon block root,
  `blob_gas_used` and `excess_blob_gas`, and an empty requests hash. Canonical guest
  reconstruction runs these checks for every block.
- The default-off `unzen-guard` Cargo feature excludes observer fields and opcode/frame
  hooks from ordinary guest and node builds. Only `raiko2-unzen-guard` opts in through
  its Alethia block dependency; the feature is not enabled in workspace dependency defaults
  or either standalone guest manifest. A host `cargo --workspace` build selects diagnostic
  crates and therefore unifies the feature in that host graph. It does not describe the
  separately built guest graph.
- The Rust 1.99 SGX toolchain and linked guest-common source changes require
  remeasuring the rebuilt SGX image.

A release therefore requires genuine RISC0 and SP1 proposal/aggregation rebuilds
and artifact provenance validation. Compare the resulting image IDs and verification
keys with the packaged values; a source fingerprint change does not by itself prove
that every binary identifier changes. Remeasure rebuilt SGX images. Update or register any changed IDs, verification keys
and SGX measurements under the release procedure, preserving the proof selector
and network-specific registrations. This draft includes refreshed development bundles. It performs no release,
registration or deployment.

The OP Reth tag `op-v2.7.0-1` currently resolves in all three lockfiles to
`ed91041f36b973eda3521ff90b3a25165087c133`. Migrating to an immutable `rev` requires
coordinating Alethia's and Raiko's manifests: mixing `tag` and `rev` gives distinct
Cargo source identities even at that same commit. The coordinated migration and
canonical Alethia main repin remain dependency-alignment follow-ups.

The committed quote excludes reserve work from discarded transaction attempts.
Attempted reserves are reported separately, not added to the committed price.
The final discarded attempt may still execute ECMUL, container or access-list
work; this is an explicit unpriced residual, not a production-capacity guarantee.
