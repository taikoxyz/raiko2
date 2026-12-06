# Etna Comet verification workload, 2026-12-04

> Historical measurement of the endpoint/change-point QC relation at
> `ede73d56fc3037bf62ee067b4a279e1b065a2043`. The author subsequently required
> actual per-block QC verification; see the
> [correction plan](../superpowers/plans/2026-12-04-etna-per-block-qc.md).
> These immutable results do not establish the cost or completeness of that
> stronger predicate. Its cost must be remeasured with a newly identified ELF.
> The [2026-12-05 rerun](2026-12-05-etna-per-block-qc-workload.md) now records that stronger relation separately.


On the available genuine Etna captures, adding off-EVM Comet verification to
execution increased inclusive SP1 proverGas by **6.94% on 2 empty blocks,
12.82% on 35 blocks with 99 user transactions, and 13.39% on 100 empty blocks**.
The increase is measurable. These samples do not establish worst-case scaling.

The execution baseline already runs Etna's PoS/staking state-maintenance
systemcalls. This experiment measures the additional consensus verification
relation, **not the complete Etna-versus-Unzen migration cost**.

## Method and frozen identities

The [experiment sources and reproduction commands](../../experiments/etna-pos-workload/README.md)
use one ELF, identical packet bytes and policy per case, and four fresh VMs:

| Mode | Work performed |
| --- | --- |
| E (0) | Existing execution/STF, DA/KZG, derivation, anchor and history checks |
| C (1) | E plus native block/LastCommit parsing, committee/governance authentication and required QC verification |
| A (2) | Full existing acceptance, including authenticated origin/context, timing and final header predicates |
| D (3) | Common decode/config/witness setup only; copies the expected digest without verifying it |

D is a diagnostic control and cannot establish proof validity. The benchmark
journal is separate from production public values: `ETNA-WORKLOAD-V1`, one
mode byte, then the 32-byte bare landing digest. All three verification modes
must return that same expected digest; all four modes must pass the driver.

- Source checkpoint: `79df533e1fe9ba699ed977eda1463bc3bfb579b6`, based on
  `98bd1a7ddd34ee28417a178c43371cc0478218e5`. Guest SHA-256:
  `c744f0a771fdcd106cd7cbde38064035d6b343402ff4bf4bf0137b7963211198`.
- One experimental ELF, SHA-256
  `a8b3cdbb6600475c9cbf7ce3d0c94c746eecf719299afb12041a1630462ac4ce`.
  Production SP1 crypto hooks and memory ABI are included unchanged.
- SP1 SDK 6.8.1, `calculate_gas(true)`, normalized
  `ExecutionReport::gas()`. Nested raw SDK gas is retained separately.
  Cached SDK profiling is disabled; empty phase maps are retained.
- The disposable manifest derives from production SP1 pins/patches. All
  561 locked package identities/checksums match; feature reachability is
  not asserted identical. Production manifests, locks, artifact registry,
  ELF/VK and dependency pins are untouched.
- Same origin 0 and configured maximum 100 blocks. Actual range size is
  `h - p`, not the configured maximum. Native full acceptance and Q-state
  origin authentication qualified every packet before VM measurement.
- One excluded warmup plus two measured quartets per case, fixed beforehand:
  **48 independent VM executions**. No timeouts, deadline extensions or censored
  samples. Each VM used two CPUs, 8 GiB memory, private 5 GiB shared memory,
  executable 512 MiB tmpfs, no network and read-only root/inputs. Worker/driver
  deadlines were 180/205 seconds. Existing shared caches were reused.

## Measured counters

These are medians over two measured repeats. Both repeats had exactly identical
PGU, instruction and syscall counts, so their ranges have equal endpoints.
The [machine-readable summary](../../experiments/etna-pos-workload/results/2026-12-04/summary.json)
contains both repeats and timing ranges; warmups remain separately identified.

| Case | E PGU | C PGU | A PGU | D PGU |
| --- | ---: | ---: | ---: | ---: |
| Genuine 2 blocks, 0 user tx | 136,921,272 | 146,427,800 | 148,089,324 | 91,342,316 |
| Genuine 35 blocks, 99 user tx | 1,351,812,918 | 1,525,182,260 | 1,526,336,593 | 790,524,122 |
| Genuine 100 blocks, 0 user tx | 3,132,568,161 | 3,552,038,597 | 3,554,369,583 | 2,058,920,552 |
| Derived 2 blocks, 3-of-4 QC | 136,907,927 | 146,343,567 | 148,003,096 | 91,328,971 |

