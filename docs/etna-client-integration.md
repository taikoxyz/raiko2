# Etna client to Raiko2 integration

Start with the [Etna client handoff](etna-client-handoff.md) for the compact
job and the main-service HTTP `ProofProvider` adapter. The
[December 3 live runs](#main-service-live-proof-2026-12-03) proved fresh
15- and 29-block jobs through compact HTTP admission and the shared task lifecycle.
The dedicated devnet verifier stack accepted the proof from its Intel/DCAP
registered instance (ID `0`). The [December 2 deployment record](etna-sgx-verifier-readiness.md)
covers the earlier 35-block proof and frozen-state Inbox landing simulation.
That snapshot used MockProofVerifier on the Inbox. Recheck the target chain
before testing the new format.

The dated capture sections below preserve evidence from earlier development
checkpoints. Their earlier verifier-domain, registration and deployment status
applies to those captures.

## Current Etna landing format

Raiko2 targets the [merged Etna Inbox](https://github.com/taikoxyz/taiko-mono/blob/2b0a23fc86206d80e86ce432fcce9276f3d5cd1a/packages/protocol/contracts/layer1/etna/impl/EtnaInbox.sol#L565-L581).
The 15-word statement binds the L2 chain ID through `configHash` and the Q height
through the hash of Q's header. The caller still supplies both values. The guest
checks both openings before accepting the digest. The six-field `LandInput`
and three-word cut leaves retain their layouts. The final word is Keccak-256 of
the concatenated leaves in height order, including the empty string for one block.
The [matching lander](https://github.com/taikoxyz/taiko-mono/blob/8829e46586ac1a39de834cf1d8988ba0c1abda40/packages/taiko-client-rs/crates/lander/src/statement.rs)
computes the same digest. Discard jobs prepared for the earlier layout.

The compact schema tag stays v1. Omit the old forced-inclusion heads and
regenerate jobs from the new two-item `[block, anchor]` envelopes. The DA
codec remains V6. [ENC-A-21a](https://github.com/taikoxyz/taiko-mono/blob/6bfde5a18785a7c64e676ac121e5a5471f2da851/packages/protocol/docs/etna/SPEC.md#L749-L754)
limits the entire anchor item to 262,144 bytes, including its outer RLP list
header. Check this limit before decoding the witness, independently of the
envelope size. Each cut hashes the interior height, EL hash and Comet hash.
The host derives no FI cursors. The shared blob source must have its legacy
`is_forced_inclusion` flag clear.

The internal-devnet HTTP path uses SGX, and [SP1](API.md#sp1-ranges) when the
operator enables it. The [offline SP1 prover](etna-sp1.md)
uses the same v9 packet and the same dedicated Etna programs. Existing
`shasta` API and pipeline names cover the Unzen path. Etna reuses its execution,
witness, signer, quote and response infrastructure with an explicit Etna request
because the statement and consensus inputs differ.

Historical source baseline: Raiko2 draft PR #305; client PR #22280 at `87f95412`; design PR #22425
at `4bb5cff1`; protocol PR #22286 at `9b8d5b4c`. These are development sources,
not a frozen release or a deployed verifier claim.

The shared `etna-core` revision `0c7755c86` uses five generation origin words.
The fifth holds only `maxAnchorAge` in the low 48 bits, at least 1,152 seconds.
The guest rejects reserved high bits, including the former paired timing
encoding. Each generation snapshots the implementation's immutable age limit.
At Q the host and guest open the generation and config hash in slots 251 and
252 and the current generation's five words in mapping 258. After recovery
they also open the first two words of generation zero for S and its L1 block.
A zero L1 block means the deployment start has yet to be written.

The deployment records below refer to earlier devnet snapshots. The host
still checks the configured genesis because L1 chain ID 32382 has survived
resets. Refreshing the history witness alone does not update the supported
genesis, contract layout or execution rules.

## L1 ancestry profile

The lander chooses Q. Its number and hash are bound to the existing landing
statement. The host collects each distinct covered anchor once, then walks
backwards from Q through the anchors in descending height order. A newer
anchor supplies the starting point for the next segment. This shares every
verified link and keeps all intermediate headers private to the proof.
The guest returns the covered headers in increasing order and checks exact
range coverage, the generation boundary and each L2 anchor state root.

Under [PROOF-6.2-34/34a](https://github.com/taikoxyz/taiko-mono/blob/4ef2a53485a42240ac57099fc2dfa6fcd7a188be/packages/protocol/docs/etna/SPEC.md),
the guest starts with the original RLP of Q and checks its Keccak hash.
An anchor equal to Q needs no additional opening. Every lower step from
authenticated block N to block n must satisfy one of these conditions.

- For a direct parent, N = n + 1 and the source parent hash equals the
  Keccak hash of the target header.
- For a history link, 1 ≤ N − n ≤ 8,191. An account proof under N's state
  root opens the [EIP-2935](https://eips.ethereum.org/EIPS/eip-2935) contract
  at the specified address with the required runtime code hash. A storage
  proof under that account's root opens slot `n % 8191` to the target header
  hash encoded as a storage integer. The target's authenticated state root
  then supports the next jump.

For example, a 100,800-block gap takes 12 full windows and one 2,508-block
jump. Only the source and target headers and the required trie paths are
needed. Intermediate roots are never accepted from the host on their own.

### Operator requirements and migration

- After a reset, drain old tasks and pin `[prover.etna].l1_genesis_hash`
  from trusted deployment records before accepting jobs on the new chain.
- Provide `eth_getBlockByNumber` and `eth_getProof` with a canonical
  block-hash selector for proofs. The host prefers `debug_getRawHeader`.
  If the node reports method not found (`-32601`), the host reconstructs
  the header from the selected block or uses `eth_getBlockByHash` for
  intermediate links. The height and the hash of the encoded header
  must match the requested block. Keep raw header support for fork fields
  the JSON decoder cannot encode.
- For a two-week target,
  retain headers and historical **proof-capable trie data** for at least
  14 days plus preparation and retry headroom. Test actual historical
  openings at the required heights. Flat state or a current-state proof alone
  does not establish this capability. Anchor Inbox state proofs still apply.
- A generation may retain an older fallback key list for longer than this
  window. Keep indexed `FallbackKeysUpdated` logs from Inbox initialization
  and allow `eth_getLogs` ranges of 10,000 blocks. Even archive state can
  miss a list replaced later in the recovery block. By default the host
  tries pinned state first, then pages backward by Inbox address and list
  hash. If the node reports that the origin block is missing or pruned,
  the host searches from Q. A failed header RPC, an invalid header or a
  missing or mismatched key list fails preflight. Check `prepare_timeout_ms` against
  the oldest required list and remove any explicit
  `max_fallback_log_blocks = 0` to enable this recovery path.
- The host uses adjacent parents directly and otherwise tries the longest
  jump up to the next requested anchor. A nonstandard runtime or explicit
  JSON-RPC error permits a parent walk for the rest of that segment if it
  fits. Invalid openings, uninitialized history slots and failed proof
  transport still fail preflight. The host never moves Q.
- When a parent walk needs at least four intermediate headers, the host
  fetches candidates by height in batches of up to four. It finishes each
  batch before starting any hash-pinned fallback so other requests keep
  making progress. It checks each header in descending order against the
  verified child's parent hash.
  If selection by height fails or selects a different fork, the host reads
  the expected hash directly. Once a candidate matches that hash, a failure
  to read or validate its header stops preflight.
- The current policy counts 1,024 header occurrences including Q and 65,536
  MPT nodes across both paths. A parent-only witness fits at most 1,023
  edges, or 1,022 when an anchor repeats Q. At 12 seconds per block that
  covers about 3.4 hours. Long gaps require working historical proofs and
  initialized slots. Q's landing freshness remains a separate L1 check.
- Drain pending backend work before upgrading the host, Etna SGX service and
  worker together. Regenerate stored packets. A v9 reader rejects v8 packets
  and a route probe cannot distinguish versions. The packet schema is
  `raiko2-etna-request-v9`. The task policy domain is `raiko2-etna-devnet-v7`.
  Reposting a v6 job creates a distinct task so the SGX worker checks the
  embedded commits before issuing a new proof. Old task IDs retain their
  original meaning.
  The 2 MiB compact job limit, landing digest and response frame stay the same.
  Check the enclave identity and the [SP1 range key](etna-sp1.md#landing-contract)
  before rollout.
- The dated SSZ and SGX captures below document the earlier v1 path.
  The new [mainnet fixture](../crates/protocol-etna/tests/fixtures/l1-history/README.md)
  exercises execution history independently of a devnet deployment.

## Main service live proof (2026-12-03)

A fresh compact job submitted to `POST /v4/proof/etna` completed in **30.209 s**
including witness acquisition, full native acceptance, hardware SGX, and proof
retrieval from `GET /v4/tasks/{id}`. The test used an isolated loopback host with
memory storage and the existing registered SGX service. The exact duplicate
returned the same task ID. The service rejected unauthenticated admission and
submission of the compact body at the Unzen proposal endpoint.

| Evidence | Value |
| --- | --- |
| Caller range and snapshot | `(28520,28535]`, Q `13553`, snapshot `13554` |
| Range contents | 15 blocks, 45 published transactions, 1 original blob, 14 cut leaves |
| Task ID | `task_af0c8db849c662f50122ac5700c4b7489e995d47066dd858d0bd609e728cc787` |
| Bare landing digest | `0x1fac82d625b1e1cae5248571700728c31a08312767cb53debdfffcab6e3577b2` |
| SGX signature-domain hash | `0x4d6738604acc6184cf7c700a91dfbca0deb888f226f704fc9ecc27c4a7acaf75` |
| Verifier call block | `13577`, hash `0xdad9cd83a2b07d08a7d5a6c1be623b05ddbd9249772a009e64cdb291f9cd731f` |

The 89-byte proof had instance ID `0`. Signature recovery matched its registered
application address `0x3a4cfc3064d87183054a88aed7af66c4f24f4c5e`. Read-only calls
to the actual SGX child and outer accepted the proof at the recorded L1 block.
A changed statement, instance ID or signature reverted. This run made no L1
state changes. The [main API contract](API.md#etna-range-tasks) describes the
request, task persistence, and proof fields.

### Final-binary stage accounting

The first live run exposed an inflight gauge imbalance. The Etna task wrapper
claimed the prove stage's tracking key before the actual prove stage started.
The fix reports each actual stage and assigns a terminal input rejection to
preflight. The focused regression failed before the fix and passed after it.
Independent checks passed 387 server tests and 390 shared-crate tests.

A fresh `(28575,28604]` job at Q `13585` covered 29 blocks, 72 published transactions
and 28 cut leaves. The final SDK-free server completed admission, preflight,
native validation, encoding, SGX proving and polling in **40.218 s**.

| Evidence | Value |
| --- | --- |
| Server binary SHA-256 | `70c463d28f4714115919017bc284b289196988d0fd70534b811cf2fe5589b95b` |
| Task ID | `task_e06b2b37b7f72bc545f00df18e246e4be8d6eea0a3a20ce771fa689fdde0dd10` |
| Bare landing digest | `0xbe6f639f032f106849cc0f0ad08e65777127eaefba6493392a90f1b6e7e540bf` |
| SGX signature-domain hash | `0xf6ea3815611a8b78c53515393d9a5b1bd8a1d741cb34b390e53b70753b0737fa` |
| Verifier call block | `13607`, hash `0xb4936fe358b8c659f1249f958a8e8b6afb81d01efae49b64f8d488c92df16bf2` |

Each of preflight, validation, encoding and proving started once, completed
once, and had zero inflight tasks at readback. The 89-byte proof recovered the
registered application for instance ID `0`. The actual child and outer
accepted it by `eth_call`. Changed statement, instance ID and signature cases
reverted. The live Inbox still used its mock verifier and the run sent no L1
transactions.

## Captured devnet native replay (2026-12-01)

The unchanged acceptance relation passed a real continuous range `(7650, 7750]`
on L2 167001 / L1 32382, after first passing a two-block range `(7650, 7652]`.
The capture used the production client `BatchBuilder` at `4864d39f`, with the
Raiko2 acceptance implementation at `0ea5885a`. No Engine calls, signer, enclave,
transaction submission, guest rebuild or image build were used.

The 100-block request preserves all original native block protobufs, required
certificate bytes, ordered DA blob and client statement hash. It supplies real
`debug_executionWitness` resources, parent-hash-pinned EIP-1186 proofs for 258
staking slots per block and complete 256-header ancestor windows. The single
anchor used by all covered blocks is 3534; genuine beacon SSZ openings bind it to
Q 3852, hash
`0x77f1a0bd1b0f3044654d6402ac0bfda805b3f814bc199dd4af34d69ccaa6755a`.
One reference state supplied 21 shared SSZ helpers. Parent consensus and Inbox
origin/context witnesses are included; empty-FI checks remain enabled.

The verified landing digest exactly matches the client job:
`0x9f3654c09e1b649de27075be6cb155cb885d1b57430ad7b58db06d5d7250a7b6`.
The request JSON is 42,183,548 bytes (below 64 MiB), SHA-256
`a0cac98f9d89a11b3e9073dfb8ffe4616c84e44ec300d9991e97c6477b627418`.
Independent verification replayed the exact 100-block request and rejected all
seven mutations: missing final QC, missing original block, corrupt blob, missing
SSZ helper, altered execution root, wrong expected digest and missing execution
bytecode. The last case reaches strict replay and fails the blockhash system call
with a missing-bytecode error. None failed merely during deserialization.
The scratch capture/assembly tools and raw RPC evidence remain external test
artifacts; a maintained client `ProofProvider` adapter is still required.

Replay an acquired canonical request without keys or network access:

```bash
cargo run --locked --offline --profile dev -p raiko2-sgx-runtime \
  --example verify_etna_request -- \
  --request "${ETNA_REQUEST}" --max-blocks 100 --l1-chain-id 32382 \
  --inbox 0x3b5C873F4B22C96D835D0D15fD6d1b132A068C05
```

Set `ETNA_REQUEST` to a current binary v9 packet. Linked worktrees should use the shared
Cargo target described in `AGENTS.md`. The example pins the operator's L1 chain
and Inbox, bounds the input before deserialization, invokes the same full
`verify_sgx_range_input_acceptance` function as the SGX runtime and compares the
result with `expected_statement_hash`. For a saved service response, also pass
`--response reply.json --instance-id "$ID" --signer "$SIGNER" --verifier "$SGX_CHILD"`.
Obtain all three identity values independently from the target deployment.
The example reports `signature_verified: true` only after matching the signer,
instance, public input and signature. Verify the quote, registration and
on-chain acceptance separately. The historical request's
verifier address is the devnet's configured mock and is not an SGX subverifier.

All 100 blocks have zero user transactions and zero `gasUsed`, with a distinct
state root after every block. This exercises Etna system calls and state replay,
not user-transaction throughput. The capture covers one inherited anchor, not
an anchor change or historical-summary recovery. This historical packet carried
full headers in `executions[].ancestor_headers` and left `ExecutionWitness.headers`
empty. See the [current packet format](#http-boundary) for v9.

## Captured-range hardware SGX replay (2026-12-02)

Historical pre-#309 replay in the earlier mock verifier domain.

A clean archive of Raiko2 source `2e467e52c0ca5ce9a5128ff72bc100cd4f3e8a65`
was built with the canonical `Dockerfile.sgx` and documented local SGX Compose
flow. No registry push or ZK guest build was performed.

- Local image: `raiko2-sgx:etna-2e467e52-local`.
- Local immutable image ID:
  `sha256:28d41c5c438d5f7df0c36c955e12a66e89a8d0def303e4cd335828cb5d6362d8`.
- Isolated service: `raiko2-etna-sgx`, loopback `http://127.0.0.1:19090`,
  `mode=tee`, `fork=etna`, configured maximum 100 blocks. Existing provider
  services and state were preserved.
- Fresh bootstrap generated instance
  `0xf2c82aa0d59c75248648c4a5fa77eec70b52f42b` inside the enclave. Local instance
  ID 1 is not an on-chain registration. This image uses a disposable local enclave
  signer, not the official Taiko release signer.

The actual `Gaiko2Prover::prove_etna_request` HTTP sender submitted the typed
52,935,547-byte captured `(7650,7750]` request to `/prove/etna`. It returned an
89-byte proof in 2,601 ms, measured around the sender call. This is a single
zero-user-transaction replay, not a throughput or capacity benchmark. No live
range recapture, checkpoint admission, L1 transaction or landing was attempted.

This image predates main's #309 key-isolation fix. Its measurement and instance
are disposable local test evidence. **Never register this image or allowlist its
MRENCLAVE.** The fixed-runtime checkpoint below used new encrypted-mount state.

Independent public-only verification checked:

- The application secp256k1 signature recovers the bootstrap instance, with
  the expected 4-byte instance ID, 20-byte address and 65-byte signature frame.
- The bare landing digest is unchanged at
  `0x9f3654c09e1b649de27075be6cb155cb885d1b57430ad7b58db06d5d7250a7b6`;
  the signed verifier-domain input is
  `0x617bc3daca55f38f843f98f05f49e767ff4cea7210ecc97646d8d3865e49870a`.
- Both bootstrap and response SGX quotes bind the same instance and match the
  image's non-debug MRENCLAVE
  `cd69d2437ae8dbc0c086dcbf7bb3acbf48de5bca8ecb22895e6f3f0c37f296d0`
  (**never register or allowlist this pre-#309 measurement**) and MRSIGNER
  `7c0910bb5f601e10569ad270b7922476fdf320001e2d2d60bf283643f57d86f8`.
  Their P256 self-signatures and QE key/auth-data hashes verify. This does not
  establish the Intel PCK/DCAP collateral chain, TCB status or registration.
- All 11 public-response mutations were rejected by the independent checker,
  covering signature, verifier domain, instance, input, quote binding,
  measurements, quote signature and truncation. These are offline checker
  negatives, not additional enclave requests.

The typed request SHA-256 is
`4ab788575f0c8ab769bb709521ca0e81e3b6be659a4a4d09b879e6d68e508a51`;
the returned public Proof JSON SHA-256 is
`8a82e8d7f275d277af240560cfd899006b2f893451d51a2982355780e7cb9c9f`.
This request used the captured MockProofVerifier domain. The later deployment
used a separate job and new SGX child domain for registered proof verification.
See the [registered devnet evidence](etna-sgx-verifier-readiness.md).

## HTTP boundary

Run the existing SGX service with `--fork etna` and its registered Etna instance
ID. The execution profile is a built-in devnet, 167001 or 167100, with Etna active
throughout the supplied range, a fixed 45,000,000 block gas limit and ruleset 0.
No request-supplied arbitrary chain specification is accepted. A switching-start
range still needs the correct compiled deployment constants; an absent profile
is rejected. The generic acceptance verifier supports trusted switch profiles.

`POST /prove/etna` accepts `application/octet-stream`. Use
[`Raiko2EtnaRequest::encode` and `decode`](../crates/guest-common/src/etna/wire.rs)
for both SGX and [offline SP1](etna-sp1.md#execute-the-range). Use `decode_owned`
to retain code and node slices from an owned input buffer. Both paths use ASCII
`ETN9`, one JSON metadata frame, one raw frame per unique execution code and one
raw frame per unique execution trie node, in that order. The metadata and code
frames start with their byte length as a little-endian `u32`. A node frame starts
with a little-endian `u64` length, and zeros pad the RLP to a multiple of 8 bytes.
The guest hashes only the RLP and ignores the padding. The host and both
backends allow 512 MiB total with at most 64 MiB for the magic and framed
metadata. Only the raw code and node frames can use the additional space.

The [Etna witness RPC](API.md#etna-witness-rpc) fetches code by hash and
reuses verified preimages within a range. Rust callers upgrading from the
first v7 build should use `encode()` in place of `encode_sp1()` and
`decode_owned(packet)` in place of `decode_sp1(packet)`. The shared
`RAIKO2_ETNA_MAX_REQUEST_BYTES` replaces `SP1_ETNA_MAX_REQUEST_BYTES`.

The JSON metadata contains the following fields.

- `schema`: `raiko2-etna-request-v9`.
- `payload.input` carries the statement, native commits, fallback lists, parent
  bootstrap and state proofs. Each `range.blocks` entry contains only
  `comet_header` and `execution_header`. The guest verifies the corresponding
  canonical protobuf in `consensus.original_blocks`, checks the execution item
  against the ordered blob payload and replays the exact committed transaction
  bytes. Supplying `comet_transactions` or `execution_transactions` is an error,
  even for an empty list.
- `payload.data_source`: existing `InputDataSource`, including original ordered
  blobs, KZG commitments and proofs.
- `payload.executions` contains one `witness` per covered block in height order.
  Each `witness.headers` must be empty.
- Each `executions[].code_indices` lists zero-based code indices for that block.
  The first occurrence of each new index must be the next consecutive number
  starting at zero. This determines the exact number and order of code frames.
  Even single-block requests must leave `witness.codes` empty. The in-memory
  `shared_codes` pool is absent from JSON. Missing or trailing frames fail decoding.
  The guest hashes each pool entry and exposes only the referenced entries to
  that block. Account code hashes still come from authenticated state.
- `executions[].witness.state_indices` refer to the unique trie nodes of the whole
  range. Encoders sort these nodes by hash, which keeps guest execution cheap. The
  largest index determines the number of node frames and cannot exceed the number
  of listed indices. Every `witness.state` must be empty and the in-memory
  `shared_state_nodes` pool is absent from JSON.
  The L1 state proofs in `payload.input.consensus` keep their nodes in the JSON.
- `payload.ancestor_headers` contains the `min(parent_height, 255)` full L2 headers
  immediately before `payload.input.range.parent_execution_header`, oldest first.
  At genesis the list is empty. Replay checks the numbers and hash links through
  the authenticated parent and appends each verified block. A shorter list that ends
  at the same header is valid only if no block reads the hash of an older block, so
  clients send the complete list. Replay fails instead of returning a wrong hash.
- `payload.staking`, `payload.unsettled_limit`: configuration preimage, checked
  against the statement and proven Inbox state rather than trusted as settings.
- `payload.verifier_address`: concrete SGX subverifier, not the compose/router
  address. A mismatching address produces a signature the intended L1 verifier
  cannot accept.
- `payload.expected_statement_hash`: immutable client job identity, compared
  with the digest returned after complete range verification.

The SGX worker also limits JSON metadata to 8,388,608 opening brackets,
opening braces and commas combined, including punctuation in strings.
Raw code and node frames count toward the packet byte limit only. A packet within
both byte limits can still receive HTTP 413 `RESOURCE_LIMIT`.
See [handling capacity failures](etna-client-handoff.md) for range selection.

The operator independently sets the range block
limit through `serve --etna-max-blocks N` or `RAIKO2_SGX_ETNA_MAX_BLOCKS=N`.
The default is 64; select 100 explicitly for the 100-block PoC. CLI takes
precedence over env; zero, malformed and overflowing counts are rejected for Etna.
The Etna environment variable is ignored when serving another fork.
The resolved limit is logged at startup and passed to the acceptance verifier;
requests cannot supply a larger limit. `/prove/etna` is mounted only in Etna mode.
One request at a time is admitted before body parsing; another receives 503
`PROVER_BUSY` without buffering its body. Verification runs on a blocking worker
and retains admission if its HTTP caller disconnects. The body-read deadline is
30 seconds (408 `BODY_TIMEOUT`), separate from verification duration. Oversized
bodies return 413.
The Gramine manifest individually allows
this environment variable; container launchers must also forward it when using env.

Other budgets remain independent: native block bytes at 2 MiB, standalone commit
bytes at 512 KiB, private envelope bytes at 1,500,000, L1 headers at 1,024 and history
proof nodes at 65,536. The execution-item codec retains its separate 124,000-byte
limit. Raising the block limit does not guarantee a maximally sized range fits
these budgets. These are service resource limits, not changes to consensus validity.

The existing `raiko2-proof-v1` response envelope is reused. `result.proof` is the
raw 89-byte SGX subproof, with the quote supplied separately. `result.input` is
the **SGX signature-domain hash**, not the bare landing statement. It hashes five
ABI words: `VERIFY_PROOF`, L2 chain ID, concrete SGX verifier, landing digest,
actual instance address. The existing generic `hash_public_input` implementation
and signature/quote provider are reused. The client wraps this subproof according
to its selected on-chain verifier; a raw subproof is not a complete compose proof.

Requests must pass complete DA, L1 ancestry, EVM, QC and context verification, including
origin, per-anchor generation/checkpoint/U/rules, exact timestamp, anchor age,
fixed gas/mix hash and applicable switch-start checks, before the worker signs
or requests a quote for the job. The worker loads its session key at startup.
Carried anchor `inboxWitness` bytes must prove exactly six ordered storage
slots under the anchor root (`251, 253, 254, 255, 256, 260`).
A parent-only committee opening uses slots 255 and 256.
The statement's domain, retained parent record and canonical Q identity are also
bound by L1's recomputed public input. Raiko2 does not add a second RPC approval
of those public words, collect QCs, choose Q or submit transactions.

### Local paging regression

Set `PACKET` to an existing single-block v9 fixture and `OUTPUT` to a fresh
file path. The test serves the nodes and code over loopback, checks code reuse
on a second read and rebuilds the packet with the original metadata.

```sh
ETNA_V9_PACKET="$PACKET" ETNA_V9_OUTPUT="$OUTPUT" \
  cargo test --locked --offline -p raiko2-provider --features etna-host --lib \
  network::witness::pages::tests::signed_packet_over_loopback -- --ignored --exact --nocapture
cmp "$PACKET" "$OUTPUT"
```

## Caller-owned range jobs and host preflight (2026-12-02)

The caller selects the exact interval `(p,h]` and Q. Raiko2 does not select a
latest checkpoint, change the requested end or submit the landing. The current
guest relation is conditional on the supplied parent identity: it checks the
parent EL/Comet hashes, full ancestry, execution, consensus and L1 context. It
does not require an L1 storage proof that p has already landed. An optional host
checkpoint lookup is advisory. L1 authenticates the exact public starting
identity when accepting the landing; checking a height alone is insufficient.
Under the current Inbox ABI, the proof origin must have an eligible retained
record at landing time. An arbitrary unlanded parent can be proved in advance,
but does not thereby become a landable checkpoint.

Two layers are intentionally distinct:

- `EtnaHostRequest`, schema `raiko2-etna-host-request-v1`, is the compact host
  job type in `crates/pipeline/src/forks/etna/job.rs`. Its only
  fields are `schema`, `statement: LandStatementInput`, `original_blobs` and
  `expected_statement_hash`. The statement is the single location for p/h/Q,
  endpoint hashes, cuts and domain. RPC endpoints, supported deployment,
  staking/U, verifier and budgets belong to resolved operator configuration.
  Original blobs are required because Etna proving precedes landing: there is
  no already-published Unzen proposal event from which to fetch this exact DA.
  `validate` checks the cheap job shape and digest; `prepare_data_source` binds
  the original ordered bytes to their versioned hashes and uses the existing
  KZG helpers to produce guest resources. These are not proof-verification calls.
- `Raiko2EtnaRequest` remains the complete internal prover-backend packet accepted
  by `POST /prove/etna`; it contains all execution/consensus/history witnesses.
  The caller need not manually assemble those witness arrays for the host job.

`collect_etna_execution_resources` in `crates/pipeline/src/forks/etna` reuses the
existing `Provider` batch methods. It fetches one initial window of headers
through the parent and full blocks for the covered heights. It checks numbers,
links and endpoint hashes, collects execution witnesses and supplements
parent-state paths. For execution height H the storage proof provider reads
H-1. The host canonicalizes nodes and clears `witness.headers`. Strict replay
checks whether the resources suffice.

`Gaiko2Prover::prove_etna_request` is the explicit SGX remote sender. Construct it
with `new_for_proof_type(..., ProofType::Sgx)`; SGXGETH is unsupported for this
path. It reuses the configured HTTP client, timeout and response envelope, sends
only to `/prove/etna`, enforces the body limit and checks the returned SGX frame
and signature-domain input against the requested landing digest, chain, verifier
and embedded instance address. `Proof.input` stays the SGX signature-domain hash;
`Proof.extra_data["sgx"]["landing_digest"]` retains the bare landing digest.
These response checks do not authenticate enclave registration or attestations;
the actual SGX/L1 verifier remains authoritative.

Independent regression reconstructed the real `(7650,7750]` input with Q3852
from the compact 270,140-byte host job and original RPC captures. All 100 collected
execution resources match the earlier complete request. The typed backend JSON
is 52,935,547 bytes under the then-current 64 MiB limit, and unchanged native
acceptance returns the same client digest. Twelve independent host/collector
mutations reject. Unit tests cover the SGX sender using a local mock response;
the separate hardware run above also exercises that sender against the actual
local enclave.

The main service mounts compact admission at `POST /v4/proof/etna` with
`[prover.etna]` enabled. The range has a typed task identity and uses the
existing durable task lifecycle. Poll it at `GET /v4/tasks/{id}`. See the
[main endpoint contract](API.md#etna-range-tasks). Q-free intermediate proofs
and Merge/Lift remain separate work.

## Witness availability versus service wiring

The captured 100-block range has all required witnesses. Existing execution,
EIP-1186, Comet and beacon APIs supplied a complete packet that passed native
and hardware-SGX verification. The sample does not establish availability for
every range, anchor change, switching start or historical-data window.

The client supplies the compact job to the main endpoint. The host fetches
witnesses, checks native acceptance and submits the complete
`Raiko2EtnaRequest` to the dedicated backend at `POST /prove/etna`.
The caller continues to select p/h/Q and the original blobs. The checklist
below describes the backend data flow.

`Gaiko2Prover` is also the name of Raiko2's shared Rust HTTP adapter; its name does
not imply a call to the external Go `gaiko2` service. This Etna method selects
`ProofType::Sgx` and the Rust/reth SGX runtime. The external geth SGX provider needs
its own Etna implementation before supporting `SgxGeth`, but it is not required
for this single-reth-SGX PoC. See the
[verifier readiness checklist](etna-sgx-verifier-readiness.md) for the separate
L1 acceptance preparation.

## Cold compact-job acquisition check (2026-12-02)

A new cold experiment started only with the existing caller job `(7650,7750]`,
Q3852, original blob and expected digest. Prior complete packets, projections,
SSZ captures and execution witnesses were not inputs. Public network reads
supplied 100 execution witnesses, 355 linked ancestor headers, 101 Comet blocks
and commits, 100 parent-hash-pinned staking proofs and the parent anchor's Inbox
proof. Independent MPT checks authenticated 25,800 staking words, seven anchor
words and eleven Q origin/context words. Archived parent/current validator keys
and powers hash to the original parent header's current/next set commitments;
fallback keys match the authenticated anchor and origin hashes. Fresh beacon
reads produced one state, 21 shared helpers and nine payload siblings; independent
SSZ checks and 30 mutations passed. KZG material was regenerated from caller blobs.

No necessary node API was demonstrated missing. Pruned old `/val_state` responses
are not a guest requirement: archived `/validators` supplies the required parent
set preimages and both hashes checked successfully. The fixed 258-slot sample
is not a general dynamic supplemental-target derivation test.

**Historical experiment:** the full automatic compact-job-to-native/SGX flow
did not complete at that checkpoint. The new maintained host composer below
replaces its external acquisition/assembly tooling.
Testing the existing landing-oriented `BatchBuilder` exposed two couplings:

1. It selects the current landed checkpoint and applies a current Comet-tip/U
   operational gate; that does not implement conditional caller-owned proving.
2. It scans backwards to find the parent block's carried anchor witness. The
   stopped historical diagnostic made 1,068 exchanges, including 524 blocks and
   commits, while the parent header already identifies anchor3534. Directly
   fetching that L1 header and its authenticated Inbox state took two reads.

The diagnostic explicitly pinned historical snapshot/head selectors and retained
upstream originals. It was not a production collector or a claim of current
landability. The resulting host-composer requirements were to preserve caller p/h/Q, reuse typed
fetching and validation APIs, obtain parent-anchor resources directly, derive
supplemental targets, invoke the existing execution collector, generate SSZ
witnesses and assemble the existing `Raiko2EtnaRequest`. Guest consensus/U/context
checks remain mandatory. The new resources were not fed into full native
acceptance or submitted to SGX in this experiment; the earlier complete-packet
hardware replay remains separate evidence.


## Maintained conditional host composer

Enable `raiko2-prover/etna-host` to use
`remote_prover::prepare_etna_request(&job, &sources, &policy, sgx_verifier)`.
`EtnaHostSources` injects the existing L2 execution `Provider`, exact-height
`EtnaCometSource`, exact-hash `EtnaL1Source` and `EtnaHistorySource`. The
composer returns the existing `Raiko2EtnaRequest`; native/guest acceptance
remains authoritative. The concrete verifier must be the SGX child, not the
Inbox's outer compose-verifier getter.

Native preflight, SP1 and SGX verify standalone commits for the last block and
each block whose successor has a different signing set (PROOF-6.2-17). All three
derive miss flags from the header-bound `LastCommit` (PROOF-6.2-29a).

Before signing, SGX also verifies each embedded `LastCommit` against the
predecessor header and its authenticated signing set. The valid votes for the
block must carry strictly more than two thirds of the voting power. This includes
the incoming commit for p when the range starts after the generation origin.
Only the first block of a generation has no predecessor commit. A valid standalone
commit at a set change cannot replace an invalid embedded one.

This additional check is fixed in the SGX image. The packet and landing digest
are unchanged. To rely on this check, verify the deployed measurement and ensure
all accepted SGX signers use an image that enforces it.

The collector fetches the original native blocks and required certificates,
archived parent current/next validator sets, Q's generation/origin/config,
covered-anchor context and distinct parent-only committee context. It derives
dynamic missing-validator seat slots in addition to snapshot slots, authenticates
supplemental proofs under the exact predecessor roots and reuses the existing
EVM witness collector. The generation-origin case does not query Comet height
zero. No current checkpoint, live Comet tip or backward anchor-carrier scan is
part of this path. It never changes p/h/Q or clips an original blob to a suffix.

The L1 execution source assembles and checks the
[shared history path](#l1-ancestry-profile) during preflight. Its final check
calls the same `verify_l1_history` as the guest. Unavailable historical
state can still prevent collecting Inbox or predecessor proofs. The composer
reports the error without changing the caller's range.

The standalone example runs the whole host path, full native acceptance and,
optionally, the existing SGX sender. Run `--help` for trusted policy and endpoint
flags:

```sh
cargo run -p raiko2-prover --no-default-features \
  --features etna-host,chain-spec-json --example prepare_etna_request -- --help
```

For a linked worktree, use the shared-target convention in `AGENTS.md`.
`--request` accepts only the compact job. `--output` writes the complete native-
verified packet to a fresh file. `--sgx-url` and `--proof-output` must be supplied
together to obtain the existing public proof after native validation. This tool
has no L1 transaction, instance-registration or deployment path. It uses the
[Etna witness RPC](API.md#etna-witness-rpc), per-response caps, deadlines and
bounded execution batches. SGX and offline `--sp1 <VERIFIER>` mode both
allow 512 MiB packets including at most 64 MiB of framed metadata.
The operator selects the mode independently of the job.

Independent full-native mock-source verification covers genuine signed-QC/MPT/
execution fixtures for unlanded `(2,4]` and generation-origin `(0,1]`. The Q MPT
proves no parent-2 landing record, and the host source rejects any request for
that record. Mutating the original blob or terminal QC rejects. Maintained
component tests additionally cover changing certificate coverage, dynamic seat
targets, parent-only anchors and resource limits. These offline fixtures do not
establish real chain landing, nonempty-user-transaction coverage or attestation
trust.


### Fresh complete cold/native/SGX regression

Historical 100-block conditional run, in the earlier mock verifier domain.

The maintained composer completed a new cold run for caller-selected
`(18697,18797]`, Q8885/hash
`0xba410b4061873359942f49a02c8384dc44dcd1642240c9236e48e3b1174c0bd1`.
Its only file input was the 270,141-byte compact job, including one original
regenerated blob, 99 cuts and the expected statement. No previously assembled
packet, execution witness, Comet capture or beacon proof was an input. The
standalone composer fetched its resources from the configured public devnet
RPC/Comet/beacon endpoints, passed complete native acceptance and submitted to
the existing local hardware-SGX service. The 100 blocks contain 252 published
execution transactions; the independent packet check distinguishes user
transactions from system-call execution.

- Caller job SHA-256:
  `146d2cf6648f67a18eefc1251bfd496532739b957657dc6bc3230ce84b489c72`.
- Complete packet: 59,430,308 bytes, below the then-current 64 MiB body limit.
- Bare landing digest:
  `0x843b6e33f448913dce06af2a201258a642dc06c6df71e9fe24ef4c0b3ae88cfb`.
- SGX signed input:
  `0x01159179d6d428c58afcbed8a1d4187b664b24c2a7b056ecb447e5e97cee5961`.
- Entire preparation/native/SGX path: 84,713 ms; this single run is not a
  throughput benchmark.
- Independent public-result checking recovers the expected instance, verifies
  the signature/domain/quote/image consistency and rejects all 11 mutations.
  This does not authenticate Intel DCAP/PCK/TCB, registration or L1 acceptance.

A separate diagnostic authenticated Q's checkpoint18654 and proved all three
parent18697 landing-record words zero under Q's state root. That proof was not
fed to the composer and is not an admission gate. Thus this real run also covers
an unlanded conditional parent. The selected anchors lie within the supported
recent beacon ring.

The earlier `(7650,7750]` job now fails the live node's `eth_getProof` maximum
proof-window rule with both number and canonical-hash selectors. It was left
unchanged. The successful run above used a separately generated new caller job;
no automatic fallback, range shortening or Q substitution occurred.

This run used the disposable pre-#309 image above. Its registration prohibition
still applies. The later fixed-runtime image and registered-domain verification
are recorded separately.


## Fixed-runtime SGX validation (2026-12-02)

Historical fixed-image validation before the later live registration. This
checkpoint closed the #309 local hardware gate. Etna source `cc8524fe192190b11453bd94361366f01c3cfc40` merges exact
upstream `b24d4997364bcdeacdb49fcb82b3b5b85ef62fee`, preserving the fixed
`TEE_SECRET_DIR` validation, encrypted mount and no-follow/regular-file key I/O.
The later mainline gaiko2/RISC0 SDK upgrades are outside this SGX-only batch.
Incoming upstream ZK artifacts were not rebuilt or certified for the Etna graph.
Compact main HTTP/task integration is explicitly deferred by the user.

The canonical local SGX Compose/Dockerfile built one non-EDMM image from the
clean frozen source using the existing BuildKit cache:

| Item | Verified local value |
| --- | --- |
| Image | `raiko2-sgx:etna-fixed-cc8524fe-local` |
| Immutable local image ID | `sha256:3c9b2883403865401d01bb5b1d388a8422f6a2c3d6de45319f2e5b032f7ebcae` |
| OCI source revision | `cc8524fe192190b11453bd94361366f01c3cfc40` |
| MRENCLAVE | `5b24dbbf12157d8cf6cad23d1c26d58ee64f3501c2618deee1d5f76ea19e9c8f` |
| MRSIGNER | `7c0910bb5f601e10569ad270b7922476fdf320001e2d2d60bf283643f57d86f8` (disposable local signer) |
| Application instance | `0x3a4cfc3064d87183054a88aed7af66c4f24f4c5e` |
| Service | loopback `http://127.0.0.1:19091`, TEE/Etna, maximum100blocks |
| Instance ID during this replay | 1, unregistered at this checkpoint |

Bootstrap used fresh encrypted-mount state; none of the pre-#309 instance state
was copied. The actual image rejects a custom Tee key directory before I/O.
That negative control used a read-only container with no host state mounted.
The old image/measurement remains historical and must never be registered.

Both before and after restarting only the new service, the actual `/prove/etna`
route accepted the unchanged 59,430,308-byte `(18697,18797]`, Q8885 packet with
252 user transactions. HTTP200 transfers took0.875707s and0.830399s; these two
runs are functional regressions, not throughput measurements. Independent
checking verified the raw backend status,89-byte proof, full statement/domain,
new signer, quote/image binding and11 rejected mutations per response. An old
instance proof rejects against the new bootstrap. After restart, process ID and
start time changed while public bootstrap bytes, application identity, signature
domain and proof bytes remained identical. Bootstrap was not repeated.

The bare landing digest remains
`0x843b6e33f448913dce06af2a201258a642dc06c6df71e9fe24ef4c0b3ae88cfb`;
the new instance's signed input is
`0x63c6255672448fa9ebbfdbbed57ab2b69abe545225f15e9ab6987b13739c0781`.
The response-file SHA-256 values are
`20e2707bc97319c4e6a9be5021b915061766eb16bfc41c1f4d12d1ce4ec5681c`
and `fc8b05cdf404eed346d27f6bb81aba0fc3017e3e29a6fe6c2a1affb516463be7`.

Installed Intel DCAP software QVL independently verified the bootstrap and both
response quotes against explicit, signed public PCCS collateral. Both official
QVL APIs returned API success with **CONFIG_AND_SW_HARDENING_NEEDED** (`0xA008`),
not pure `OK`. Collateral expiration status and QE identity status were zero;
supplemental3.3 reports `INTEL-SA-00657`, `INTEL-SA-00767`, `INTEL-SA-00615`.
Quote-signature bitflips rejected. This is software QVL, not enclave-authenticated
QvE. The current SecureSgxVerifier permits the corresponding named Automata
TCB status, but Intel and Automata enum values are different namespaces. No
Automata/PCCS registration call or policy update took place in this replay.
The [later checkpoint](etna-sgx-verifier-readiness.md) records their actual execution.

Source integration passed390focused tests, an independent64-case runtime run
and the explicit real100-block native/HTTP regression. Production-library and
SGX all-targets Clippy pass. Two imported `cfg(test)` expressions were adjusted
for Rust1.99 lints after the image freeze; these and subsequent documentation do
not change production behavior or the image's recorded source revision.
Existing providers and PCCS remained running during this image validation. It
was an isolated local replay before the later on-chain setup.

## Existing client inputs to reuse

`taiko-client-rs` provides `ProofProvider::prove(&ProofRequest)` and its
`PreparedBatch` already binds the exact statement, six-field ABI `LandInput`,
cut leaves and original ordered sidecar. The [client handoff](etna-client-handoff.md)
shows the four-field compact request projection and exact CLI arguments. The
Rust composer acquires and assembles the backend witnesses, including L1
execution history and exact parent-state paths.

## Client implementation checklist

- [x] The pinned client provides a `Raiko2ProofProvider` for compact SGX jobs.
- [ ] Verify the deployed child domain and instance registration against a fresh
  proof for the new format. The client checks the local signature and digest.
- [ ] Preserve the scheduler's immutable job, original sidecar, eligibility and
  retry checks through transaction construction. Provide a reachable SGX
  service endpoint to the adapter.
- [ ] Coordinate the authorized Inbox implementation update to the deployed
  outer verifier. Recheck live cutover conditions and run the first real
  landing separately.

## Short-window anchor-history PoC (2026-11-28)

This historical section records the pre-reset history prototype. The maintained
composer and the registered devnet run above supersede its open replay and
application-wiring items.

The initial devnet target was a 24-hour anchor lookback, with a four-hour
fallback for bringing up the integration. The at-least-two-week
history guarantee and provider-side selective proof API are deferred TODOs,
not prerequisites for the first SGX PoC. Q remains selected by the lander.

Read-only observations of the actual L1 devnet (chain ID 32382) confirm 12-second
slots, 32 slots per epoch, 8,192 historical block roots and Fulu active from
slot zero. Thus the recent-vector path spans about 27.3 hours in slot time.
These November 28 samples belong to the pre-reset deployment, whose observed
genesis time was 1794749112. They are historical evidence, not inputs for the
current genesis 1796089284 profile documented above. Fetch and review the actual
deployment profile rather than silently reusing a same-chain-ID default.

A standalone offline PoC reconstructed the complete reference state root and
both target beacon roots, checked canonical execution-header RLP/Keccak, and
verified both paths to Q's `parentBeaconBlockRoot`:

| Reference or target | Execution height | Beacon slot | Lookback from reference |
| --- | --- | --- | --- |
| Q | 55,788 | 89,936 | — |
| Q's parent beacon header | — | 89,935 | — |
| Four-hour anchor | 55,363 | 88,735 | 1,200 slots / 4 hours |
| One-day anchor | 53,231 | 82,735 | 7,200 slots / 24 hours |

Q's frozen execution hash is
`0x4d952b19a2fb11c494570a8b10de9c126b60cad4d0e1424b945c77a42750a10b`;
its parent beacon root is
`0x52bb9361b8e07410807867be48e806348da82add04fe546d663336164062fc38`.
The reference state root is
`0xba2cb2c025672b7d7b857e3a1ea653a004061bebde354c24fa21de4b840dfc07`.
Each standalone path has 34 SHA-256 siblings (1,088 bytes of siblings, excluding
headers and framing). Flipping each sibling independently was rejected in all
68 cases. These are separate proofs; a shared multiproof can deduplicate nodes.

Only one reference state was needed: approximately 2.8 MB as SSZ, or 5.95 MB in
the downloaded JSON representation. Old complete states were not requested.
Resolve skipped slots through the authenticated `block_roots` entry and fetch
the actual produced block by root; a 404 at a requested slot alone does not
establish unavailable historical data. The endpoint's finalized checkpoint was
well behind its head; this observation is not a finality or L1 acceptance claim.

The initial standalone checkpoint established witness feasibility. The next
native checkpoint at `51ba09b8` adds the captured internal-L1 chain-32382 profile
and replays both anchors in one owned `AnchoredL1Blocks`. All five focused native
CI jobs passed: fmt, Clippy, foundation, pipeline and runtime. The actual logs
include all five new devnet cases and all 16 L1-history cases; independent source
review and proof checks passed. [Native/SGX software CI](https://github.com/taikoxyz/raiko2/actions/runs/46100845137).
The overall workflow remains red in RISC0-dependent lanes; this is not an
all-CI-green or real-enclave/L1-acceptance claim. The two-anchor fixture closes
native history verification, not the complete live devnet SGX request.

- [x] Read actual devnet genesis/spec and obtain reference state, old beacon
  blocks and matching execution headers for both short-window samples.
- [x] Reconstruct roots and verify the complete recent-history membership paths
  with standalone offline tooling, including sibling mutations.
- [x] Add a trusted, reviewed internal-L1 deployment profile using the observed
  genesis, fork schedule and compatible preset dimensions. No host-selected
  consensus constants or extra genesis-membership obligations are introduced.
- [x] Adapt both real recent-vector witnesses to one `AnchoredL1Blocks` and replay
  through the actual native history verifier, with malformed/root/identity/
  helper/coverage boundary regressions. Q selection/retry remains in the lander.
- [ ] Replay this history profile as part of a complete real devnet SGX request;
  standalone history and synthetic/software-signing tests are separate evidence.
- [ ] Integrate a reusable host producer into the application. A temporary CLI
  has generated fresh existing-format input from explicit Q and two anchors;
  its independent verification/packaging is separate from production wiring.
  Reject out-of-window anchors rather than omit them or weaken verification.

Fresh producer output is additionally replayed by the actual native history
verifier at source `fcf9f850`: Q 55,995, anchors 53,995 / 55,595. All six devnet
cases and all 17 history cases passed, along with fmt, Clippy, foundation,
pipeline and runtime in [CI 46101835480](https://github.com/taikoxyz/raiko2/actions/runs/46101835480).
Independent source, producer and native verification passed. At this point the
PoC verified the owned native history. The maintained composer and later
registered devnet verification provide the subsequent proof and landing evidence.
- [ ] **Deferred:** guarantee arbitrary used anchor heights over at least two
  weeks, including completed-period data, missed slots, boundaries and restarts.
- [ ] **Deferred:** generate small selective proofs near the beacon node and
  transmit only required fields/helpers, with shared-node deduplication. A
  host-side full reference-state fetch is a temporary PoC allowance, not this
  final transport requirement.

## Verified source checkpoint

At `f94ece85`, [native/SGX CI](https://github.com/taikoxyz/raiko2/actions/runs/45978411297)
passed all five relevant jobs, including SGX all-target Clippy, genuine native
request export and explicit HTTP/software-signature acceptance. Independent
review and behavioral verification passed all 111 focused functions and matched
31 source blobs against the actual effective merge. The RISC0-dependent xtask
job remains red at a third-party recursion-artifact download (HTTP 403).

## Validation boundary

Native tests, independent source review and software signing tests do not prove
an enclave measurement, attestation registration or successful L1 landing. Those
require an actual testnet fixture and separately authorized operational execution.
The [deployment record](etna-sgx-verifier-readiness.md) separates those later live
checks from the frozen-state landing simulation. Production networks remain outside this initial profile.


## Production release boundary

PR #305 delivers basic Etna acceptance and the SGX pipeline. Etna RISC0/SP1
entrypoints and backend integration remain a subsequent PR. Shared dependency
changes also affect the existing Unzen guest programs, so those existing
artifacts have been genuinely rebuilt and their provenance refreshed as
compatibility work. The [artifact and execution record](superpowers/plans/2026-12-03-etna-review-followup.md#artifact-repair-evidence)
lists the new Unzen image IDs/VKs, exact fingerprints, independent checks and
real SP1 execution comparison. A current provenance check does not establish
production registration or a full proof.

The shared Alethia bump includes #269's wide-length zk-gas adapter fix for
32-bit RISC0 Unzen execution. That is an existing-backend behavior change even
though Etna ZK integration is deferred. This batch rebuilt RISC0 artifacts but
did not execute or prove them; its targeted compatibility/proof checks remain
part of that backend's release validation.

The repair left the registered internal-devnet SGX service unchanged and retained
the Rust 1.99 digest from #319. The current [SGX build recipe](../Dockerfile.sgx)
pins Rust 1.100.0. Record a new measurement for the next SGX build.
No new MRENCLAVE, attestation policy update or registration is claimed here.

Before rollout of a new release:

1. Freeze the candidate source and build the selected SGX variant from the
   pinned recipe. Record image digest, MRENCLAVE/MRSIGNER and attestation policy;
   verify its intended fork, proof domain and accepted/rejected inputs.
2. Use fresh instance state where the changed measurement requires it; keep
   the current registered instance and service available until replacement
   bootstrap, registration and proof verification are independently checked.
3. Match the intended Unzen verifier configuration to the new image IDs/VKs,
   using the required VK representation (`vk_hash_bytes` and `vk_bn254` are
   distinct), and verify genuine proofs before that backend's production cutover. Do not
   pair a new artifact with an old verifier identity merely because its Rust
   relation is shared.
4. Perform image publication, policy/registration transactions and service
   cutover only within the separately authorized deployment workflow. No
   mainnet/Hoodi change is performed by this source repair.

Before a new registration, replay the execution-history profile with actual
target-chain headers and historical openings through the selected SGX image.
Recheck verifier identities and deployment-specific limits. Earlier v1
captures only establish the behavior of the previously deployed image.

## Historical devnet compatibility regression (2026-12-01)

The first PoC consumes each range's own original ordered blobs. Fetching a
historical landing's sidecars was an availability check, not a requirement to
concatenate blobs from multiple earlier landings. The retained starting
checkpoint and any required parent/anchor bootstrap remain authenticated inputs.

- Origin regressions cover canonical five-word storage, immutable generation
  timing despite changed mutable slot 282, zero FI delay, reserved bits, the
  uint48 limits and actual executed ranges at the anchor-age boundary.
- Fresh compact history fixtures use Q1607 with anchors184/1136 and Q1608 with
  anchors200/1200. Each independently reconstructed proof has 30 shared state
  helpers plus 18 payload siblings; these are genuine current-devnet L1 samples.
- Complete native singleton/multi-block/100-block EVM/MPT/QC tests use synthetic
  ranges with real execution and signatures. They are separate from the genuine
  L1-history fixture replay and the captured real-devnet native range above.
- At this historical checkpoint the devnet used MockProofVerifier and the
  lander selected DummyProofProvider. The later verified SGX stack is deployed
  separately while client wiring and the Inbox update remain open.

Validation for this compatibility slice is recorded in the implementation plan
and the exact-head CI run. No local image or guest rebuild is part of this slice.

The compatibility slice is verified at source `0ea5885a` in
[CI 46660606297](https://github.com/taikoxyz/raiko2/actions/runs/46660606297): all
five focused native jobs passed. This includes 184 guest-common tests, 24
protocol-etna library tests, five independent origin integration tests and the
100-block software HTTP round trip (21,969,545 request bytes). Independent source
review and behavioral verification passed. The overall workflow is not green:
RISC0 artifact HTTP 403 prevented the xtask Rust pin-guard tests from running.
That synthetic checkpoint does not establish real SGX or L1 acceptance. The
captured native range above supplies separate real-devnet execution evidence.
