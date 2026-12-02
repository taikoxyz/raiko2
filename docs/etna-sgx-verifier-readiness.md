# Etna SGX-only PoC verifier readiness

This is an internal-devnet preparation checklist, not a production proof-policy
change or a deployment record. Raiko2 PR #305 remains draft. No transaction is
part of this checkpoint.

## Verified source boundary (2026-12-02)

- Protocol PR #22286: `447f9cb87bd915e6121c198dfa90b06e37a1a75c`.
- Client PR #22280: `5fb74db9a03c1a79e63e975269c942bfb72083cc`.
- Local SGX product source: `2e467e52c0ca5ce9a5128ff72bc100cd4f3e8a65`.
- External Go gaiko2 main: `42f7509980a5d0b1b0fe8971fe96dbb424e13911`;
  its API still exposes Shasta proposal/aggregation, not Etna.

The existing `SgxVerifier.verifyProof` accepts a generic bytes32 statement digest,
computes the five-word chain/verifier/digest/instance signing domain and checks
an 89-byte proof. Etna does not require rewriting that verification algorithm.
Raiko2's `Gaiko2Prover::prove_etna_request` uses the Rust/reth SGX runtime; it
explicitly rejects the external `SgxGeth` backend. Updating external gaiko2 is
separate work if a geth-based Etna proof is later required.


## Current fixed-runtime local checkpoint

The local image now includes #309 via merge source
`cc8524fe192190b11453bd94361366f01c3cfc40`, built as
`raiko2-sgx:etna-fixed-cc8524fe-local`, immutable ID
`sha256:3c9b2883403865401d01bb5b1d388a8422f6a2c3d6de45319f2e5b032f7ebcae`.
It uses new encrypted-mount instance
`0x3a4cfc3064d87183054a88aed7af66c4f24f4c5e` and MRENCLAVE
`5b24dbbf12157d8cf6cad23d1c26d58ee64f3501c2618deee1d5f76ea19e9c8f`.
The local MRSIGNER remains disposable; this is not an official Taiko release.
The genuine100-block/252-user-transaction request proves successfully before
and after restart, retaining the same application key without re-bootstrap.
The service is available at loopback port19091; old providers are unchanged.

