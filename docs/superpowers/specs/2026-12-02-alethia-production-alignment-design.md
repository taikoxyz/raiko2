# Alethia production dependency alignment

Align Raiko2's direct Alethia dependencies with canonical Alethia main at
`516bcb98c79ea79443882db698964263e0a81dd5` (1.5.1). Keep this upgrade independent of the
standalone Unzen guard so production changes can be reviewed and replayed before shadow
instrumentation enters the shared execution path.

Raiko2 must use the same OP Reth Git source selector as Alethia. The
`op-v2.7.0-1` tag resolves to `ed91041f36b973eda3521ff90b3a25165087c133` in the lockfiles.
Changing the selector to a revision requires coordinating the Git source identity across the
dependency graph. Align Alloy and Rust with the canonical source and update the native builder
and CI pins. The existing Taiko client protocol dependency has its own Alethia revision.

The pinned upstream code changes the existing executor's wide operand accounting and validates
the canonical Unzen header fields and Osaka block size limit. Retain the production rules supplied
by Alethia and update downstream test fixtures to reach the validation steps they intend to test.
The dependency upgrade adds no guard collection or pricing configuration.

Refresh both guest bundles through the regular guest build pipeline and record their new
provenance. Verify the proposal public commitment across native execution and the rebuilt guests
with the same historical input. Compare proposal and aggregation registration digests and verify
the corresponding test lanes before treating this branch as ready.

Changed proposal digests affect aggregation compatibility with older subproofs. A later release
must coordinate verifier registration and the service's persisted proof cutover. The local SGX
provider compiles the same stateless execution code, so a later SGX release measures and registers
its own enclave identity. The remote Gaiko2 provider keeps its existing release pin.
