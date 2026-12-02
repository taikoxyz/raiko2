# Etna client to Raiko2 integration

This is the initial internal-devnet, SGX-first integration contract. FI is omitted
from this PoC; RISC0/SP1 and production acceptance are later work. Existing
`shasta` API and pipeline names cover the Unzen path. Etna reuses its execution,
witness, signer, quote and response infrastructure with an explicit Etna request
because the statement and consensus inputs differ.

Baseline: Raiko2 draft PR #305; client PR #22280 at `87f95412`; design PR #22425
at `4bb5cff1`; protocol PR #22286 at `9b8d5b4c`. These are development sources,
not a frozen release or a deployed verifier claim.

Deployment alignment refreshed on 2026-12-01: the current devnet reports protocol
`8b0fe734d`, client `5fb74db9` and Alethia-Reth `aa89a01`. The client/core and
contracts now use five origin storage words. This slice pins etna-core to the
synchronized reference-crate revision `4864d39f`, combining that client base with
the existing shared raw-header API, and authenticates the origin's packed
generation timing;
mutable Q slot 282 no longer supplies a written generation's anchor-age limit.
The origin word fixes both a positive FI delay and maxAnchorAge at least 1152s;
validating this configuration does not enable deferred FI processing.

The internal L1 was reset without changing chain ID 32382. The reviewed history
profile and real two-anchor fixtures are refreshed to genesis time 1796089284.
The previous Nov28 snapshots remain historical evidence in Git, rather than a
second production compatibility profile. SSZ ancestry remains the selected
Raiko2 design; its link kind still needs reconciliation with the normative spec's
parent/EIP-2935 wording. Complete real-devnet native replay is recorded below;
a captured-range hardware-SGX replay is now recorded separately below. A
production client provider, attestation trust/registration and L1 SGX acceptance
remain separate integration gates.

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

Set `ETNA_REQUEST` to the captured JSON; linked worktrees should use the shared
Cargo target described in `AGENTS.md`. The example pins the operator's L1 chain
and Inbox, bounds the input before deserialization, invokes the same full
`verify_range_input_acceptance` function as the SGX runtime and compares the
result with `expected_statement_hash`. `native_verified` does not claim an SGX
signature, instance registration or on-chain acceptance. The captured request's
verifier address is the devnet's configured mock and is not an SGX subverifier.

All 100 blocks have zero user transactions and zero `gasUsed`, with a distinct
state root after every block. This exercises Etna system calls and state replay,
not user-transaction throughput. The capture covers one inherited anchor, not
an anchor change or historical-summary recovery. Full ancestor headers are
provided through `executions[].ancestor_headers`; the redundant
`ExecutionWitness.headers` field is empty for this explicit-resource API. Its
removal preserves the two-block result and avoids duplicating every window.

## Captured-range hardware SGX replay (2026-12-02)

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
are disposable local test evidence: **never register this image or allowlist its
MRENCLAVE**. Rebase onto the fixed runtime, rebuild, bootstrap a fresh instance
in `TEE_SECRET_DIR` and repeat the hardware run before registration. These local
runs do not test the post-rebase key-storage path.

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
The request still names the captured devnet MockProofVerifier. A real SGX
subverifier address requires a corresponding proof domain; this result cannot
be reused as evidence of on-chain SGX acceptance. Full Intel attestation trust,
instance registration, the production client provider and the compact main
HTTP/async route remain open. PR #305 stays draft.

## HTTP boundary

Run the existing SGX service with `--fork etna` and its registered Etna instance
ID. The initial execution profile is the built-in 167001 devnet with Etna active
throughout the supplied range, a fixed 45,000,000 block gas limit and ruleset 0.
No request-supplied arbitrary chain specification is accepted. A switching-start
range still needs the correct compiled deployment constants; an absent profile
is rejected. The generic acceptance verifier supports trusted switch profiles.

`POST /prove/etna` accepts `Raiko2EtnaRequest` from
`crates/prover/src/remote_prover/protocol/etna.rs`:

