# Retained Etna workload evidence

Read the [measured report](../../../../docs/research/2026-12-04-etna-pos-workload.md)
and [reproduction instructions](../../README.md) before interpreting these counters.

- `summary.json`: measured-only medians/ranges, actual input sizes and QC counts,
  raw report/cohort hashes and percentage denominators. Warmup hashes are separate.
- `build-and-runtime.json`: frozen actual campaign source/binary, ELF, toolchain,
  cached SDK and runtime resource identities.
- `published-runner.json` and `final-runner-readback.json`: exact corrected source,
  binary and full-mode readback, separate from the campaign binary identity.
- Four case directories each contain native acceptance and one excluded warmup
  plus two measured E/C/A/D cohorts and their raw SDK reports. Cohorts bind exact
  packet, ELF and setup identities; setup mode does not verify validity.
- `independent-controls`: genuine full-mode replay and the rejected state-root
  and required-QC signature mutations. Failure costs are not included in summaries.

From this directory verify the exact evidence bytes with:

```sh
sha256sum -c SHA256SUMS
```

The manifest covers every JSON evidence file. Host binaries, ELF copies,
container IDs, private machine compiler paths and duplicate packet copies are
omitted. Two complete compressed packets are available in `../../fixtures`.
The 35/100-block packets remain in the local campaign archive; exact hashes,
size, range and native digest are retained here, but those packets are not
shipped in this PR. This limits cross-machine reproduction of the larger cases.

The cached SDK had no profiling. The raw `sdk_execution_report.gas` is its
internal gas; the top-level `gas` uses `ExecutionReport::gas()`, pinned SDK
6.8.1 conversion `floor(raw * 10 / 191)`. Zero touched-memory counts are retained
as raw metadata and are not claimed as a measured footprint. Instruction totals
are opcode-map sums; syscall totals are syscall-map sums. Execution time is not
proof latency. See the report for setup-control estimates and sample limitations.
