# Etna SGX-only devnet verifier readiness

The dedicated SGX child and `DevnetAnyVerifier` outer were deployed and verified
on the internal devnet on December 2, 2026. The child holds a real Intel/DCAP
registration for the hardware service. Both verifiers accepted the fresh-domain
proof by live `eth_call`, and the Inbox consumed it in a frozen-state landing
simulation. Client adapter integration, the live Inbox update and the first
actual landing remain open. See the [client handoff](etna-client-handoff.md).

## Verified configuration

| Setting | Observed value |
| --- | --- |
| L1 / L2 chain IDs | `32382` / `167001` |
| L1 genesis hash | `0x28143b64626728a956ca2888fb861a298a143793f46272fd5482131ab09732c1` |
| Beacon genesis timestamp | `1796089284` |
| Inbox proxy | `0x3b5C873F4B22C96D835D0D15fD6d1b132A068C05` |
| SecureSgxVerifier child | `0x3fCCb9707677c88B0229A3Aa8A639f6791408989` |
| DevnetAnyVerifier outer | `0xB12F3Dd4d34238610f0BfF740C4A8918B11c8E3d`, only SGX_RETH enabled |
| Automata DCAP entrypoint | `0x429B4115e773a0Cf0e49c0443685dd290aE426ef`, zero fee |
| PCCS router | `0x28336BC4116B9672000E7C6Ab96B1454D9d138f7` |
| Registered instance | ID `0`, `0x3a4cfc3064d87183054a88aed7af66c4f24f4c5e` |
| Registration L1 transaction | `0x90f5ae3edf979f5aaea104c86b26a3def4e1ff7bcaa3e11fd3ea1ef34d161967`, block `10595` |
| Raiko2 signed image source | `cc8524fe192190b11453bd94361366f01c3cfc40` |
| Taiko contract source | `a494d6069acf2aaf4513a7f68a942b5898c31e5f`, merged [PR #22463](https://github.com/taikoxyz/taiko-mono/pull/22463) |
| PCCS staged FMSPC source | [Automata Git revision `094dfcb0`](https://github.com/automata-network/automata-on-chain-pccs/tree/094dfcb0ae2366cc336346889fcd285e19ee50b8) |

The enclave kept its persistent encrypted mount and signing identity when the
operator configured the allocated ID `0`. The operator used the existing signed
image and a loopback service at `http://127.0.0.1:19091`. External client access
requires a reachable operator endpoint. The image's local signer is for this
internal devnet. The fixed image and earlier captures are documented in the
[historical image validation](etna-client-integration.md#fixed-runtime-sgx-validation-2026-12-02).

## Registration and deployment evidence

The actual L1 deployment produced 55 canonical successful receipts. The original
PCCS 1.1.1 atomic FMSPC upsert needed 18,669,854 gas in a read-only trace, above
Osaka's 16,777,216 transaction cap. The operator switched to the official
Git-pinned staged FMSPC write, which authenticated the same Intel-signed JSON.
The largest real staged batch used 3,859,329 gas. Finalization used 2,152,513 gas.

`SecureSgxVerifier.registerInstance` verified the actual quote through Automata
with standard TCB evaluation data number `20` and accepted conditional TCB
status `2` (`TCB_CONFIGURATION_AND_SW_HARDENING_NEEDED`). The configured registrar
allowed the fixed image's zero-tail reportData format. The path still enforced
Intel/DCAP, TCB, MRENCLAVE, MRSIGNER and the pinned ATTRIBUTES policy. The
registration transaction used 9,589,613 gas. This registration used
`registerInstance` with a genuine quote and full live collateral validation.

The earlier Intel software QVL also verified the quote with unexpired
collateral and its own conditional status `0xA008`. Keep those QVL and Automata
status namespaces distinct. Historical pre-#309 measurements and the earlier
unregistered local ID `1` are unsuitable as current registration inputs.

## Proof and landing evidence

A fresh compact job used the real checkpoint at L1 block `10603`, hash
`0x4caccd4ab4b65632f9021e8d1a208f4add6d066d87ce2226ead3e9c688e9476e`.
The selected range `(22375,22410]` contains 35 blocks, 99 original transactions,
one blob and 34 cuts. Its exact L1 reference was `Q = 10602`. The cold host
collection, full native acceptance and hardware SGX proof completed in
42,886 ms for this run. The backend packet was 21,108,405 bytes.

- Bare landing digest
  `0x458eee62c3693ab3697a5c2f8d20fcc50858c72368e7263553b444203fbe0a86`.
- Signed input
  `0x893782f28d50ede5632d2833450d5fc06c99ae6719e5bf00dcab1596f58c20e6`.
- Live child and outer `eth_call` accepted the new proof. Mutating the statement,
  instance ID or signature failed the read-only verifier checks.
- All six frozen-state tests passed. An owner-authorized Inbox upgrade in the
  fork preserved storage and the unrelated constructor settings. The valid
  proof advanced the fork checkpoint to `22410` and updated SignalService.
  Mutating the state root, cut, blob hash or instance was rejected.

Final live readback at L1 block `10628` reported Inbox implementation
`0x2ec730f0830803a022262e46375e33023fad65e5` and MockProofVerifier
`0x044c2e53e9edddd1353a9d923fa39c1fa821e88e`. The deployment transactions covered
the verifier stack and registration. The Inbox upgrade and landing were fork
simulations only.

## Cutover gates

- Add the real `ProofProvider` mode in `taiko-client-rs` and check that it returns
  the outer ABI envelope, preserves the original job and sidecar, and rejects
  missing or incompatible proof output.
- Configure an operator endpoint reachable by that client, and use the SGX child
  for the proof domain and the outer verifier for the Inbox.
- When authorized, deploy the replacement Inbox implementation with the outer
  verifier and preserve the existing non-verifier configuration. This Inbox
  uses an immutable proof verifier, so the update is an implementation upgrade.
  Use the existing-Inbox procedure in the
  [protocol deployment guide](https://github.com/taikoxyz/taiko-mono/blob/a494d6069acf2aaf4513a7f68a942b5898c31e5f/packages/protocol/script/layer1/etna/DEVNET_VERIFIER.md).
- Recheck the live state, Q and exact blob transaction conditions before the
  first authorized real landing, then read back its checkpoint and signal root.

The deployment is an SGX-first internal-devnet checkpoint. FI processing,
geth/SGXGETH, production ZK acceptance, Merge/Lift and main `/v4` Etna task
admission remain separate work.
