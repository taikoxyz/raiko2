# Etna PoS SP1 Workload Implementation Plan

> **For agentic workers:** Use superpowers:subagent-driven-development for one
> implementation owner, independent whole-diff review and independent measurement
> verification. Follow the checked steps; reuse existing worktree/build caches.

**Goal:** Measure how much the current Etna Comet/committee verification adds to
SP1 workload, using the same complete input and one experimental ELF.

**Architecture:** Keep experiment source outside production guest manifests and
artifact registries. Derive a disposable guest workspace from the authoritative
SP1 dependency/patch configuration. Run the existing execution, consensus and
acceptance entrypoints separately, with identical input bytes and fresh VMs.

**Tech Stack:** Existing SP1 6.8.1 guest toolchain and LightProver gas estimator,
shared guest-common relation, Python standard-library driver and Rust helpers.

**Spec:** The user-approved three-layer experiment, made explicit in the
[measurement contract](#measurement-contract) below. This is diagnostic work,
not production Etna zkVM backend integration.

## Global constraints

- Start from #322 head `98bd1a7ddd34ee28417a178c43371cc0478218e5`, whose required
  CI is green. #305 remains unmerged into main until Alethia Etna integration.
- Do not modify production guest manifests/locks, registered ELF/VK/provenance,
  dependency pins, common verifier logic, witness wire format or running services.
- One build/measurement owner at a time. Reuse the existing primary host and SP1
  guest targets, toolchain image and Cargo/sccache volumes. No SDK, image or GPU
  rebuild, registry publication, registration, private environment files or live
  RPC acquisition. Python uses the existing user-managed virtual environment.
- Keep at least 8 GiB disk free; initial headroom is about 14 GiB. Two build jobs,
  one measured VM at a time, no incremental/profile overrides that invalidate
  caches. Bound the first guest build and two-block run before larger samples.
- Independent fixture verification may adapt only legacy ancestor-header wire
  representation, retaining canonical RLP/hash equality and the original statement,
  all block/consensus bytes, policy and expected landing digest. Record both hashes.
- Keep scripts portable: workspace/input/output CLI paths, no personal absolute
  paths or new hardcoded environment endpoints in committed artifacts.

## Measurement contract

One ELF contains three verification modes and one setup-only control. Every run receives the same policy/setup and exact
packet bytes; only the mode byte changes. Use the production SP1 crypto install
and ABI. Outputs have a fixed diagnostic frame: ASCII `ETNA-WORKLOAD-V1` (16 bytes),
mode byte (0 execution, 1 consensus, 2 acceptance, 3 setup-only), then the
32-byte bare digest. The three verification successes must return the original
expected digest. The setup control merely copies that identifier without
verifying it; it can never replace full mode 2 in a successful cohort.

- **E:** `verify_range_input_execution`: current Etna EVM/STF plus DA/KZG,
  decompression, projection and anchor/history verification.
- **C:** `verify_range_input_consensus`: E plus canonical native blocks,
  LastCommit/miss data, authenticated committee/governance MPT work and required QCs.
- **A:** `verify_range_input_acceptance`: unchanged complete current relation,
  including authenticated origin/context, timing and final header/range predicates.

E already includes PoS state-maintenance systemcalls inside Etna execution.
C−E measures additional off-EVM consensus verification, not total Etna versus
Unzen overhead and not signature-only cost. A−C measures retained acceptance work.
Report inclusive SP1 proverGas/instructions/syscalls for all four modes,
observed per-block deltas and percentage denominators with explicit units. Do not turn
instruction-cycle ratios into proverGas ratios or execution wall time into proof
throughput. Do not assert additivity/monotonicity without observing it.

Use the exact frozen JSON first because the raw Alloy header DTO needs separate
bincode round-trip qualification. All modes perform the same common decode/config/witness setup. Mode 3 stops
before any relation. The cached SDK has no `profiling` feature, so preserve empty
phase-tracker maps and explicitly record `profiling=false`. Publish raw D/E/C/A
counters and inclusive PGU ratios. Separately report setup-control-subtracted
instruction estimates, `I_mode - I_D`, and their ratios with a positive
denominator. These are derived estimates, not exact SDK phase cycles: mode
dispatch, journal code and compiler motion can leave residual differences.
Never clamp negative differences, invent tracker values, or convert instruction
ratios to PGU. The three original verification paths remain unchanged.

Use SDK `calculate_gas(true)` and `ExecutionReport::gas()`; reject null/zero gas,
zero instruction counters, wrong mode/tag/digest, missing setup-control mode,
failed or truncated runs. Require exact integer status/counter fields; Python
booleans and floating zero are not valid success exit codes. `calculate_gas(false)` returns default counters and is invalid
measurement evidence. Start fresh VMs, retain raw reports and hashes, and keep
one-off compile/setup outside measured execution timing.

Freeze source/toolchain/ELF/input/profile identities and runner binary/source,
exact cached SDK library identities/features, runtime image/resource settings
and gas-estimator chunk settings. A package-identity match does not imply an
identical feature graph or code reachability. Record blocks, user txs,
blob and anchor counts, committee sizes/changes, required-QC count, actual
cryptographically verified non-absent signatures (Commit plus Nil), and separately
carried LastCommit slots. Current real fixtures have four stable validators and
one terminal required QC: four signatures per RANGE, not per block. They cannot
establish larger-committee, per-block-QC or committee-transition scaling.

## Review focus

1. Full mode calls the actual acceptance relation unchanged; baseline modes and
   diagnostic journals cannot be mistaken for production proof validity.
2. All modes use one input/config/ELF and the same codec/setup; compare the shared
   bare digest, accounting for intentional backend-domain differences.
3. Reports contain real gas-estimator measurements, not default metadata;
   raw setup/verification-mode counters and derived differences have correctly
   labeled units, positive ratio denominators and no fabricated profiling values.
4. Fixture adaptation is lossless, current native preflight passes, and actual QC
   work is counted accurately without extrapolating stable four-node captures.
5. Experimental build/reproduction preserves production artifacts and cache/disk
   boundaries, and fails visibly on unavailable dependencies or resource limits.

## Task 1 — Bounded first compile and execution

Ownership: implementer for `experiments/etna-pos-workload/guest.rs`,
`runner.rs`, `prepare.rs` (if needed), `bench.py`, `run-isolated.sh`, `README.md` and
`tests/test_driver.py`; root owns this plan and final research report.
Independent tester owns fixture qualification and
`experiments/etna-pos-workload/tests/test_independent.py` if retained controls
need a repository home. No concurrent source ownership.

- [x] Freeze the smallest complete genuine input. Independently qualify any
  ancestor-header representation conversion and native expected-digest preflight.
- [x] First write failing report-gate tests for a missing/zero gas report, wrong
  diagnostic mode/tag/digest, inconsistent input/ELF/config identities and a
  failed run being included in a successful cohort. Use these gates in the
  actual driver before accepting any measurements.
- [x] Create one guest and a disposable manifest/lock derived from production
  SP1 pins/patches, with already-locked direct DTO dependencies. Keep production
  manifests/artifacts untouched; compare resolved package identities before build.
- [x] Implement fixed journal framing and common JSON decode/setup. Add the
  clearly tagged setup-only mode after qualifying unavailable cached profiling. E/C context uses the same policy and origin read from proven Q
  storage during host setup. A re-authenticates its own context normally.
- [x] Build only the diagnostic target using the existing bounded offline SP1
  builder/cache. Stop on missing objects or resource limits rather than silently
  downloading/rebuilding another SDK/image/target.
- [x] Run the smallest real packet in all four fresh VMs with nonzero gas and
  instructions; compare exact tag/mode/digest, raw metrics and setup-control
  subtraction. Rebuild/rerun all modes after changing the experimental ELF. A compile
  success or native replay alone does not complete this task.

## Task 2 — Reproducible campaign and controls

- [x] Retain portable sources/CLI, raw JSON reports and content hashes. Add focused
  tests for invalid metrics, wrong/missing journal identity, missing modes,
  mismatched artifacts/config/input and failed runs excluded from summaries.
- [x] Run an invalid state-root control and invalid required-QC signature control.
  Full mode must reject both; lower mode limitations remain explicitly labeled.
- [x] Measure available genuine empty and transaction-bearing ranges with the same
  fixed policy and ELF. Use one warmup cohort and two measured cohorts per case,
  fixed before the campaign. Report both repeats and their median/range; add a
  further repeat only if measurements reveal instability. Start with two blocks, then the
  transaction-bearing sample; expand to 100 blocks only within measured budgets.
  Keep per-mode worker deadline 180 seconds and driver deadline 205 seconds;
  any extension must be recorded before rerunning and retain resource bounds.
- [x] Report median and range across repeats, per-block/relative observed PGU
  deltas, raw setup counters and derived instruction estimates, actual QC/signature
  counts and input size. Terminate/reap an owned timed-out runtime before retrying.
- [x] Qualify a derived 3-of-4 terminal-QC variant if the existing canonical codec
  permits removing one vote without changing the original statement/blocks.
  Require current native full acceptance and unchanged digest, label it derived
  rather than a genuine capture, and keep a 2-of-4 insufficient-quorum negative.
  This varies actual signature count while retaining the original four-member set.
- [x] Keep missing larger-committee/transition/per-block-QC scenarios as explicit
  gaps or separately labeled synthetic sensitivity work; never fabricate captures.

## Task 3 — Independent verification and publication

- [x] Independently review the complete actual patch against the approved goal,
  reproduce journal/metric/delta checks and recheck any confirmed fixes.
- [x] Independently verify one real SP1 run and representative negative/control
  cases, result arithmetic and frozen provenance. Distinguish native, VM execute,
  genuine proof, and hardware SGX evidence.
- [x] Publish code, reproducible commands and a concise measured report with its
  sample limits. Update #322 TODO/status without merging #305 or claiming a
  production Etna ZK backend, full proof timing or comprehensive committee coverage.

## Completed measurement record

The [report](../../research/2026-12-04-etna-pos-workload.md) and
[raw evidence](../../../experiments/etna-pos-workload/results/2026-12-04/README.md)
retain 48 fresh VM executions: one excluded warmup and two measured quartets
for each of four cases. Both measured counter repeats match exactly. All 31
focused Python tests, owned Rust formatting, shell syntax, checksum and local
link/path checks passed. Independent source review and separate behavioral/data
verification found no unresolved material issue after the timeout/status fixes.
Production artifact checks report both RISC0 and SP1 current without rebuilding.

C−E inclusive PGU increases are 6.9431% (2 empty blocks), 12.8250% (35 blocks,
99 user transactions), and 13.3906% (100 empty blocks). A derived 3-of-4 QC
reduces the two-block C−E increment by 70,888 PGU, including codec effects.
The report preserves setup-control, stable-committee, captured-node provenance,
large-packet availability and execute-versus-proof limitations. Larger committees,
transitions and multiple required QCs are explicit unmeasured follow-ups.

This completes the diagnostic experiment, not production Etna ZK integration.
#322 remains draft until fresh-head CI passes and then needs new external review;
older-head review/CI do not apply to this publication. #305's upstream merge hold
is unchanged.
