"""Compare matched Etna storage reads on the SP1 Mode A guest."""

import argparse
import csv
import hashlib
from itertools import pairwise
import json
import os
from pathlib import Path
import subprocess

import bench

BASELINE = Path(__file__).with_name("results") / "state-growth.csv"
LAYOUTS = ("shared", "distinct")
COLUMNS = tuple(f"{layout}_{action}" for layout in LAYOUTS for action in ("control", "read"))
FIELDS = ("n", "inputs", *COLUMNS)
BATCH_SHA256 = "8e72360afd04c99736af769c9c6f85fa997955a905392e4a6c74360b8b9ab1c1"
BATCH_PGU = 1_265_447_902
BOUNDARIES = (7, 8, 10, 99, 101, 113, 826, 854, 948)
SEGMENTS = (0, 90, 300, 629, 1000, 1104)
EXTRA_GAS = 2104  # PUSH0, cold SLOAD, POP


def load(path):
    rows = {}
    with path.open(newline="") as file:
        for row in csv.DictReader(file):
            n = int(row["n"])
            if n in rows or n < 0:
                raise ValueError(f"unexpected size {n}")
            rows[n] = {"inputs": row["inputs"], **{k: int(row[k]) for k in COLUMNS}}
    return rows


def delta(row, layout):
    return row[f"{layout}_read"] - row[f"{layout}_control"]


def check(rows, reference):
    required = set(SEGMENTS) | {n - side for n in BOUNDARIES for side in (0, 1)}
    if rows.keys() != reference.keys() or not required <= rows.keys():
        raise ValueError("incomplete or unexpected sizes")
    for n, row in rows.items():
        if len(bytes.fromhex(row["inputs"])) != 32 or row["inputs"] != reference[n]["inputs"]:
            raise ValueError(f"different input at n={n}")
        for key in COLUMNS:
            if not 0 < row[key] <= reference[n][key]:
                raise ValueError(f"block PGU outside baseline at n={n} for {key}")
    intervals = [*pairwise(SEGMENTS), *((n - 1, n) for n in BOUNDARIES)]
    for layout in LAYOUTS:
        for lo, hi in intervals:
            change = delta(rows[hi], layout) - delta(rows[lo], layout)
            limit = delta(reference[hi], layout) - delta(reference[lo], layout)
            if change > limit:
                raise ValueError(f"{layout} slope exceeded baseline at {lo}..{hi}")


def check_pair(n, control, read):
    if control["parent"] != read["parent"] or control["witness"] != read["witness"]:
        raise ValueError("unmatched parent or execution witness")
    if read["gas"] - control["gas"] != EXTRA_GAS * n:
        raise ValueError("unexpected marginal gas")


def inspect_packet(packet, n):
    payload = json.loads(packet.read_bytes())["payload"]
    block, = payload["input"]["range"]["blocks"]
    execution, = payload["executions"]
    header = block["execution_header"]
    digest = bytes.fromhex(payload["expected_statement_hash"].removeprefix("0x"))
    if (
        len(digest) != 32
        or len(block["execution_transactions"]) != n
        or int(header["gasLimit"], 16) != 45_000_000
    ):
        raise ValueError(f"unexpected fixture at {packet}")
    return {
        "digest": digest,
        "parent": header["parentHash"],
        "witness": execution["witness"],
        "gas": int(header["gasUsed"], 16),
    }


def execute(args, output, digest):
    packet = output / "packet.json"
    before = bench.sha256_file(packet)
    run = bench.execute(args.runner, args.elf, packet, 2, 0, 100, output, 180)
    bench.validate_run(run, {}, digest)
    if bench.sha256_file(packet) != before:
        raise ValueError(f"packet changed during execution at {packet}")
    return bytes.fromhex(before), run["report"]


def measure_size(args, n):
    inputs = hashlib.sha256()
    row = {}
    for layout in LAYOUTS:
        pair = {}
        keccak = {}
        for action in ("control", "read"):
            key = f"{layout}_{action}"
            output = args.output / f"{key}_{n}"
            bench.require_disk_reserve(args.output)
            output.mkdir()
            packet = output / "packet.json"
            subprocess.run(
                [args.native, "--ignored", "etna_local_calibration", "--nocapture"],
                env=dict(
                    os.environ,
                    ETNA_BENCH_OUTPUT=str(packet),
                    ETNA_N=str(n),
                    ETNA_SHARED=str(layout == "shared").lower(),
                    ETNA_READ=str(action == "read").lower(),
                ),
                check=True,
                timeout=180,
            )
            pair[action] = inspect_packet(packet, n)
            sha, report = execute(args, output, pair[action]["digest"])
            inputs.update(sha)
            row[key] = report["gas"]
            keccak[action] = report["sdk_execution_report"]["syscall_counts"]["KECCAK_PERMUTE"]
        check_pair(n, pair["control"], pair["read"])
        if keccak["read"] - keccak["control"] != 2 * n:
            raise ValueError(f"unexpected storage hash count at {layout} n={n}")
    return {"inputs": inputs.hexdigest(), **row}


def measure_batch(args):
    output = args.output / "batch"
    output.mkdir()
    packet = output / "packet.json"
    subprocess.run(
        [args.native, "native_acceptance_verifies_genuine_ranges_and_exports_sgx_request"],
        env=dict(os.environ, RAIKO2_ETNA_TEST_REQUEST_OUTPUT=str(packet)),
        check=True, timeout=180,
    )
    if bench.sha256_file(packet) != BATCH_SHA256:
        raise ValueError("different 100-block input")
    payload = json.loads(packet.read_bytes())["payload"]
    _, report = execute(args, output, bytes.fromhex(payload["expected_statement_hash"][2:]))
    if report["gas"] > BATCH_PGU:
        raise ValueError(f"batch PGU outside baseline: {report['gas']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("native", "runner", "elf", "output"):
        parser.add_argument("--" + name, required=True, type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    identity = {p: bench.sha256_file(p) for p in (args.native, args.runner, args.elf)}
    (args.output / "sha256.txt").write_text("".join(f"{h}  {p}\n" for p, h in identity.items()))
    reference = load(BASELINE)
    check(reference, reference)
    bench.require_disk_reserve(args.output)
    measure_batch(args)
    rows = {}
    with (args.output / BASELINE.name).open("x", newline="") as file:
        writer = csv.DictWriter(file, FIELDS, lineterminator="\n")
        writer.writeheader()
        for n in sorted(reference):
            rows[n] = measure_size(args, n)
            writer.writerow({"n": n, **rows[n]})
            file.flush()
    if any(bench.sha256_file(p) != h for p, h in identity.items()):
        raise ValueError("benchmark binaries changed during execution")
    check(rows, reference)


if __name__ == "__main__":
    main()
