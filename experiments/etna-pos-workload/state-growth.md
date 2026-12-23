# SP1 ordered state regression

This experiment checks whether an SP1 change preserves the native statement
and stays within the measured cost of fixed Etna inputs. The measurements
use the [Mode A diagnostic](guest.rs) at `c4924ea7` with SDK 6.8.1.
The checked-in Shasta proposal guest has a separate CI check.

## Results on 2026-12-15

Each mode A run verified the full 49-byte journal, including the native
32-byte digest. All 184 single-block packets, three six-block batches and the
100-block control passed twice. A fresh Cargo build of the native fixture reproduced every input byte.
Repeated executions gave identical PGU, instruction counts
and public values. PGU comes from `ExecutionReport::gas()`.

| Sample | User gas | PGU | Request bytes |
| --- | ---: | ---: | ---: |
| 1,104 reads, distinct roots | 25,557,600 | 399,271,577 | 2,347,636 |
| Same state, reads skipped | 23,234,784 | 380,769,202 | 2,346,995 |
| 1,104 reads, shared root | 25,557,600 | 386,179,032 | 2,253,870 |
| Same state, reads skipped | 23,234,784 | 374,546,087 | 2,253,237 |
| 6 blocks × 300 calls, one read per call | 41,670,000 | 769,303,767 | 4,557,999 |
| 6 blocks × 1,100 calls, one read per call | 152,790,000 | 2,236,906,307 | 13,371,866 |
| 6 blocks × 1,100 calls, nine reads per call | 263,934,000 | 2,806,057,766 | 13,794,961 |
| 100 blocks with three fallback keys and no user transactions | 0 | 1,265,447,902 | 21,966,074 |

The largest single-block execution witness was 606,264 bytes in compact
JSON. The highest first-pass runner RSS on macOS was 2,755,772,416 bytes
for a single block, 5,529,174,016 bytes for the six-block batches and
5,032,787,968 bytes for the 100-block control. These are host
process measurements. The SDK reported zero touched addresses, which
provides no useful guest peak-memory estimate.

For each size, 128 signers authenticate one synthetic block with test staking
code. Each transaction calls a different contract with one initialized slot.
One nonzero calldata byte selects the read or the skip path. Within a pair
the parent and execution witness match. Reading costs 2,104 extra gas and
two additional Keccak permutations per call. The read and control statements
differ, so each has its own native digest. At 1,104 calls the original
execution items occupy 123,905 and 123,904 bytes. At 1,105 the fixture
hits the [124,000-byte limit](../../crates/protocol-etna/src/projection.rs).
The one-read layout runs out of bytes before it reaches 45M gas.

The six-block fixtures use 128 signers and distinct storage roots. They
advance sender nonces across blocks and raise the fee cap after block one
to accommodate the computed base fee. The largest fixture adds eight
cold reads of empty slots per call. Each costs 2,105 gas including PUSH1
and POP. Each block uses 43,989,000 of 45,000,000 gas before accounting
for the separately metered block-start call. Its batch carries four blobs
and 4,088,169 bytes of execution witnesses in compact JSON. These runs
exercise repeated block execution. They do not bound other transaction
mixes, committee changes or system call costs.

For each layout let D(n) be read PGU minus control PGU. Each entry below
is `(D(hi) - D(lo)) / (2104 * (hi - lo))`.

| Calls | Shared PGU/gas | Distinct PGU/gas |
| --- | ---: | ---: |
| 0–90 | 4.50 | 6.75 |
| 90–300 | 4.94 | 7.17 |
| 300–629 | 5.09 | 7.70 |
| 629–1,000 | 7.06 | 9.46 |
| 1,000–1,104 | -1.99 | 6.12 |

The negative slope and large local jumps limit interpretation. The signed
transactions, block commitments and signatures also change. For example,
the number of SECP256K1 additions differs by 673 between the shared pair at
1,104. The distinct pair's D jumps by 1,000,575 PGU from 825 to 826 and
drops by 970,093 from 853 to 854. The experiment cannot attribute those
changes to tree depth alone.

[The gate](state_growth.py) pins each whole-block and batch PGU.
It compares signed differences over the five intervals and across each
depth transition below. The denominators match exactly. The tolerance is
zero for these reproducible counters. A cheaper control can therefore
trigger review. [Each CSV row](results/state-growth.csv) pins the SHA-256
of the four binary packet hashes in column order. A changed input, failed
execution or changed journal fails the run.

