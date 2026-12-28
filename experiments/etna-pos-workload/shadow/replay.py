"""Replay one saved Etna request locally. Never request a proof or submit a job."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

from zisk import load_json, measure, sha256


def check_report(report, verifier, expected):
    if not isinstance(report, dict) or report.get("mode") != "execute":
        raise ValueError("expected SP1 execute report")
    code = report.get("exit_code")
    if type(code) is not int or code != 0:
        raise ValueError("SP1 guest did not exit successfully")
    if str(report.get("verifier")).lower() != verifier.lower():
        raise ValueError("wrong SP1 child verifier")
    for key in ("statement_hash", "block_program_id", "range_pi"):
        if not re.fullmatch(r"0x[0-9a-fA-F]{64}", str(report.get(key))):
            raise ValueError(f"invalid SP1 {key}")
    if expected is not None and report["statement_hash"].lower() != expected.lower():
        raise ValueError("statement differs from expected hash")
    for key in ("gas", "instructions"):
        value = report.get(key)
        if type(value) is not int or not 0 < value < 2**64:
            raise ValueError(f"invalid SP1 {key}")
    if not isinstance(report.get("circuit_version"), str) or not report["circuit_version"]:
        raise ValueError("missing SP1 circuit version")


def replay(args, work):
    configured = os.environ.get("RAIKO2_GUEST_ELF_DIR", "crates/guests/elf")
    if not configured:
        raise ValueError("RAIKO2_GUEST_ELF_DIR must not be empty")
    guest_dir = Path(configured).resolve()
    tools = {"sp1": args.sp1.resolve(), "range": guest_dir / "sp1_etna_range.elf"}
    if args.zisk_elf:
        tools["zisk_elf"] = args.zisk_elf.resolve()
        for tool in ("ziskemu", "zisk-estimate"):
            path = shutil.which(tool)
            if not path:
                raise ValueError(f"missing {tool} on PATH")
            tools[tool] = Path(path).absolute()

    def run(stage, argv):
        # Keep witness-bearing stdout and stderr out of the measurement stream.
        try:
            estimating = stage == "zisk-estimate"
            result = subprocess.run(
                [tools[stage], *argv[1:]], timeout=args.timeout, check=True,
                env=dict(os.environ, RAIKO2_GUEST_ELF_DIR=str(guest_dir)),
                stdin=subprocess.DEVNULL, stderr=subprocess.STDOUT,
                stdout=subprocess.PIPE if estimating else subprocess.DEVNULL,
            )
            # In 1.5.0-alpha unpriced calls are only flagged in the tool log.
            if estimating and b"has no price in the coefficient file" in result.stdout:
                raise ValueError("ZisK estimator reported unpriced calls")
        except subprocess.TimeoutExpired:
            raise ValueError(f"{stage} timed out") from None
        except subprocess.CalledProcessError as error:
            raise ValueError(f"{stage} exited with {error.returncode}") from None

    with args.request.open("rb") as packet:
        prefix = packet.read(8)
        size = os.fstat(packet.fileno()).st_size
    metadata = int.from_bytes(prefix[4:], "little")
    if (len(prefix) != 8 or prefix[:4] != b"ETN9" or size > 512 * 1024**2
            or not 0 < metadata <= min(size, 64 * 1024**2) - 8):
        raise ValueError("invalid ETN9 request size or prefix")

    inputs = {**tools, "packet": args.request}
    digests = {name: sha256(path) for name, path in inputs.items()}
    output = work / "sp1.json"
    command = [
        "sp1", "--mode", "execute", "--request", args.request.resolve(), "--output", output,
        "--l1-chain-id", str(args.l1_chain_id), "--max-blocks", str(args.max_blocks),
        "--inbox", args.inbox, "--verifier", args.verifier,
    ]
    if args.zisk_elf:
        command += ["--zisk-input", work / "range.zisk"]
    start = time.monotonic()
    run("sp1", command)
    elapsed = time.monotonic() - start
    report = load_json(output)
    check_report(report, args.verifier, args.expected_statement)
    pair = measure(work, tools["zisk_elf"], report["range_pi"], run) if args.zisk_elf else None
    if any(sha256(path) != digests[name] for name, path in inputs.items()):
        raise ValueError("input or executable changed during replay")
    return {
        "schema": 1, "packet_sha256": digests.pop("packet"), "packet_bytes": size,
        "metadata_bytes": metadata, "artifacts_sha256": digests,
        "l1_chain_id": args.l1_chain_id, "max_blocks": args.max_blocks, "inbox": args.inbox,
        "statement_hash": report["statement_hash"], "range_pi": report["range_pi"],
        "statement_pinned": args.expected_statement is not None,
        "sp1": {
            "verifier": args.verifier, "block_program_id": report["block_program_id"],
            "circuit_version": report["circuit_version"], "pgu": report["gas"],
            "instructions": report["instructions"], "execute_cli_seconds": elapsed,
        },
        "zisk": pair,
    }


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--sp1", type=Path, required=True, help="path to prove_etna_sp1")
    cli.add_argument("--request", type=Path, required=True)
    cli.add_argument("--inbox", required=True)
    cli.add_argument("--verifier", required=True, help="SP1 child address")
    cli.add_argument("--l1-chain-id", type=int, required=True)
    cli.add_argument("--max-blocks", type=int, required=True)
    cli.add_argument("--expected-statement", help="require this statement hash")
    cli.add_argument("--zisk-elf", type=Path, help="also run ziskemu and zisk-estimate")
    cli.add_argument("--timeout", type=int, default=600, help="seconds per process")
    args = cli.parse_args()
    if args.timeout < 1:
        cli.error("timeout must be positive")
    try:
        with tempfile.TemporaryDirectory() as work:
            row = replay(args, Path(work))
        print(json.dumps(row, allow_nan=False))
    except ValueError as error:
        sys.exit(str(error))
    except OSError:
        sys.exit("cannot access replay files or tools")


if __name__ == "__main__":
    main()
