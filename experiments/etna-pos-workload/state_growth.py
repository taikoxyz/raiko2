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
LOADED_BATCHES = {
    (300, 0): ("4a3729e412463e5aad7a4f595140033f149dd903c2bf89966764a9c3f284dcd6", 769_303_767),
    (1100, 0): ("3656ddcd7ebe658c8ebb5ab72fb74cbdce163e0947cf46d697326931afe7aae1", 2_236_906_307),
    (1100, 8): ("f23a04f10e1777c36cc37bde408b8ed2a9644b6a7b64713de9e78457ba2e093e", 2_806_057_766),
}
BOUNDARIES = (7, 8, 10, 99, 101, 113, 826, 854, 948)
SEGMENTS = (0, 90, 300, 629, 1000, 1104)
# The 15,046-gas control hits the Amsterdam calldata floor. The gas charged
# for the read includes the full PUSH0, cold SLOAD and POP sequence.
EXTRA_GAS = 17_150 - 15_064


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


def read_payload(packet):
    data = packet.read_bytes()
    if data[:4] != b"ETN9" or len(data) < 8:
        raise ValueError(f"invalid Etna packet at {packet}")
    end = 8 + int.from_bytes(data[4:8], "little")
    if end > len(data):
        raise ValueError(f"truncated Etna metadata at {packet}")
    return json.loads(data[8:end])["payload"], data[end:]


def inspect_packet(packet, n, action):
    payload, frames = read_payload(packet)
    block, = payload["input"]["range"]["blocks"]
    execution, = payload["executions"]
    header = block["execution_header"]
    digest = bytes.fromhex(payload["expected_statement_hash"].removeprefix("0x"))
    if (
        len(digest) != 32
        or int(header["gasUsed"], 16) != n * (17_150 if action == "read" else 15_064)
        or int(header["gasLimit"], 16) != 45_000_000
    ):
        raise ValueError(f"unexpected fixture at {packet}")
    return {
        "digest": digest,
        "parent": header["parentHash"],
        "witness": (execution, frames),
        "gas": int(header["gasUsed"], 16),
    }


def execute(args, output, digest):
    packet = output / "packet.bin"
    before = bench.sha256_file(packet)
    run = bench.execute(args.runner, args.elf, packet, 2, 0, 100, output, 180)
    bench.validate_run(run, {}, digest)
    if bench.sha256_file(packet) != before:
        raise ValueError(f"packet changed during execution at {packet}")
    return bytes.fromhex(before), run["report"]


def export_storage(native, packet, n, layout, action, *, blocks=1, extra_slots=0):
    subprocess.run(
        [native, "--ignored", "etna_local_calibration", "--nocapture"],
        env=dict(
            os.environ,
            ETNA_BENCH_OUTPUT=str(packet),
            ETNA_N=str(n),
            ETNA_SHARED=str(layout == "shared").lower(),
            ETNA_READ=str(action == "read").lower(),
            ETNA_BLOCKS=str(blocks),
            ETNA_EXTRA_SLOTS=str(extra_slots),
        ),
        check=True,
        timeout=180,
    )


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
            packet = output / "packet.bin"
            export_storage(args.native, packet, n, layout, action)
            pair[action] = inspect_packet(packet, n, action)
            sha, report = execute(args, output, pair[action]["digest"])
            inputs.update(sha)
            row[key] = report["gas"]
            keccak[action] = report["sdk_execution_report"]["syscall_counts"]["KECCAK_PERMUTE"]
        check_pair(n, pair["control"], pair["read"])
        if keccak["read"] - keccak["control"] != 2 * n:
            raise ValueError(f"unexpected storage hash count at {layout} n={n}")
    return {"inputs": inputs.hexdigest(), **row}


def check_batch(sha, pgu, baseline):
    expected, limit = baseline
    if sha != expected:
        raise ValueError("different batch input")
    if not 0 < pgu <= limit:
        raise ValueError(f"batch PGU outside baseline: {pgu}")


def replay_batch(args, output, baseline):
    payload, _ = read_payload(output / "packet.bin")
    digest = bytes.fromhex(payload["expected_statement_hash"].removeprefix("0x"))
    sha, report = execute(args, output, digest)
    check_batch(sha.hex(), report["gas"], baseline)


def measure_batches(args):
    output = args.output / "batch"
    output.mkdir()
    packet = output / "packet.bin"
    subprocess.run(
        [args.native, "native_acceptance_verifies_genuine_ranges_and_exports_sgx_request"],
        env=dict(os.environ, RAIKO2_ETNA_TEST_REQUEST_OUTPUT=str(packet)),
        check=True, timeout=180,
    )
    replay_batch(args, output, (BATCH_SHA256, BATCH_PGU))
    for (n, extra), baseline in LOADED_BATCHES.items():
        bench.require_disk_reserve(args.output)
        output = args.output / f"batch_6_{n}_{extra}"
        output.mkdir()
        export_storage(args.native, output / "packet.bin", n, "distinct", "read",
                       blocks=6, extra_slots=extra)
        replay_batch(args, output, baseline)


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
    measure_batches(args)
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