- `schema`: `raiko2-etna-request-v1`.
- `payload.input`: `ConsensusRangeInput<ExecutionWitness>`; original blocks,
  statements, native commits, fallback lists, parent bootstrap and state proofs.
- `payload.data_source`: existing `InputDataSource`, including original ordered
  blobs, KZG commitments and proofs.
- `payload.executions`: one existing execution witness and complete ancestor
  header window for every covered block, in height order.
- `payload.shared_state_nodes`: the existing optional shared witness pool.
- `payload.staking`, `payload.unsettled_limit`: configuration preimage, checked
  against the statement and proven Inbox state rather than trusted as settings.
- `payload.verifier_address`: concrete SGX subverifier, not the compose/router
  address. A mismatching address produces a signature the intended L1 verifier
  cannot accept.
- `payload.expected_statement_hash`: immutable client job identity, compared
  with the digest returned after complete range verification.

Etna request bodies are capped at 64 MiB. The operator sets the range block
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
bytes at 512 KiB, private envelope bytes at 1,500,000, L1 headers at 1,024 and SSZ
helper nodes at 65,536. The execution-item codec retains its separate 124,000-byte
limit. Raising the block limit does not guarantee a maximally sized range fits
these budgets. These are service resource limits, not changes to consensus validity.

The existing `raiko2-proof-v1` response envelope is reused. `result.proof` is the
raw 89-byte SGX subproof, with the quote supplied separately. `result.input` is
the **SGX signature-domain hash**, not the bare landing statement. It hashes five
ABI words: `VERIFY_PROOF`, L2 chain ID, concrete SGX verifier, landing digest,
actual instance address. The existing generic `hash_public_input` implementation
and signature/quote provider are reused. The client wraps this subproof according
to its selected on-chain verifier; a raw subproof is not a complete compose proof.

Requests must pass complete DA/SSZ/EVM/QC and context verification, including
origin, per-anchor generation/checkpoint/U/rules, exact timestamp, anchor age,
fixed gas/mix hash and applicable switch-start checks, before key/quote access.
The phase-one profile rejects pending FI entries: every authenticated anchor must
have a canonical head/tail word with `head <= tail <= constant cursor`. Carried
anchor `inboxWitness` bytes must prove the exact required seven slots under the
anchor root. Full FI processing remains deferred; an FI-bearing range is rejected.
The statement's domain, retained parent record and canonical Q identity are also
bound by L1's recomputed public input. Raiko2 does not add a second RPC approval
of those public words, collect QCs, choose Q or submit transactions.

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
  job type in `crates/prover/src/remote_prover/protocol/etna_host.rs`. Its only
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
existing `Provider` batch methods. It fetches the exact parent/covered blocks and
full ancestor windows, checks their numbers, links and requested endpoint hashes,
collects execution witnesses and supplements parent-state paths. The storage
proof provider takes execution heights H and reads H-1. Nodes use the existing
canonicalization; full ancestors remain explicit and duplicate witness.headers
are cleared. Collection does not certify cryptographic completeness; strict
native/guest replay still decides whether the resources suffice. No L1 p-record
lookup or new EVM/trie implementation is introduced.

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
is 52,935,547 bytes under the unchanged 64 MiB limit, and unchanged native
acceptance returns the same client digest. Twelve independent host/collector
mutations reject. Unit tests cover the SGX sender using a local mock response;
the separate hardware run above also exercises that sender against the actual
local enclave.

These host components do not yet mount a compact HTTP endpoint or register an
Etna task in the asynchronous `/v4` queue. Maintained Comet/L1/SSZ acquisition and final
owned-packet assembly are available through the optional `etna-host` library
and standalone example described below; main-service admission remains separate. Reuse the existing runtime
lifecycle when that surface is added; never encode an Etna range as an Unzen
proposal ID. Q-free intermediate proofs and Merge/Lift remain separate work.

## Witness availability versus service wiring