Intel software QVL verified the actual public quotes and unexpired collateral,
returning `CONFIG_AND_SW_HARDENING_NEEDED` (`0xA008`), with QE status0 and
advisories00657/00767/00615. This is a conditional TCB result, not pure `OK`.
SecureSgxVerifier permits Automata's corresponding named status, but actual
Automata/QE convergence, verifier policy/identity/attributes and registration
must still be executed. The local ID1 remains unregistered. The reportData
still uses `instance_address || zeroes(44)`, so permissionless recent-L1-block
registration is not enabled. See the
[full fixed-image evidence](etna-client-integration.md#fixed-runtime-sgx-validation-2026-12-02).
The following older image table remains a historical record, not registration
input for this new instance.

## Required PoC composition

Use a dedicated Etna SGX subverifier and a dedicated internal-devnet
`DevnetAnyVerifier` with only the SGX_RETH slot set to that subverifier. Encode one
`ComposeVerifier.SubProof` with `verifierId = SGX_RETH` (numeric ID 4) and the
returned raw SGX proof. The outer proof is `abi.encode(subProofs)`; a bare 89-byte
subproof is not the Inbox's composed-proof argument.

Keep the production deployment path unchanged. The current
`DeployEtnaVerifiers.s.sol` deploys `ZkRequiredVerifier`, which requires two
subproofs including a ZK proof. It cannot accept the initial SGX-only PoC.
`DeployEtnaSwitch.s.sol` also checks that exact ZK-required runtime policy. A
[separate devnet helper in PR #22463](https://github.com/taikoxyz/taiko-mono/pull/22463)
now selects the PoC composition. It does not weaken either production script or
pass DevnetAnyVerifier through the switch
script's identity gate. The plain `DeployEtnaDevnet.s.sol` accepts an explicit
`ETNA_PROOF_VERIFIER` with code.

## Registration and quote compatibility

Prefer the existing `SecureSgxVerifier` with an explicit trusted registrar for
this controlled PoC; no new signature-verifier implementation is needed. The
registrar address and owner are deployment inputs, not prover-selected values.
An actual Automata DCAP attestation entrypoint and its collateral must be
available on this L1. A trusted registrar skips only the quote-freshness gate,
not DCAP authentication, TCB policy, enclave identity or attribute checks.

The current local quote binds `instance_address || zeroes(44)`. In the exact
protocol source, permissionless registration (`registrar == address(0)`) instead
requires the 60-byte prefix
`instance_address || uint64(L1 block number) || bytes32(L1 block hash)`, with the
referenced block in the previous 256 L1 blocks. Canonical encoders can zero-pad
the remaining four reportData bytes; this contract does not check those bytes. The
current quote cannot pass that permissionless branch. Supporting it requires
an explicit recent-block input to quote generation and a corresponding
registration flow; it is not an SSZ anchor-Q witness requirement. The Q chosen
for an Etna range and the block used for registration freshness are independent.

Historical local image identity and public configuration evidence:

The image below predates main's #309 key-isolation fix. **Do not register it or
allowlist its MRENCLAVE.** The old runtime does not guarantee encrypted storage
at its CLI-selected secret directory, and that instance state must not be
assumed portable across the rebase. Before registration: rebase onto the fixed
runtime, rebuild, bootstrap a fresh instance in `TEE_SECRET_DIR`, and repeat the
complete hardware/signature/attestation checks with the new measurement.

| Parameter | Observed value / required handling |
| --- | --- |
| L1 / L2 chain IDs | 32382 / 167001; verify against the intended deployment |
| MRENCLAVE | `cd69d2437ae8dbc0c086dcbf7bb3acbf48de5bca8ecb22895e6f3f0c37f296d0` — disposable pre-#309 test measurement; never register or allowlist |
| MRSIGNER | `7c0910bb5f601e10569ad270b7922476fdf320001e2d2d60bf283643f57d86f8` (disposable local signer) |
| SGX quote version | 3 |
| ATTRIBUTES, in raw quote byte order | `0500000000000000e700000000000000` |
| Application instance | `0xf2c82aa0d59c75248648c4a5fa77eec70b52f42b` |
| Local configured instance ID | 1, **not** evidence of registration or an allocated on-chain instance ID |
| Current captured job verifier domain | `0x044c2e53e9edddd1353a9d923fa39c1fa821e88e`, a mock, **not** the new SGX subverifier |

For the rebuilt, independently verified image only, configure measurement/signer
allowlists and the SecureSgxVerifier
per-MRENCLAVE attribute policy. A full 16-byte mask can pin the observed raw
ATTRIBUTES above. The mask must cover the contract's universally forbidden
bits, and the expected attributes must clear those bits. A rebuilt image may
change identity and needs fresh verification.
Never treat the local signer as an official release signer.

Call `registerInstance` through the configured registrar and read back the
returned ID/event and stored instance, validity time, expiry and policy. Non-owner
registrations have a configured validity delay; do not assume immediate validity.
Use the real allocated ID in service configuration instead of assuming local
ID 1. The newly bootstrapped fixed-runtime instance must retain its own
`TEE_SECRET_DIR` state; changing its configured ID does not require another
bootstrap. Do not reuse the pre-#309 instance or its state across the rebase.

The owner-only `addInstances` path can isolate local signature tests, but it is
not a substitute for attestation in the actual SGX acceptance checkpoint.

## Landing preparation and remaining gates

- [x] Implement and independently test the separate devnet-only SGX/DevnetAnyVerifier
  deployment helper in [PR #22463](https://github.com/taikoxyz/taiko-mono/pull/22463).
  It checks chain IDs, owner, registrar, validity delay and dependency code. The PR
  awaits upstream review/CI; no deployment has occurred.
- [x] Integrate #309, rebuild one local SGX image, bootstrap fresh fixed-mount
  state and verify real100-block proofs plus restart persistence. Intel software
  QVL verifies its quotes with the conditional TCB status recorded above.
- [ ] Execute actual Automata/DCAP and registration-policy acceptance, configure
  enclave policies, register the new instance and read back its real ID/validity.
- [ ] Give the selected composed verifier to the devnet Inbox configuration.
  `EtnaInbox` stores its verifier as an immutable: replacing the current mock
  requires the appropriate authorized implementation/deployment update, not
  a nonexistent in-place verifier setter. Preserve all unrelated Inbox settings.
- [ ] Set `payload.verifier_address` to the actual SGX **subverifier**, then
  request a new proof. The current mock-domain signature cannot verify under
  the new subverifier's address.
- [ ] Wrap the proof as the one-element SGX_RETH array. First call the concrete
  SGX verifier and composed verifier through read-only `eth_call`; then simulate
  the exact Inbox `land` input, original blob availability and current retained
  origin/Q context. Historic proof success does not establish current landability.
- [ ] Run an actual authorized devnet landing and read back the settled state.
  This remains separate from preparing code/configuration and local tests.

FI processing, geth/gaiko2 Etna support, ZK proving and Merge/Lift remain outside
the first single-reth-SGX PoC. The full witness packet is already obtainable and
verified for the captured range; production compact-job service wiring is tracked
in the integration contract rather than mislabeled as a missing witness API.


## Independent local contract verification (2026-12-02)

An isolated offline Foundry harness compiled eight verifier source files copied
unchanged from protocol `447f9cb8` with the existing pinned dependency tree.
All **13 tests passed**, with no skips:

- Actual 89-byte hardware-SGX proof verifies under SecureSgxVerifier after
  test-only owner registration at its captured signing-domain address.
- Unregistered instance, wrong chain/digest/verifier address/instance/ID/signature
  and truncated frame are rejected.
- The one-element SGX_RETH AnyVerifier envelope succeeds; the same SGX-only
  proof is rejected by ZkRequiredVerifier.
- The actual zero-tail quote fails permissionless registration's freshness gate,
  even with a mock-success attestation backend. With an explicit registrar and
  strict measurement/attribute pins, registration succeeds, its validity delay
  is enforced and the actual proof verifies after that delay. Revoking signer
  trust rejects the registered instance.

The actual check was a bounded `forge test --offline` invocation with solc
0.8.30; its source/fixture hashes and full command are in the independent local
verification report. The harness uses test-only code/storage placement at the
old mock-domain address and explicitly mocked DCAP output. These tests establish
contract/signature-format and policy compatibility. They do not validate Intel
collateral, deploy anything, register a real L1 instance, simulate the complete
Inbox landing, or prove that an actual deployed verifier has this configuration.


## DevnetAnyVerifier implementation checkpoint

[taiko-mono PR #22463](https://github.com/taikoxyz/taiko-mono/pull/22463) adds the
requested devnet-only composition and a dedicated SGX-first deployment helper.
It accepts any nonempty ordered set of configured proof types only after every
child verifies; the initial helper enables only SGX_RETH. Focused/existing
regression tests pass 202/202; independent offline checks pass 40/40, including
the actual hardware proof and all 63 nonempty canonical subsets. An isolated
entrypoint simulation with synthetic inputs also passes. Independent review is
complete; real DCAP acceptance, instance registration and Inbox landing are not.

The order is: build/bootstrap first if desired; deploy the actual SGX verifier
and DCAP dependencies; configure image policies and register the instance; use
its real ID and subverifier address for proof generation; configure the Inbox
with the outer composition and test landing. Deploying the outer composition
alone does not register the enclave or make a mock-domain proof transferable.
