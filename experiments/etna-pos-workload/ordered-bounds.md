# Ordered table bounds for the Etna devnet experiment

Use these estimates to choose test sizes for the guest. They cover accepted
Mode A ranges in the Osaka configuration of raiko2 `c4924ea7` with Alethia
`1ba8a7fc` and Etna core `0eecec15`. The devnet enforces 45M gas per block
in [context.rs](../../crates/guest-common/src/etna/context.rs). The 100-block example matches the synthetic batch. Use the actual
range and witness policy when evaluating another campaign.

The calculator behind the bounds is `ordered_bounds.py` at `a08c89e1`. Run its
command from this directory in a checkout of that revision.

```sh
python3 ordered_bounds.py --block-gas 45000000 --blocks 100
rustc -Vv
rustc --edition 2021 -O tree_probe.rs -o /tmp/etna-tree-probe
/tmp/etna-tree-probe 3000000
```

## What the tree estimate buys

For Rust alloc's B-tree of degree 6, each non-root node has at least 5
keys. A nonempty root has at least 1. With L nonempty levels the minimum
size is `2 * 6^(L-1) - 1`. Thus 1, 11, 71, 431, 2591, 15551, 93311 and 559871
are the first sizes the occupancy formula allows for levels 1 through 8.
A linear search of at most 11 keys per node gives at most `11 * L`
key comparisons per point lookup. Splits, rebalancing, repeated searches,
allocation, key width, byte hashing and sorting need separate charges.

The host probe measured the following changes with rustc 1.97.1
(`8bab26f4f`, aarch64-apple-darwin). Its missing key is smaller than all
stored keys, so the current linear search compares once per visited node.
It checks every incremental size and samples each shown bulk pair at N-1
and N. Verify these implementation assumptions against each guest's
`alloc/collections/btree/{node,search}.rs`.

| Construction | First size observed or sampled at each new level |
| --- | --- |
| Ascending and descending insert | 1, 12, 89, 628, 4401, 30812, 215689, 1509828 |
| Sorted collect | 1, 12, 144, 1728, 20736, 248832, 2985984 |

Actual transitions depend on construction and removal history. Use the
occupancy bound for sizing, then measure both sides of transitions on each
guest ELF. The host probe measures comparisons only.

## Counting entries

Each row from `ordered_bounds.py` bounds one table instance under the
conditions below. A total slot count also bounds any one account's inner
table. Independent upper bounds can double-count the same gas.

* **Execution budgets.** Alethia `crates/block/src/{config,executor}.rs`
  limits user transactions to the remaining block gas and Osaka's 2^24 cap.
  Receipts charge at least 4/5 of gross gas after refunds, so user execution
  can collectively spend up to 56,250,000 gross gas. The 21,000 intrinsic
  bounds the transaction count. Allow two additional system calls of 2^24
  each for block hashes and beacon root, and 30M for block start. These calls
  have empty access lists. See Alethia `crates/evm/src/alloy.rs` and
  `crates/primitives/src/etna.rs`. No staking savings are assumed.
* **Journal and warm keys.** Each top-level transaction or system call
  finalizes its own journal. Access-list entries cost 2400 per address and
  1900 per slot, including unused entries. A fresh persistent slot must be
  prepaid or cold (at least 2100), even on a new account. See revm 43
  `context-interface/src/{cfg/gas,journaled_state/account}.rs` and
  `interpreter/src/instructions/host.rs`. TSTORE costs 100 per transient
  write. The precompile set is fixed by the fork and independent of input.
* **Account model.** Conditionally allow five implicit addresses per
  top-level execution (caller, destination or creation, delegated code,
  beneficiary, treasury) and two per 100 gross gas for other loads. This
  covers the assumed warm CALL plus delegation, external account reads,
  CREATE, SELFDESTRUCT, access-list and authorization processing. Require
  these same event limits on new code hashes, allowing all supplied codes
  and two empty-code sentinels separately. This counts repeated code
  changes at an address. Recheck implicit loads and event pricing whenever
  the handler, system calls, precompiles or fork change.
* **Block.** Union all touched keys across these executions, including
  reads retained by the cache after reverts. This bounds the cache,
  transitions, bundle, hashed post-state maps, address-to-root index and
  distinct roots read. Persistent slots total at most
  `29605 + 14285 + 2 * 7989 = 59868`, or 6 levels and 66 comparisons per
  point lookup. [Replay](../../crates/guest-common/src/etna/execution.rs)
  starts a fresh executor and sparse state each block.
* **Witness.** W is the largest selected node count (state index count if
  nonempty, otherwise inline state length), C the largest code count, over
  every execution, reference and anchor witness. Count duplicates and
  unused data. [SparseState](../../crates/stateless/src/sparse.rs) builds
  the digest and code indexes on every hydration. Decoded storage digests
  are a subset of the source. For w written slots including d deletions,
  one [writer proof](../../crates/stateless/src/sparse/storage_paths.rs)
  holds at most `min(W, 65*w + 960*d)` entries. Each descent consumes at
  least one of 64 nibbles, plus one terminal node. Deletion may add 15
  siblings per branch. This assumes a single transition with no later
  indexing of pending post-state tries.
* **Wire limit.** The diagnostic [reads](guest.rs) at most 64 MiB of
  JSON. Each nonempty array of N elements occupies at least 2N+1 bytes
  including commas and brackets. The [witness fields](../../crates/primitives/src/stateless.rs)
  are explicit arrays. Canonicalization can shrink them. Without smaller
  `--witness-nodes` and `--codes` limits, use 33,554,431 for each array
  independently. That gives 10 levels and at most 110 comparisons per
  point lookup. This intentionally loose bound applies only to this JSON
  input format. It permits impractical memory footprints.
* **Range.** For B blocks, at most B+1 committee anchors include the
  parent. [Consensus](../../crates/guest-common/src/etna/consensus.rs)
  can read 258 snapshot words and up to 128 missing signer seats from one
  staking address per block. It rebuilds the execution witness even with
  no requests. Reference and anchor reads target the inbox. The optional
  switch check reads two proxies. Count up to `2B + 2(B+1) + 2 + 1`
  hydrations for execution plus consensus, anchor governance plus contexts,
  two reference reads and the switch. Multiply this by W and C for input
  work. The example gives 405 hydrations across the range.

A gas cap alone supplies neither W nor C. Peak memory also depends on
bytes, concurrent objects, retained input and allocator behavior. These
calculations do not establish a guest cycle price, a safe block budget,
or bounds for a future fork with separate execution and state charges or
block access lists.