## Which boundaries were exercised

The [comparison probe](rank_guest.rs) replays first insertions by sorted
key rank, preserving order. A miss below the smallest key compares once
per visited level with this implementation. Native and SP1 probes agreed.
The table lists transaction counts, measured separately from Mode A PGU.

| Table in the distinct read case | Entries before writeback for n > 0 | Calls at depth increases |
| --- | --- | --- |
| Distinct roots read | n + 2 | 10, 99, 854 |
| Address to storage root | n + 4 | 8, 101, 826 |
| Decoded storage digests | n + 4 | 8, 113, 948 |

Writeback inserts one additional address, raising the depth at seven calls.
For the shared read case only three roots and five decoded nodes were seen.
The control has two roots and four decoded nodes. The
[table bounds](ordered-bounds.md) cover other lifetimes and insertion orders.

The guest now reads encoded nodes and keeps only the table from address to
storage root. The other two tables exist only on the host.

## Reproduce

Use the source, native exporter, patch and checks from `a08c89e1` to reproduce
the historical baseline above. Amsterdam headers change packet hashes even for
empty Etna blocks. The v9 packet also changes the input hashes. Its native
exporter checks transaction counts before writing each packet. The driver
checks the gas used against the call count and action for each single-block fixture.
With one byte of calldata the control costs 15,064 gas after the floor and
the read costs 17,150, a difference of 2,086. Keep the historical PGU limits
and input hashes until a new measurement covers the Amsterdam inputs.

Build the [diagnostic and SDK runner](README.md#prepare-the-guest) from an
unmodified snapshot. The Mode A ELF SHA-256 was
`ffa68ad8a10e21c4d696725e881f3615d43411e5e3f1ff93fcc7a1940ef26922`.
The derived lock SHA-256 was
`589d50b49463e9208715c78c8a2a7aef69f354f2395d0dabe61ca652fa6cac8c`.
All 563 locked package identities matched the SP1 lock.

Use a separate disposable source copy for the native exporter. The patch
only extends test fixtures. Set `runner` and `elf` to absolute paths and
`out` to a new directory. Run from the root of the disposable copy.

```sh
experiment=experiments/etna-pos-workload
export CARGO_TARGET_DIR="$PWD/target"
git apply "$experiment/fixtures/storage-scale.patch"
cargo test --locked -p raiko2-guest-common --lib --no-run --message-format=json > build.jsonl
native=$(python3 -c 'import json
rows = map(json.loads, open("build.jsonl"))
path, = [r["executable"] for r in rows if r.get("executable") and r["target"]["name"] == "raiko2_guest_common"]
print(path)')
python3 "$experiment/state_growth.py" --native "$native" --runner "$runner" --elf "$elf" --output "$out"
```

To regenerate the key ranks after the sweep, apply the trace patch in that
same disposable native copy. Trace prints are excluded from the benchmark.

```sh
git apply "$experiment/fixtures/rank-trace.patch"
ETNA_N=1104 ETNA_SHARED=false ETNA_READ=true ETNA_BENCH_OUTPUT="$out/traced.json" \
  cargo test --locked -p raiko2-guest-common --lib etna_local_calibration -- --ignored --nocapture > "$out/trace.log" 2>&1
cmp "$out/traced.json" "$out/distinct_read_1104/packet.json"
python3 "$experiment/rank_trace.py" "$out/trace.log" "$out/ranks"
rustc --edition 2021 -O "$experiment/rank_guest.rs" -o "$out/depth"
"$out/depth" "$out/ranks"
```

For SP1 add a second `[[bin]]` to the disposable diagnostic manifest with
`name = "sp1-etna-depth"` and `path = "rank_guest.rs"`. Build that target
with the same toolchain. Run `"$runner" "$depth_elf" "$out/ranks" 2 0 100 "$out/depth.json"`.
Decode the hex public values as UTF-8 and compare with the host probe.

## Scope

CI exercises the [checked-in Shasta ELF](../../crates/prover/tests/sp1_ordered_state.rs)
on mainnet proposal 41455, the SP1 guest's ordered collection tests, and
the offline experiment checks. The Etna sweep above is a separate local
run. Its ceilings are regression baselines. Production acceptance still
needs an Etna candidate ELF, coverage of other state operations and
insertion orders, a conservative cost per operation, peak guest memory
and worst-case block and batch budgets under the selected rules.
