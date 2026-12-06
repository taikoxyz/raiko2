# SP1 workload with every actual per-block QC verified

See the [measured report](../../../../docs/research/2026-12-05-etna-per-block-qc-workload.md)
and [reproduction instructions](../../README.md). These gas-estimator VM counts
are separate from full-proof time, SGX deployment and production artifact status.

- `summary.json`: two measured repeats, medians/ranges and exact input/cohort/raw
  hashes. Warmups are retained and excluded from statistics.
- Four case directories: native qualification and all 48 raw SDK reports plus
  12 complete cohorts. All four modes use the same new experimental ELF.
- `build-and-runtime.json`: source, compiler, image, SDK, manifest/lock, ELF,
  corrected runner/preparer binary identities and fixed runtime budgets.
- `source-inputs.json`: SHA-256 of 243 frozen local Rust/Cargo inputs, independently
  checked against both the compiler snapshot and reviewed source commit df283618.
- `controls/` (when present): independently executed new-ELF positive replay and
  wrong-state-root/terminal-QC rejection controls, separate from measured statistics.

`required_qcs` is the legacy standalone-certificate count, still 1 per captured
case. `verified_qcs` is the actual embedded-plus-standalone total, 3/36/101/3;
`verified_signatures` is 12/144/404/11. These include incoming parent p. Current
stable four-member captures do not establish larger-set/transition scaling.

From this directory run `sha256sum -c SHA256SUMS` to verify all retained JSON.
Raw `sdk_execution_report.gas` is the SDK's internal field; top-level `gas` is
normalized `ExecutionReport::gas()`, pinned conversion floor(raw*10/191).
Instructions and syscalls are raw-map sums. Profiling is disabled and its empty
maps retained; setup-subtracted instruction ratios are estimates, not PGU.

The failed first wrapper copy had no executable bit and started no VM. It was
retained separately in the local archive; restoring the original file mode
allowed a complete fresh campaign. Failed setup is not included in statistics.
Two complete small packets remain in `../../fixtures`; larger packets require
the separately retained archive identified by hashes. No ELF/binary copies,
private compiler paths, credentials or duplicate large packets are committed.
