"""Conditional Etna/Osaka cardinalities. Read ordered-bounds.md before using."""

import argparse

from bench import MAX_PACKET_BYTES

MAX_JSON_ENTRIES = (MAX_PACKET_BYTES - 1) // 2
OSAKA_TX_GAS = 1 << 24
BLOCK_START_GAS = 30_000_000
SYSTEM_CALLS = (BLOCK_START_GAS, OSAKA_TX_GAS, OSAKA_TX_GAS)


def levels(entries):
    """Maximum nonempty levels under Rust alloc's minimum degree of six."""
    if entries < 0:
        raise ValueError("negative entry count")
    minimum, height = 1, 0
    while minimum <= entries:
        height += 1
        minimum = 6 * (minimum + 1) - 1
    return height


def writer_nodes(nodes, writes, deletes):
    if not 0 <= deletes <= writes or nodes < 0:
        raise ValueError("invalid writer counts")
    return min(nodes, 65 * writes + 64 * 15 * deletes)


def accounts(gas, calls):
    # Conditional envelope for direct, delegated and implicit account loads.
    return 2 * (gas // 100) + 5 * calls


def peaks(block_gas, blocks, witness_nodes, codes):
    """Entry counts for one instance of each ordered table."""
    if min(block_gas, blocks) < 1 or min(witness_nodes, codes) < 0:
        raise ValueError("positive gas and blocks, nonnegative witness counts required")
    user = 5 * block_gas // 4
    tx = min(block_gas, OSAKA_TX_GAS)
    system = max(SYSTEM_CALLS)
    addresses = accounts(user, user // 21_000) + sum(accounts(g, 1) for g in SYSTEM_CALLS)
    slots = user // 1_900 + sum(g // 2_100 for g in SYSTEM_CALLS)
    return {
        "transaction journal accounts": accounts(tx, 1),
        "transaction access-list addresses": tx // 2_400,
        "transaction journal or access-list slots": tx // 1_900,
        "transaction transient keys": tx // 100,
        "system journal accounts": accounts(system, 1),
        "system journal slots": system // 2_100,
        "system transient keys": system // 100,
        "block accounts or storage roots": addresses,
        "distinct read roots per execution": addresses,
        "block persistent slots": slots,
        "block code cache incl. new hashes": codes + addresses + 2,
        "hydration digests or decoded storage nodes": witness_nodes,
        "hydration bytecode": codes,
        "writer proof, all slots deleted": writer_nodes(witness_nodes, slots, slots),
        "consensus storage roots per hydration": 2,
        "committee members per signing set": 128,
        "range anchor contexts or governance": blocks + 1,
    }


def hydrations(blocks):
    """Mode A, one execution and one snapshot per block, plus L1 and switch."""
    return 2 * blocks + 2 * (blocks + 1) + 2 + 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("block-gas", "blocks"):
        parser.add_argument("--" + name, required=True, type=int)
    for name in ("witness-nodes", "codes"):
        parser.add_argument("--" + name, type=int, default=MAX_JSON_ENTRIES,
                            help="maximum per hydration, defaults to loose JSON length bound")
    args = parser.parse_args()
    try:
        estimates = peaks(**vars(args))
    except ValueError as error:
        parser.error(str(error))
    print(f"{'conditional Osaka peak':<45} {'entries':>10} {'levels':>7} {'key comparisons':>16}")
    for table, entries in estimates.items():
        height = levels(entries)
        print(f"{table:<45} {entries:10d} {height:7d} {11 * height:16d}")
    count = hydrations(args.blocks)
    print(f"Mode A range work <= {count} hydrations, "
          f"{count * args.witness_nodes} node and {count * args.codes} code inputs")


if __name__ == "__main__":
    main()