| Case | C−E PGU | C−E / block | C over E PGU | C over E adjusted instructions | A−C PGU | A over C PGU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Genuine 2 | 9,506,528 | 4,753,264 | 6.9431% | 18.2121% | 1,661,524 | 1.1347% |
| Genuine 35 | 173,369,342 | 4,953,409.77 | 12.8250% | 25.3682% | 1,154,333 | 0.0757% |
| Genuine 100 | 419,470,436 | 4,194,704.36 | 13.3906% | 35.5771% | 2,330,986 | 0.0656% |
| Derived 2 | 9,435,640 | 4,717,820 | 6.8920% | 18.0812% | 1,659,529 | 1.1340% |

The complete A−E increases are 11,168,052 PGU (8.1565%) for genuine 2,
174,523,675 PGU (12.9103%) for genuine 35, and 421,801,422 PGU
(13.4650%) for genuine 100. These retain the same E denominator.

Inclusive PGU includes JSON decode and setup, which are substantial. The
adjusted instruction column computes `(I_C - I_E) / (I_E - I_D)`; it is a
setup-control-subtracted estimate, not separately tracked phase cycles or a
PGU estimate. Mode dispatch, framing and compiler effects leave residuals.
Do not subtract PGU and assume an exact separately priced phase.

The 100-block A SDK execution calls took 52.280–52.724 seconds. These are
**VM execution measurements, not proof-generation time or proving throughput**.
No genuine ZK proof or GPU benchmark was run.

## What grows, and what this does not isolate

Every genuine capture has one blob, one consumed anchor, four equal-power
committee members, no committee changes and one terminal required QC with
four verified signatures. Carried LastCommit slots are respectively 8, 140
and 400; they are hashed/used for miss data, not all individually verified as
certificates. Required QCs and actually verified non-Absent signatures must be
counted from the verifier path, rather than multiplying blocks by committee size.

| C−E syscall increment | 2 blocks | 35 blocks | 100 blocks | Derived 2, 3 signatures |
| --- | ---: | ---: | ---: | ---: |
| Keccak permutations | 2,310 | 44,808 | 105,021 | 2,308 |
| SHA compress / extend, each | 316 | 4,844 | 9,038 | 316 |
| secp256k1 add | 1,047 | 1,046 | 1,019 | 789 |
| secp256k1 double | 2,048 | 2,048 | 2,048 | 1,536 |

Hash calls rise across these captures while curve work stays approximately
constant. Source inspection identifies repeated committee storage-witness
hydration/authentication and block/body/LastCommit hashing as candidates for
later attribution. These counts do not assign PGU to a particular function.
The captures also differ in transactions, state and witness shapes.

The derived packet replaces only the terminal QC's fourth vote with canonical
Absent. The same statement, original blocks, remaining signatures and landing
digest pass native full acceptance. A 2-of-4 variant fails specifically on
quorum. Reducing four signatures to three decreases C−E by **70,888 PGU**;
this includes certificate encoding and parse differences and is not an isolated
ECDSA price. No new keys or signatures were generated.

## Controls, evidence and limits

Independent verification reproduced one genuine A VM run and rejected both a
wrong state root and a corrupted required-QC signature: guest exit 1 and empty
journal, excluded by the report gate even though the host executor returned.
31 focused driver/isolation/independent tests cover failed/zero metrics,
identity/journal mismatches, missing modes, exact integer status fields and
owned-container timeout cleanup. Existing production guest artifact checks
reported both RISC0 and SP1 current without recompilation.

The [retained evidence](../../experiments/etna-pos-workload/results/2026-12-04/README.md)
includes all 48 raw SDK reports/cohorts, native qualification, independent
controls, source/toolchain/runtime identities, corrected-runner readback and
SHA-256 checksums. Two small complete compressed inputs are committed. The
larger 35/100-block inputs are identified by exact hashes and retained in the
local campaign bundle; they are not downloadable fixtures in this PR. Another
machine can reproduce the two-block cases from this checkout, while exact
large-case replay additionally requires those archived packets.

The campaign runner redundantly inserted the same raw SDK report into one JSON
map key after execution timing. Published source removes that duplicate. The
actual compiled campaign source/binary hashes remain recorded separately; the
corrected binary reproduced the full A journal/report exactly except elapsed
time. The guest ELF did not change.

The original packet producers did not embed an exact node/source revision.
Reviewed protocol and benchmark source identities are recorded separately;
they are not asserted to be the captured node revision.

Still unmeasured: larger committees, committee transitions, multiple required
QCs, full PoS-versus-Unzen cost, real proof-generation latency and worst-case
admission budgets. The next attribution experiment should separate repeated
state authentication and block hashing before considering verifier changes;
production relation changes require their own correctness review.
