# Etna SP1 single-range proving

This offline path covers one contiguous devnet range. The HTTP endpoint runs
the same two programs for [`proof_type: "sp1"`](API.md#sp1-ranges) and always
returns a Plonk proof. The caller chooses the range, the L1
reference Q and the ordered blobs. [Prepare a v9 packet](etna-client-handoff.md)
without submitting it to SGX, then pass its filename as `ETNA_PACKET`.

## Reproduce a single-block check

For a synthetic chain with genuine execution, MPT witnesses and signatures,
export the first block of generation zero from the repository root. These addresses
only apply to the fixture.

```bash
export ETNA_PACKET="$(mktemp -d)/single.bin"
RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT="$ETNA_PACKET" \
  cargo test --locked -p raiko2-guest-common --lib \
  native_acceptance_verifies_genuine_ranges_and_exports_sgx_request
export L1_CHAIN_ID=1 MAX_BLOCKS=1
export INBOX=0x1111111111111111111111111111111111111111
export SP1_CHILD=0x0000000000000000000000000000000000000099
```

## Execute the range

Use the deployment's L1 chain ID, Inbox, SP1 child verifier and an admission
limit of 1 through 120 blocks. The Inbox enforces the live batch limit.

The offline CLI and SP1 range guest accept a v9 packet up to 512 MiB.
The magic, metadata length and JSON together must fit in 64 MiB. Only raw
code and trie node frames can use the extra space. The guest keeps these frames
as slices of the input buffer. It hashes each node and verifies the code hashes
during execution.

After native verification the CLI calls `sp1_range_input`, which verifies the
request like the guest and encodes private `EP12` stdin. The external `ETN9`
format and SGX requests stay unchanged. The range guest accepts `EP12` and
`ETN9`. Recreate private inputs with an older magic from the saved `ETN9` packet
with the matching CLI.

For a fixed statement and child, the private format does not change the range
journal. The range program ID changes, so the wrapper journal also changes.
Register the new range ID with the matching wrapper ID before deployment and
regenerate proofs produced with the previous range key.

`EP12` leaves out what the guest does not read:

- `witness.keys` and `witness.state_indices`. The guest finds every trie node by
  its hash in one index for the whole range.
- Trie nodes that no block reads, and nodes that the guest computes itself when
  it executes an earlier block. The packet can keep a few computed nodes whose
  hashes share a long prefix with many others. It keeps the whole pool if an L1
  opening refers to it by index.
- Ancestor headers before the oldest one whose hash a block reads. The header
  before the parent always stays, because the base fee depends on its timestamp.

A missing node or header can only make the guest reject the input.

`EP12` starts with the four magic bytes and the little-endian u32 length of the
metadata. The metadata is bincode with fixed-width little-endian integers.
Execution headers are RLP, Comet headers are protobuf, and `original_blocks` and
`tx_data_from_blob` are empty. Zeroes pad it to eight bytes and do not count
toward its length. The guest reads one original Comet block per range block, in
height order, then one blob per commitment, in commitment order. Each frame
stores its byte length as a little-endian u64 followed by the exact bytes and
enough zeroes to round it up to eight bytes, so the bytes of every frame are
aligned. The guest reads blocks and blobs in place and applies the same
consensus, DA and execution checks.

Aligned code frames follow, and trie nodes fill the rest of the packet with the
same frames as the blocks. The guest checks each length, hashes only the
original bytes and decodes them with evm2. It ignores the padding of block, blob
and node frames, which is not part of any checked value.
If the aligned packet exceeds the packet limit, the CLI falls back to the
ordinary v9 encoding under its original limits. Metadata over its own limit is
an error.

Bit 31 of the inner length word asks evm2 to index instruction boundaries in
32-byte regions of legacy code up front. The other 31 bits give the original
code length. Without the hint, evm2 builds the index on demand. The hint and
padding are excluded from the code hash.

The SP1 patch caches a destination only after checking that the byte is a
`JUMPDEST` at an instruction boundary in the authenticated code. This excludes
bytes inside PUSH data. Each immutable code object stores the first bitmap
word inline and allocates the remaining words on the first valid jump beyond
that word. The hint cannot set any destination bits. An explicit request for
the full jump table still uses evm2's ordinary analysis.

The SP1 workspace also patches embedded-alloc 0.6.0, the heap that `sp1-zkvm`
links. The replacement in `guests/sp1/embedded-alloc` keeps one free list for
each block size and never splits or merges a block. When updating `sp1-zkvm`,
check that it still depends on this version, or Cargo ignores the patch.

Run the guest wrapper tests and the tests of the patched evm2 implementation
separately. The second command stages the shared patch, then adds the SP1
patch and runs the cache tests.

```bash
cargo test --locked --manifest-path guests/sp1/Cargo.toml --lib jump_tests
bash scripts/guests/test_evm2_patches.sh
```

For a larger offline input, run the [preparation CLI](etna-client-handoff.md#diagnostic-cli)
with `--sp1 "$SP1_CHILD"` and omit all SGX flags. It collects and verifies
the range before writing the v9 packet. A [paging-capable witness node](API.md#etna-witness-rpc)
can supply code across several responses. Legacy RPC responses still have to
fit the configured per-response limit. SGX accepts the same v9 packet size.
Check prover memory and execution budgets separately.

```bash
just build-guest sp1
just build-guest all --check
args=(
  --request "$ETNA_PACKET"
  --l1-chain-id "$L1_CHAIN_ID"
  --inbox "$INBOX"
  --verifier "$SP1_CHILD"
  --max-blocks "$MAX_BLOCKS"
)
cargo run --locked --release -p raiko2-prover --example prove_etna_sp1 \
  --no-default-features --features sp1,etna-host,chain-spec-json -- \
  "${args[@]}" --mode execute --output execution.json
```

The CLI replaces the packet's verifier address with the explicit SP1 child.
It checks the job natively and derives both keys from the ELFs for comparison
with the packaged keys. The range guest decodes the packet again, checks the
devnet execution profile and verifies the complete shared acceptance relation.
This includes the Q-linked L1 history, Inbox and committee state, every required
Comet certificate, blob commitments, derivation and execution through the final
header. The guest also checks the job digest. No diagnostic mode is accepted.
The caller's L1 chain ID, Inbox and SP1 child must come from the target
deployment. L1 independently reconstructs the statement and authenticates Q.

A successful execution checks the leaf journal and reports instructions and
SP1 gas. The wrapper journal in this mode is the host's expected value.
Execution alone produces no proof. Running the wrapper ELF separately can
yield the expected digest even with no subproof. SP1 checks the deferred
digest when completing recursion. Require SDK verification of the range
proof and the wrapped proof before treating the result as verified.

### What the guest establishes

SP1 and SGX verify the commit signatures and voting power for the last block
and each block whose successor has a different signing set. Every other block
is an ancestor of one of those blocks under the same set. SP1 uses the embedded
`LastCommit` for miss flags. [SGX](etna-client-integration.md#maintained-conditional-host-composer)
also verifies its signatures and voting power before signing the same statement.
The supplied staking address and unsettled limit must open the configuration
hash in the statement and in the Inbox state under Q.
The relation excludes stock Comet app hash, proposer priority and wall-clock
admission. It assumes L1 checks the parent landing, the public statement and Q.

## Prove and verify locally

Run the built example with the same arguments and fresh output paths. The
CPU prover needs substantially more memory and time than execution. Even
the single-block fixture exhausted 14 GiB during compressed proving with SP1
SDK 6.8.1. This is a measured lower bound for that run. The SDK
may download public circuit artifacts and use Docker for Plonk or Groth16.

```bash
prover="${CARGO_TARGET_DIR:-target}/release/examples/prove_etna_sp1"
"$prover" "${args[@]}" --mode compressed --save-range range.bin --output range.json
"$prover" "${args[@]}" --mode groth16 --load-range range.bin --output wrapped.json
```

The second command verifies the saved compressed proof against the current
range key and expected journal before invoking the wrapper. Omit
`--load-range` to prove both stages in one run. Select `--mode plonk` only
with the matching remote verifier. Require successful exit and a fresh
result. Only a verified final SNARK produces the `proof` field.

## Landing contract

The range journal is the 32-byte result of
`LibPublicInput.hashPublicInputs(statement_hash, SP1_CHILD, address(0), l2_chain_id)`.
The wrapper verifies one deferred SP1 proof using the range VK words and
SHA-256 of the exact journal. Its own 32-byte journal is
`keccak256(block_program_id || range_pi)`.

Use the Etna output fields when configuring a dedicated SP1 child.
The Shasta registration helper targets other programs.

Regenerate v8 and older packets using the v9 host. The
[packet format](etna-client-integration.md#http-boundary) carries the original
Comet bodies and omits both transaction lists. Upgrade the host and SGX worker
together. Rebuild the offline CLI with the matching range guest.

Compared with `9c86e8f0`, both Etna SP1 program IDs change. Register the
new range and wrapper keys together and regenerate proofs made with the old
keys. The wrapper journal changes because it binds the range ID. For the
same statement and child, the landing digest and range journal stay the
same. The 512 MiB packet limit and 64 MiB compressed proof limit are unchanged.

The shared guest rebuild also changes the Shasta proposal and aggregation
IDs on both SP1 and RISC Zero relative to `9c86e8f0`. Check all four
registrations before switching Shasta images.

| Field | Required value |
| --- | --- |
| `block_program_id` | Range VK `hash_bytes()`, eight big-endian words |
| `aggregation_program_id` | Wrapper VK `bytes32()` in the BN254 representation |
| `proof` | Hex encoding of the wrapper ID, range ID and SDK SNARK bytes in that order |

The child must trust the intended pair and point to the matching deployed
SP1 remote verifier. The two IDs use different encodings. Check the exact
pair against independently built guest artifacts before registration.
The proof is one `SP1_RETH` subproof (verifier ID 6). The lander must
ABI-encode it as part of a `ComposeVerifier.SubProof[]` in ascending verifier
ID order with any other required subproofs for the same statement.
Verify the result through the configured Inbox before enabling
live submissions. Keep the SGX-only path available while this wiring is pending.

## Hoodi follow-up

This image accepts the internal devnet (L2 chain ID `167001`) and the Hoodi
devnet (`167100`), which runs the same rules with Etna from genesis. Before the
Hoodi proof run, check the Inbox layout and register the guest keys. The CLI's
L1 chain ID flag alone cannot change guest execution rules.

Use the target SP1 child address and one fixed range. Verify the compressed
proof and final SNARK, then check that a different statement or child is
rejected by the deployed verifier. Confirm that the Inbox accepts the matching
landing before enabling the route.
