# Etna SGX client handoff

The `taiko-client-rs` lander implements `ProofProvider` using the main
Raiko2 service. Submit one compact immutable range job to `POST /v4/proof/etna`
and poll `GET /v4/tasks/{id}`. Raiko2 collects the witnesses, checks complete
native acceptance and submits to SGX. The client composes the returned raw SGX
proof for its existing lander. See the [HTTP contract](API.md#etna-range-tasks)
and [PR #305](https://github.com/taikoxyz/raiko2/pull/305).

Match the lander to the [15-word Inbox](https://github.com/taikoxyz/taiko-mono/blob/2b0a23fc86206d80e86ce432fcce9276f3d5cd1a/packages/protocol/contracts/layer1/etna/impl/EtnaInbox.sol#L565-L581)
before enabling requests. The [matching adapter](https://github.com/taikoxyz/taiko-mono/blob/8829e46586ac1a39de834cf1d8988ba0c1abda40/packages/taiko-client-rs/crates/lander/src/raiko2.rs)
sends a v1 compact job with the new statement hash.
The 15-word Inbox migration requires a devnet reset and new jobs and proofs.

For an upgrade from an older backend packet, drain pending work and upgrade the
host and Etna SGX service together. Regenerate backend packets with the v9 host.
The compact job, landing digest and SGX response stay the same. The host fetches [execution-layer ancestry](etna-client-integration.md#l1-ancestry-profile)
for the caller's Q. Remove the old `[prover.etna].beacon_rpc` and `--beacon-rpc` options.

Use the [Amsterdam client](https://github.com/taikoxyz/taiko-mono/pull/22280)
and matching [execution rules](https://github.com/taikoxyz/alethia-reth/pull/292)
from the first executed Etna block. The starting checkpoint retains its original
header. Each new header commits to the absolute L2 height as `slotNumber` and
the EIP-7928 block access list as `blockAccessListHash`. Raiko2 rebuilds the
list during execution, including block-start system accesses at index zero.
Even empty blocks have a new hash. Keep sending the original blobs without
adding a list to the job. Regenerate fixtures from the matching chain.

The lander adapter described here uses SGX. The HTTP route also accepts
`proof_type: "sp1"` with the same compact job when the operator
[enables SP1 ranges](API.md#sp1-ranges). Poll it the same way. On success
`data.proof` holds the SP1 subproof bytes, so skip the SGX framing and signer
checks below and compose them with `verifierId = SP1_RETH` (`6`).
For offline SP1 execution and proving, use the [Etna SP1 guide](etna-sp1.md)
with the same v9 packet.
Keep the SGX and SP1 child verifier addresses separate.

## Checks after a fresh devnet reset

1. Check L1 genesis, L2 genesis and chain IDs against the new deployment.
   Confirm the Inbox proxy has completed both `init` and `activate`. For a
   genesis start, generation zero must contain the start block at the chosen Q.
   A nonzero Unzen handoff needs a separate first-batch witness (see below).
2. Verify the Inbox points to the intended outer verifier and register the new
   SGX instance with its child. Use that child in both the lander and Raiko2.
3. Submit a single block, then a multi-block range with an interior cut.
   Compare the job, task and proof digests, simulate `land`, and confirm the
   checkpoint on L1 after the lander submits. Offline fixtures alone cannot
   establish that the new deployment is wired correctly.

## Verified devnet deployment

This December 3 snapshot predates the 15-word statement. Verify the deployment
and register the matching SGX build before using the new profile.

| Setting | Observed value |
| --- | --- |
| L1 / L2 chain IDs | `32382` / `167001` |
| L1 genesis / beacon genesis time | `0x28143b64626728a956ca2888fb861a298a143793f46272fd5482131ab09732c1` / `1796089284` |
| Inbox proxy | `0x3b5C873F4B22C96D835D0D15fD6d1b132A068C05` |
| SGX child for the signature domain | `0x3fCCb9707677c88B0229A3Aa8A639f6791408989` |
| Outer verifier for the Inbox | `0xB12F3Dd4d34238610f0BfF740C4A8918B11c8E3d` |
| Automata DCAP fee entrypoint | `0x429B4115e773a0Cf0e49c0443685dd290aE426ef`, zero fee |
| Registered instance | ID `0`, `0x3a4cfc3064d87183054a88aed7af66c4f24f4c5e` |
| Acceptance profile | FI disabled, SGX service cap 100, observed Inbox `maxBatchBlocks()` 120 |

On December 3, the final main-service build proved `(28575,28604]` at Q `13585`
in **40.218 s** through compact HTTP submission and polling. The actual
child and outer accepted the registered SGX proof by read-only `eth_call`.
See the [live proof record](etna-client-integration.md#main-service-live-proof-2026-12-03).

The Inbox in that snapshot pointed at MockProofVerifier. The [deployment evidence](etna-sgx-verifier-readiness.md)
records registration and the earlier fork landing simulation. Verify the genesis
identities when configuring endpoints because this devnet has reused chain IDs
after a reset.

## Client adapter

1. Pass the immutable `PreparedBatch` to `Raiko2ProofProvider`. The pinned
   adapter declines a first batch requiring a nonzero-start SignalService witness.
2. Preserve the caller's original sidecar and Q. The adapter submits the compact
   request below and polls the returned task ID within the lander's deadline.
3. The adapter compares the task digest to `batch.statement_hash`, recovers the
   signer in the configured SGX child domain and wraps the 89-byte subproof.
   L1 checks registration. The lander supplies the input, cuts and original
   sidecar when it sends the transaction.

### Compact job JSON

[EtnaHostRequest](../crates/pipeline/src/forks/etna/job.rs) rejects
unknown fields. Its four top-level members are:

| Field | Value |
| --- | --- |
| `schema` | `raiko2-etna-host-request-v1` |
| `statement` | The [LandStatementInput](../crates/protocol-etna/src/input.rs) object below |
| `original_blobs` | Ordered hex bytes from `batch.blobs.sidecar.blobs()`, 1–6 blobs of 131,072 bytes each |
| `expected_statement_hash` | `batch.statement_hash`, the bare landing digest |

Map `batch.snapshot` to the required statement members `l1_chain_id`,
`l2_chain_id`, `inbox`, `generation`, `config_hash`, `parent_hash` (the snapshot
`checkpoint_hash`) and `parent_comet_hash` (`checkpoint_comet_hash`).
Set `blob_hashes` from `batch.blobs.versioned_hashes` and `cut_leaves` from
`batch.leaves`. Set
`l1_reference_block_hash` to the hash of the raw Q header used in the batch's
statement, the first entry of `batch.reference_headers`. Confirm that its block
number matches `batch.input.l1ReferenceBlockNumber`.
[PreparedBatch](https://github.com/taikoxyz/taiko-mono/blob/8829e46586ac1a39de834cf1d8988ba0c1abda40/packages/taiko-client-rs/crates/lander/src/types.rs#L342-L428)

The `statement.input` object uses the six fields below, in the order of the
static Solidity `LandInput` tuple. Decode any existing ABI-encoded batch input
as 192 bytes and write the object fields to compact JSON.

| JSON field | Solidity type |
| --- | --- |
| `parent_height` | `uint256` |
| `last_height` | `uint256` |
| `last_block_hash` | `bytes32` |
| `last_comet_hash` | `bytes32` |
| `last_state_root` | `bytes32` |
| `l1_reference_block_number` | `uint256` |

Emit unsigned words as `0x`-prefixed quantity strings such as `"0x0"`. Emit
addresses, hashes and byte strings as `0x`-prefixed fixed-width hex, including
leading zeros. Preserve full-width ABI words. The covered interval is `(p,h]`
with `p < h`, uint48 heights and exactly `h - p - 1` strictly interior leaves in
height order. Each leaf is `keccak256(abi.encode(height, elHash, cometHash))`.
Compute `cutHash = keccak256(concat(leaves))`. A single block has no interior
leaves, so hash the empty byte string. The statement preimage contains 15 ABI
words (480 bytes) in this order.

```text
TAIKO_ETNA_LAND_V1, l1ChainId, inbox, generation, parentHeight, parentHash,
parentCometHash, configHash, lastHeight, lastBlockHash, lastCometHash,
lastStateRoot, l1ReferenceBlockHash, blobHashesHash, cutHash
```

The tag is a right-padded bytes32. Keep `l2_chain_id` and
`input.l1_reference_block_number` in the job. The guest verifies them through
the config hash and the reference header respectively. Omit both FI cursor
fields. Even zero-valued legacy fields fail admission. Check the
[contract vectors](https://github.com/taikoxyz/taiko-mono/blob/2b0a23fc86206d80e86ce432fcce9276f3d5cd1a/testdata/etna_vectors/vectors.json#L728-L782)
before submitting jobs.

### Submit and poll

```sh
jq -n --slurpfile job "$ETNA_JOB_JSON" '{proof_type:"sgx",job:$job[0]}' |
  curl --fail-with-body -sS -H "x-api-key: $RAIKO2_API_KEY" \
    -H 'content-type: application/json' --data-binary @- \
    "$RAIKO2_URL/v4/proof/etna"
curl --fail-with-body -sS -H "x-api-key: $RAIKO2_API_KEY" \
  "$RAIKO2_URL/v4/tasks/$RAIKO2_TASK_ID"
```

Set `RAIKO2_TASK_ID` from `data.task_id` in the submission response. Use the
operator-provided main Raiko2 URL and omit the key header on a service without
a submit ACL. Integrate the same task ID with the lander's timeout and retry
policy. Use the same original blob bytes and order when landing.

## Diagnostic CLI

Build the [CLI example](../crates/prover/examples/prepare_etna_request.rs) from
the Raiko2 checkout. Linked worktrees use the shared target in `AGENTS.md`.

```sh
cargo build --locked -p raiko2-prover --no-default-features \
  --features etna-host,chain-spec-json --example prepare_etna_request
```

Set `ETNA_PREPARE_BIN` to the resulting executable. Use a private, per-job
working directory and fresh output paths. Operator configuration supplies the
endpoint URLs, deployment identities and limits.

```sh
"$ETNA_PREPARE_BIN" \
  --request "$ETNA_JOB_JSON" --output "$ETNA_PACKET" \
  --l1-rpc "$ETNA_L1_RPC" --l2-rpc "$ETNA_L2_RPC" \
  --comet-rpc "$ETNA_COMET_RPC" \
  --l1-chain-id 32382 --inbox "$ETNA_INBOX" --staking "$ETNA_STAKING" \
  --unsettled-limit "$ETNA_UNSETTLED_LIMIT" --max-blocks 100 \
  --sgx-verifier "$ETNA_SGX_CHILD" \
  --sgx-url "$ETNA_SGX_URL" --proof-output "$ETNA_PROOF_JSON"
```

Use `--l2-witness-rpc "$ETNA_WITNESS_RPC"` for a separate [witness
endpoint](API.md#etna-witness-rpc). It defaults to `--l2-rpc`.
For an offline SP1 packet, replace the last two lines of the example
with `--sp1 "$SP1_CHILD"`. This mode requires the SP1 child verifier
and cannot submit to SGX. See [SP1 packet limits](etna-sp1.md#execute-the-range).

For the verified deployment, staking was
`0x1670010000000000000000000000000000010003` and the unsettled limit was `3600`.
`ETNA_SGX_URL` is the service base URL. The validation used
`http://127.0.0.1:19091` from the enclave host. A client elsewhere needs an
operator-configured reachable endpoint. `--max-blocks` defaults to 64. Without
the paired `--sgx-url` and `--proof-output` flags, the CLI writes the
native-verified packet and stops. A failed SGX call can leave the backend output
file present, so require successful process exit and a fresh proof output.
Carry the lander's deadline and shutdown signal into the process adapter. Cancel
and reap the child if the proving future is cancelled. The CLI reports failure
with a nonzero exit and diagnostics. Map failures into the existing lander
`ProofError::Temporary` and `ProofError::Rejected` categories in the adapter.

For an in-process Rust adapter, feature `etna-host` exposes
[`remote_prover::prepare_etna_request`](../crates/prover/src/remote_prover/etna_host.rs)
with explicit sources, policy and SGX child. It returns `Raiko2EtnaRequest`.
The CLI adds native acceptance and `Gaiko2Prover::prove_etna_request` for SGX.
Send the complete `raiko2-etna-request-v9` packet from `request.encode()?` to
`POST /prove/etna` with `Content-Type: application/octet-stream`.
JSON serialization alone omits the execution code and trie nodes.
The main service hosts the compact entry at `POST /v4/proof/etna`.
[HTTP contract](API.md#etna-range-tasks)

## Proof response and landing

The raw SGX HTTP response is `raiko2-proof-v1` with `status` and `result` or
`error`. The CLI proof output is the Rust [`Proof`](../crates/primitives/src/proof.rs)
object. Its `extra_data.sgx.landing_digest` matches the main task's
`data.etna.expected_statement_hash`. The main task's `data.etna.signed_input`,
CLI `Proof.input` and backend `result.input` hold the signature-domain hash:

```text
keccak256(abi.encode(bytes32("VERIFY_PROOF"), uint256(l2ChainId),
                     sgxChildAddress, bareLandingDigest, instanceAddress))
```

Decode the main task's `data.proof` or the CLI's `Proof.proof` to exactly 89 bytes.
The frame contains a big-endian `uint32` instance ID,
20-byte application address and 65-byte ECDSA signature (`r || s || v`, with
`v` 27 or 28). ID `0` is valid. The Rust sender checks framing, canonical
signature encoding and domain equality. Authenticate the signer with local
recovery and a registry check, or with read-only `verifyProof` calls to the child
and outer for the bare landing digest. L1 verifies the signature against the
registered instance. Retain the quote if collecting diagnostic CLI or backend
output. Bind cached proofs to
the configured child, chain and registered instance as well as the bare digest.
Read the child from operator configuration. `Inbox.proofVerifier()` identifies
the outer verifier slot and returned the mock in the December 3 snapshot.

Return `abi.encode(subProofs)` for a one-element
[`ComposeVerifier.SubProof[]`](https://github.com/taikoxyz/taiko-mono/blob/a494d6069acf2aaf4513a7f68a942b5898c31e5f/packages/protocol/contracts/layer1/verifiers/compose/ComposeVerifier.sol)
with `verifierId = SGX_RETH` (`4`) and `proof = raw89Bytes`. Pass this encoded
array to `Inbox.land(input, cutLeaves, proof)` and attach the original blobs in
the same order. Run the existing lander eligibility and fee checks before
submission. Confirm that the target Inbox uses the intended verifier before cutover.

The caller controls retries and selection. Retry transient failures on the
same immutable job while its origin, Q and resources remain usable. If Q becomes
stale or the state is no longer compatible, reprepare a new job through the
lander. The host preserves the caller's p/h/Q and original blobs. A proof can
be prepared for an unlanded parent, while landing requires an eligible retained
parent identity and the Inbox's current frontier checks. The existing lander
can reuse a proof when a newer checkpoint within the range matches its cut leaf.
Recheck eligibility before sending the original blobs and proof.

When the polled task ID and `data.etna.expected_statement_hash` match
the requested job, `data.status = "failed"` with
`data.etna.error_code = "resource_limit"` means that the range exceeded
proving capacity. An exact repost keeps this failure visible after a missed
poll. An automatic lander can refresh the checkpoint, halve the
range and rebuild the job, including its cut leaves, blobs and digest.
After any other failure of an SP1 job, repost the same job. The host then
continues a paid network request instead of starting another.
Stop with a diagnostic if a single block still exceeds capacity or the
operator requires an exact target. Do not shorten on a timeout, a generic
HTTP 413 or text in an error message. Upgrade both the host and lander to
use automatic shortening. Older hosts do not report this code.

For this cutover keep Q canonical and in the previous 256 L1 blocks at
inclusion. The Inbox source has a conditional EIP-2935 fallback to 8191 blocks.
The recorded simulation used the direct `BLOCKHASH` window. The host can link much
older anchors to Q with multiple EIP-2935 openings. Those links do not extend
Q's own landing window. Combine
the configured host/SGX block caps, the Inbox's batch cap and the independent
512 MiB packet and 64 MiB metadata limits when selecting ranges. [Detailed integration](etna-client-integration.md)