The captured 100-block range has **all required witnesses**: existing execution,
EIP-1186, Comet and beacon APIs supplied a complete packet, and that packet passed
native and actual hardware-SGX verification. No witness category was skipped.
The optional host composer now integrates Comet/L1/SSZ acquisition and assembly.
Mounting it in the main compact-job service remains unfinished wiring, not
evidence of an unavailable witness API. The sample does not establish every possible range,
anchor change, switching start or two-week historical-data availability.

A client can integrate **now** by supplying the complete `Raiko2EtnaRequest` to
`POST /prove/etna`. Sending only the compact statement/blobs job and asking the
main Raiko2 server to fetch and assemble everything is not yet a mounted API.
The caller still owns p/h/Q. The checklist below describes ownership for direct
backend integration; a later compact host service can perform resource collection
on the caller's behalf without moving those selectors or consensus logic.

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

The collector fetches the original native blocks and required certificates,
archived parent current/next validator sets, Q's generation/origin/config,
covered-anchor context and distinct parent-only committee context. It derives
dynamic missing-validator seat slots in addition to snapshot slots, authenticates
supplemental proofs under the exact predecessor roots and reuses the existing
EVM witness collector. The generation-origin case does not query Comet height
zero. No current checkpoint, live Comet tip or backward anchor-carrier scan is
part of this path. It never changes p/h/Q or clips an original blob to a suffix.

The host-only Rust `BeaconHistoryProvider` uses bounded standard beacon HTTP
responses. It reconstructs and checks the reference state/body roots and returns
minimal shared helpers, then calls the existing `verify_l1_history`. Its initial
profile supports the internal chain-32382 Fulu deployment and the recent 8192-slot
ring, plus direct-Q openings without beacon I/O. Historical-summary production
and other beacon profiles are not implemented here; their existing guest checks
are unchanged. Node proof retention is a separate availability limit: a supported
conditional statement may still fail acquisition when `eth_getProof` has pruned
its predecessor state. The composer reports that error rather than moving the
caller's range to the head.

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
shared 64 MiB request bound, per-response caps, deadlines and bounded execution
batches; these limits are operator policy, not fields controlled by the job.

Independent full-native mock-source verification covers genuine signed-QC/MPT/
execution fixtures for unlanded `(2,4]` and generation-origin `(0,1]`. The Q MPT
proves no parent-2 landing record, and the host source rejects any request for
that record. Mutating the original blob or terminal QC rejects. Maintained
component tests additionally cover changing certificate coverage, dynamic seat
targets, parent-only anchors and resource limits. These offline fixtures do not
establish real chain landing, nonempty-user-transaction coverage or attestation
trust.


### Fresh complete cold/native/SGX regression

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
- Complete packet: 59,430,308 bytes, below the unchanged 64 MiB body limit.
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

The SGX service is still the explicitly disposable pre-#309 test image described
above. Never register or allowlist it. The fixed-runtime rebase/rebuild/fresh
bootstrap and repeated hardware verification remain release gates.


## Fixed-runtime SGX validation (2026-12-02)

This checkpoint supersedes the pending #309 hardware gate for the local test
image. Etna source `cc8524fe192190b11453bd94361366f01c3cfc40` merges exact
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
| Local instance ID | 1, unregistered |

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
actual Automata/PCCS registration call, policy update or L1 landing was executed.

Source integration passed390focused tests, an independent64-case runtime run
and the explicit real100-block native/HTTP regression. Production-library and
SGX all-targets Clippy pass. Two imported `cfg(test)` expressions were adjusted
for Rust1.99 lints after the image freeze; these and subsequent documentation do
not change production behavior or the image's recorded source revision.
Existing providers and PCCS remained running. No registry publication, ZK guest
build, registration, cluster deployment or GitHub merge occurred.

## Existing client inputs to reuse

