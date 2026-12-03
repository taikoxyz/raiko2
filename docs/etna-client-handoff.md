# Etna SGX client handoff

The `taiko-client-rs` lander can implement `ProofProvider` using the main
Raiko2 service. Submit one compact immutable range job to `POST /v4/proof/etna`
and poll `GET /v4/tasks/{id}`. Raiko2 collects the witnesses, checks complete
native acceptance and submits to SGX. The client composes the returned raw SGX
proof for its existing lander. See the [HTTP contract](API.md#etna-range-tasks)
and [PR #305](https://github.com/taikoxyz/raiko2/pull/305).

The current PoC authenticates L1 ancestry with SSZ (or direct identity when an
anchor equals Q). Raiko2 fetches that witness during preflight; the compact
client request stays unchanged. ParentHash/EIP-2935 ancestry compatibility and
specification alignment are deferred until after #305 merges. See the
[declared profile and follow-up](etna-client-integration.md#l1-ancestry-profile).

PR #305 delivers basic Etna acceptance and SGX integration. Etna zkVM guest
entrypoints and RISC0/SP1 backend integration are a subsequent PR; any existing
Unzen ELF/provenance refresh is compatibility work for the shared execution
stack and does not make Etna ZK proving available.

## Verified devnet deployment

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

The live Inbox still points at MockProofVerifier. The Inbox update and live
blob landing remain cutover work. The [deployment evidence](etna-sgx-verifier-readiness.md)
records registration and the earlier fork landing simulation. Verify the genesis
identities when configuring endpoints because this devnet has reused chain IDs
after a reset.

## Client adapter

1. Implement `ProofProvider::prove(&ProofRequest)` where `ProofRequest.batch` is
   the immutable `PreparedBatch`. The lander CLI currently selects
   `DummyProofProvider`. Add an explicit opt-in provider mode there, preserving
   the lander's scheduler, nonce journal, range/Q selection and send path.
   [Proof trait](https://github.com/taikoxyz/taiko-mono/blob/5fb74db9a03c1a79e63e975269c942bfb72083cc/packages/taiko-client-rs/crates/lander/src/proof.rs)
   · [Lander CLI](https://github.com/taikoxyz/taiko-mono/blob/5fb74db9a03c1a79e63e975269c942bfb72083cc/packages/taiko-client-rs/bin/client/src/commands/lander.rs)
2. Project the existing batch to `EtnaHostRequest` below. Reuse the lander's
   original sidecar and canonical V6 encoder output. Submit
   `{"proof_type":"sgx","job":<compact job>}` to the main Raiko2 endpoint.
   Save the returned task ID and poll it within the lander's deadline.
3. On completion, compare `data.etna.expected_statement_hash` with
   `batch.statement_hash`. Read the raw SGX proof from `data.proof`,
   check `data.etna.signed_input` against the configured signature domain, and
   authenticate the registered signer as described below. Return the ABI-encoded
   outer proof as `Bytes` through the trait. The existing `land_calldata` and transaction
   builder supply the original input, cuts and sidecar.
   [Runner](https://github.com/taikoxyz/taiko-mono/blob/5fb74db9a03c1a79e63e975269c942bfb72083cc/packages/taiko-client-rs/crates/lander/src/runner.rs)
   · [Transaction builder](https://github.com/taikoxyz/taiko-mono/blob/5fb74db9a03c1a79e63e975269c942bfb72083cc/packages/taiko-client-rs/crates/lander/src/tx.rs)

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
`checkpoint_hash`), `parent_comet_hash` (`checkpoint_comet_hash`) and
`forced_inclusion_head_before` (`forced_inclusion_head`). Set `blob_hashes` from
`batch.blobs.versioned_hashes` and `cut_leaves` from `batch.leaves`. Set
`l1_reference_block_hash` to the hash of the raw Q header used in the batch's
statement, the first entry of `batch.reference_headers`. Confirm that its block
number matches `batch.input.l1ReferenceBlockNumber`.
[PreparedBatch](https://github.com/taikoxyz/taiko-mono/blob/5fb74db9a03c1a79e63e975269c942bfb72083cc/packages/taiko-client-rs/crates/lander/src/types.rs)

The `statement.input` object uses the seven fields below, in the order of the
static Solidity `LandInput` tuple. Decode any existing ABI-encoded batch input
as 224 bytes and write the object fields to compact JSON.

| JSON field | Solidity type |
| --- | --- |
| `parent_height` | `uint256` |
| `last_height` | `uint256` |
| `last_block_hash` | `bytes32` |
| `last_comet_hash` | `bytes32` |
| `last_state_root` | `bytes32` |
| `l1_reference_block_number` | `uint256` |
| `forced_inclusion_head` | `uint256` |

Emit unsigned words as `0x`-prefixed quantity strings such as `"0x0"`. Emit
addresses, hashes and byte strings as `0x`-prefixed fixed-width hex, including
leading zeros. Preserve full-width ABI words. The covered interval is `(p,h]`
with `p < h`, uint48 heights and exactly `h - p - 1` strictly interior leaves in
height order. Each leaf commits the height, EL hash, Comet hash and FI cursor.
For this FI-disabled profile, require `head == tail` in the landing snapshot
and preserve the cursor through the range. Use the existing client [statement and cut encoding](https://github.com/taikoxyz/taiko-mono/blob/5fb74db9a03c1a79e63e975269c942bfb72083cc/packages/taiko-client-rs/crates/lander/src/statement.rs).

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
  --request "$ETNA_JOB_JSON" --output "$ETNA_BACKEND_JSON" \
  --l1-rpc "$ETNA_L1_RPC" --l2-rpc "$ETNA_L2_RPC" \
  --comet-rpc "$ETNA_COMET_RPC" --beacon-rpc "$ETNA_BEACON_RPC" \
  --l1-chain-id 32382 --inbox "$ETNA_INBOX" --staking "$ETNA_STAKING" \
  --unsettled-limit "$ETNA_UNSETTLED_LIMIT" --max-blocks 100 \
  --sgx-verifier "$ETNA_SGX_CHILD" \
  --sgx-url "$ETNA_SGX_URL" --proof-output "$ETNA_PROOF_JSON"
```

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
Only the complete `raiko2-etna-request-v1` packet is accepted by `POST /prove/etna`.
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
the outer verifier slot and still returns the mock on this live Inbox.

Return `abi.encode(subProofs)` for a one-element
[`ComposeVerifier.SubProof[]`](https://github.com/taikoxyz/taiko-mono/blob/a494d6069acf2aaf4513a7f68a942b5898c31e5f/packages/protocol/contracts/layer1/verifiers/compose/ComposeVerifier.sol)
with `verifierId = SGX_RETH` (`4`) and `proof = raw89Bytes`. Pass this encoded
array to `Inbox.land(input, cutLeaves, proof)` and attach the original blobs in
the same order. Run the existing lander eligibility and fee checks before
submission. The Inbox needs its authorized implementation update to use the
outer verifier before genuine cutover testing.

The caller controls retries and selection. Retry transient failures on the
same immutable job while its origin, Q and resources remain usable. If Q becomes
stale or the state is no longer compatible, reprepare a new job through the
lander. The host preserves the caller's p/h/Q and original blobs. A proof can
be prepared for an unlanded parent, while landing requires an eligible retained
parent identity and the Inbox's current frontier checks. The existing lander
can reuse a proof when a newer checkpoint within the range matches its cut leaf.
Recheck eligibility before sending the original blobs and proof.

For this cutover keep Q canonical and in the previous 256 L1 blocks at
inclusion. The Inbox source has a conditional EIP-2935 fallback to 8191 blocks.
The recorded simulation used the direct `BLOCKHASH` window. The composer's
8192-slot beacon history ring is a separate anchor-to-Q witness limit. Combine
the configured host/SGX block caps, the Inbox's batch cap and the independent
64 MiB backend body limit when selecting ranges. [Detailed integration](etna-client-integration.md)
