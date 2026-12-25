# Per-block QC SP1 workload, 2026-12-05

> The guest stopped verifying embedded QCs on 2026-12-25. These results are historical.

> The 2026-12-06 integration carries forward the per-block QC verifier and uses the
> [mainline Alethia Reth pin](../superpowers/plans/2026-12-03-etna-review-followup.md#mainline-alethia-alignment-2026-12-06).
> The measurements below apply to the experimental ELF and source snapshot listed
> under [Reproduction and limits](#reproduction-and-limits).

Extra consensus verification now costs **7.50% / 13.97% / 14.78%** over execution
on the genuine 2/35/100-block samples, versus **6.94% / 12.82% / 13.39%** before.
Complete acceptance PGU increases **0.51% / 1.00% / 1.18%** versus the historical
ELF. The added work is real, but whole-range cost does not scale with signature
count alone.


This campaign measures the stronger shared Etna relation after every actual
embedded QC is checked. It supersedes the workload interpretation of the
[historical endpoint-only campaign](2026-12-04-etna-pos-workload.md); its raw
results remain unchanged. E already executes Etna PoS state maintenance, so
C−E is additional off-EVM verification, not a complete Etna-versus-Unzen delta.

## Results

One excluded warmup plus two measured E/C/A/D quartets per case completed:
48 fresh SP1 VM executions. Both measured repeats have identical PGU, instruction
and syscall counters; wall times vary. All four modes use one new ELF and the
exact same input/policy per case. No measurement deadline was extended.

| Case (blocks / user tx) | QCs / signatures verified | E PGU | C PGU | A PGU | D PGU |
| --- | ---: | ---: | ---: | ---: | ---: |
| Genuine 2 / 0 tx | 3 / 12 | 136,909,422 | 147,177,619 | 148,844,205 | 91,330,142 |
| Genuine 35 / 99 tx | 36 / 144 | 1,351,582,021 | 1,540,438,932 | 1,541,673,597 | 790,311,620 |
| Genuine 100 / 0 tx | 101 / 404 | 3,131,970,063 | 3,594,725,785 | 3,596,241,745 | 2,058,313,456 |
| Derived 2 / terminal 3-of-4 | 3 / 11 | 136,896,076 | 147,093,387 | 148,757,975 | 91,316,797 |

E is execution/DA/anchor/history; C adds committee/governance and all actual
embedded plus standalone QC checks; A is full acceptance; D is setup only and
does not verify validity. Counts include the incoming parent QC. There are no
committee changes in these captures; each has one standalone terminal QC.

| Case | Old C−E PGU | New C−E PGU | Old C/E increase | New C/E increase | Full A old→new increase |
| --- | ---: | ---: | ---: | ---: | ---: |
| Genuine 2 / 0 tx | 9,506,528 | 10,268,197 | 6.9431% | 7.5000% | 0.5097% |
| Genuine 35 / 99 tx | 173,369,342 | 188,856,911 | 12.8250% | 13.9730% | 1.0048% |
| Genuine 100 / 0 tx | 419,470,436 | 462,755,722 | 13.3906% | 14.7752% | 1.1780% |
| Derived 2 / terminal 3-of-4 | 9,435,640 | 10,197,311 | 6.8920% | 7.4489% | 0.5100% |

Old/new use different ELF identities. Compare the observed within-ELF C−E
increments; their difference includes compiler/layout residuals and the complete
added QC/body processing. It is not an isolated signature unit price.

Inclusive PGU includes substantial JSON/setup. Separately, the derived instruction
estimate `(I_C−I_E)/(I_E−I_D)` is shown below. It retains dispatch/framing/compiler
residuals and is neither exact tracked phase cycles nor a PGU estimate.

| Case | C−E PGU/block | C over E adjusted instruction estimate | A−C PGU | A−E PGU | A/E increase |
| --- | ---: | ---: | ---: | ---: | ---: |
| Genuine 2 / 0 tx | 5,134,098.50 | 19.6530% | 1,666,586 | 11,934,783 | 8.7173% |
| Genuine 35 / 99 tx | 5,395,911.74 | 27.8036% | 1,234,665 | 190,091,576 | 14.0644% |
| Genuine 100 / 0 tx | 4,627,557.22 | 39.4501% | 1,515,960 | 464,271,682 | 14.8236% |
| Derived 2 / terminal 3-of-4 | 5,098,655.50 | 19.5221% | 1,664,588 | 11,861,899 | 8.6649% |

## Curve and hash work

Raw C−E syscall differences confirm the extra signatures are executed.

| Case | Keccak permutations | SHA compress / extend, each | secp256k1 ADD | secp256k1 DOUBLE |
| --- | ---: | ---: | ---: | ---: |
| Genuine 2 / 0 tx | 2,328 | 424 | 3,123 | 6,144 |
| Genuine 35 / 99 tx | 45,090 | 7,631 | 36,695 | 73,728 |
| Genuine 100 / 0 tx | 105,823 | 15,712 | 102,959 | 206,848 |
| Derived 2 / terminal 3-of-4 | 2,326 | 424 | 2,865 | 5,632 |

The derived terminal 3-of-4 case saves 70,886 PGU in C−E versus four
votes. Embedded/body inputs are otherwise unchanged; certificate encoding and
parse effects remain included. This is certificate sensitivity, not a pure
ECDSA microbenchmark. Per-block state-witness authentication still performs
substantial work independently of signatures; no exact function-level PGU
attribution is claimed from syscall totals.

## Independent checks

Independent review verified the frozen compiler inputs and measurement method.
A separate checker audited all 48 raw reports, complete opcode/syscall maps,
input/ELF/setup hashes, actual signature counts and measured-only statistics.
An independent new-ELF A replay reproduced the exact two-block journal and
counters. Wrong-state-root and corrupted-terminal-QC controls both returned
guest exit 1 with an empty journal and were rejected by the sample gate, even
though the host executor returned 0. These three checks are separate from
campaign statistics. Raw control reports are included with the evidence.

## Reproduction and limits

- Source commit `df283618d2559f56249a281780ee98fd063f4fd5`, production relation
  SHA-256 `d94669c2d58f5aef323eb56cf84632f8fb9b321e8fffbab5a9552336b5d5fea1`.
- New experimental ELF SHA-256 `b183d9cbc20b24f0ac701df26dc011e8c439231680019445eefe37b51e1ab9d9`.
- Same diagnostic guest wrapper/crypto/ABI, derived manifest/lock, SP1 SDK 6.8.1 and cached
  toolchain/runtime images as the old campaign. All 561 locked package identities
  match. The 243 current local Rust/Cargo inputs were independently hash-checked.
- Existing corrected runner reused byte-for-byte. Cached build took 34.24 s;
  only local diagnostic target dependencies recompiled. No SDK, kernel, image
  or RISC0 build, separate target, live service or registered artifact changed.
- Per VM: two CPUs, 8 GiB memory, private 5 GiB shared memory, executable
  512 MiB tmpfs, offline and read-only root/inputs. Worker/driver 180/205 s.
  Gas trace defaults: 134,217,728 memory entries/chunk, two slots. Profiling
  is disabled; empty phase maps are retained. SDK raw gas and normalized
  `ExecutionReport::gas()` stay separately recorded.
- The first wrapper copy lost its executable bit and failed before any VM
  started. The attempt was retained separately, its original executable mode
  restored, and the complete fresh campaign ran. No failed cost sample enters
  statistics. No protocol/source workaround was made for that setup issue.
- Native full qualification rechecked each unchanged packet. Old actual node
  revisions were not embedded by the original producers. The stable four-member
  captures do not measure larger committees, committee changes or multiple anchors.
- These are gas-estimator VM executions, not full-proof generation latency or
  production proving throughput. Experimental compilation does not refresh
  production SP1 provenance or deploy the new SGX predicate. RISC0 remains deferred.

[Sources and reproduction commands](../../experiments/etna-pos-workload/README.md)
and [all raw measurements, hashes and provenance](../../experiments/etna-pos-workload/results/2026-12-05-per-block-qc-sp1/README.md)
retain the comparison. Two small packet fixtures are committed; exact larger
packets still require the separately retained archive identified by their hashes.