`ProofProvider::prove(&ProofRequest)` is already the backend boundary; implement
a Raiko2 provider there instead of changing block production. `PreparedBatch`
already contains the immutable statement hash, ABI landing input, cut leaves,
blobs, exact block/commit pairs, parent EL/Comet headers, signer sets, origin
fallback keys and raw starting/per-anchor/switch witnesses.

Preserve original canonical protobuf and EIP2718 bytes; do not reconstruct them
through a lossy domain adapter. Derive and verify exact required-certificate
coverage; `commit_heights` is metadata. At the first two generation heights the
origin fallback supplies the bootstrap sets omitted by optional client fields.
Decode the seven-field `LandInput` ABI exactly and preserve full-width words.

Convert EIP-1186 proof nodes to existing `ExecutionWitness`/`WitnessStateNode`
resources. Use the established shared-pool index convention; unused pool nodes
are not implicitly part of an inline witness. `staking_reads` values and
`AnchorState` metadata are advisory and cannot substitute for authenticated nodes.

## Client implementation checklist

- [ ] Implement the HTTP `ProofProvider` adapter, error/retry handling and exact
  immutable statement identity comparison; replace the current dummy backend
  only in explicitly selected SGX mode.
- [ ] Map the existing batch fields and original witness bytes to the request
  above. Merge switch-start implementation proof nodes into the existing parent
  execution resources when required.
- [ ] Attach actual per-block execution witnesses using existing debug witness
  APIs. Supplement untouched staking snapshot and missing-validator seat slots
  with standard historical `eth_getProof`, pinned to each exact parent hash.
  `HeightReads` alone contains values, not the required MPT nodes. This does not
  require a new custom execution-node RPC. Existing Raiko2 host code already
  exposes `L2Provider::batch_storage_proof_witnesses`; reuse existing fetching
  and node types rather than duplicate trie verification.
- [ ] Supply a fallback-key preimage for each anchor required by the current
  Raiko2 composer, including anchors where the candidate wins. The client's
  existing list-by-hash lookup can provide it; `fallback_key_lists` currently
  retains only lists for actual fallback decisions.
- [ ] **Extend history witness transport:** supply `AnchoredL1Blocks` for the
  lander-selected Q, including beacon reference header, execution payload
  openings and historical/state multiproof helpers for older anchors. Current
  `reference_headers` are a raw EL parent chain and cannot be passed as SSZ
  evidence. An anchor equal to Q needs no beacon opening. Keep Q selection and
  retry in the lander.
- [ ] Confirm the actual testnet SGX verifier address, instance registration,
  single-SGX acceptance configuration and compose-proof encoding. Provide any
  switching-start deployment constants before using that profile.

Only the SSZ transport/builder is a new witness capability in this inventory.
Other items use existing data, existing RPCs or ordinary backend adaptation.
No missing API is represented by a host-approved flag inside the verifier.

## Short-window anchor-history PoC (2026-11-28)

The initial devnet target is a 24-hour anchor lookback; four hours is an
acceptable fallback while bringing up the integration. The at-least-two-week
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
Independent source/producer/native verification passed. This closes the PoC
producer-to-owned-native-history path, while application provider wiring,
complete real SGX range execution and L1 acceptance remain open.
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
The full FI relation and production networks remain outside this initial profile.


## Production release boundary

This branch changes shared guest dependencies, the toolchain and the SGX manifest;
it does not preserve existing guest image IDs or MRENCLAVE. Both ZK backends need
fresh artifacts/provenance before a production release, and a rebuilt SGX enclave
needs identity/registration review. The inherited Alethia #269 RISC0 Unzen zk-gas
alignment is also a production behavior change. Existing committed ELF bytes have
not been regenerated in this SGX-first PoC. No mainnet/Hoodi deployment or image
registration is authorized here; keep this PR draft until its release gates pass.


## Current-devnet compatibility regression (2026-12-01)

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
- The devnet Inbox still uses MockProofVerifier and the deployed lander still
  selects DummyProofProvider. Actual SGX verifier/instance setup and client
  backend wiring remain subsequent gates.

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
