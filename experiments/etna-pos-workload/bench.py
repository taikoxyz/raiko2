"""Prepare and run the standalone Etna workload diagnostic."""

import argparse
from contextlib import suppress
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tomllib

TAG = b"ETNA-WORKLOAD-V1"
MODES = (0, 1, 2, 3)
PHASES = ("etna_setup", "etna_verify")
MAX_PACKET_BYTES = 64 * 1024 * 1024
DISK_RESERVE_BYTES = 8 * 1024**3
TERMINATION_GRACE_SECONDS = 15


def positive_integer(value):
    return type(value) is int and value > 0


def validate_run(row, identity, digest):
    mode = row.get("mode")
    if type(mode) is not int or mode not in MODES:
        raise ValueError("unexpected mode")
    for key, value in identity.items():
        if row.get(key) != value:
            raise ValueError(f"mismatched {key} for mode {mode}")
    report = row.get("report")
    returncode = row.get("returncode")
    exit_code = report.get("exit_code") if isinstance(report, dict) else None
    if type(returncode) is not int or returncode != 0 or type(exit_code) is not int or exit_code != 0:
        raise ValueError(f"failed execution in mode {mode}")
    if report.get("public_values") != (TAG + bytes([mode]) + digest).hex():
        raise ValueError(f"wrong journal for mode {mode}")
    for key in ("gas", "instructions", "syscalls"):
        if not positive_integer(report.get(key)):
            raise ValueError(f"missing or invalid {key} for mode {mode}")
    cycles = report.get("cycles")
    invocations = report.get("invocations")
    if not isinstance(cycles, dict) or not isinstance(invocations, dict):
        raise ValueError(f"missing tracker maps for mode {mode}")
    if cycles or invocations:
        for phase in PHASES:
            if (
                not positive_integer(cycles.get(phase))
                or type(invocations.get(phase)) is not int
                or invocations[phase] != 1
            ):
                raise ValueError(f"invalid {phase} tracker for mode {mode}")


def validate_cohort(rows, identity, digest):
    modes = [row.get("mode") for row in rows]
    if any(type(mode) is not int for mode in modes) or sorted(modes) != list(MODES):
        raise ValueError("expected exactly one successful run per mode")
    for row in rows:
        validate_run(row, identity, digest)


def compare_increase(value, baseline):
    return (value - baseline) * 100 / baseline if baseline > 0 else None


def summarize_cohort(rows, identity, digest):
    validate_cohort(rows, identity, digest)
    reports = {row["mode"]: row["report"] for row in rows}
    profiling = {bool(report["cycles"]) for report in reports.values()}
    if len(profiling) != 1:
        raise ValueError("inconsistent SDK profiling across modes")
    setup = reports[3]["instructions"]
    instructions = [reports[mode]["instructions"] - setup for mode in MODES[:3]]
    execution, consensus, acceptance = instructions
    execution_gas, consensus_gas, acceptance_gas = (reports[mode]["gas"] for mode in MODES[:3])
    return {
        "sdk_profiling": profiling.pop(),
        "setup_adjusted_instructions": instructions,
        "consensus_minus_execution_gas": consensus_gas - execution_gas,
        "acceptance_minus_consensus_gas": acceptance_gas - consensus_gas,
        "consensus_over_execution_gas_percent": compare_increase(consensus_gas, execution_gas),
        "acceptance_over_consensus_gas_percent": compare_increase(acceptance_gas, consensus_gas),
        "consensus_over_execution_instructions_percent": compare_increase(consensus, execution),
        "acceptance_over_consensus_instructions_percent": compare_increase(acceptance, consensus),
    }


def derive_workspace(workspace):
    production = workspace / "guests/sp1"
    experiment = workspace / "experiments/etna-pos-workload"
    experiment.mkdir(parents=True, exist_ok=True)
    manifest = (production / "Cargo.toml").read_text()
    bins = manifest.index("[[bin]]")
    deps = manifest.index("[dependencies]")
    # Preserve the zkVM-only native Keccak feature and all production patches.
    target = manifest.index("[target.", deps)
    # The diagnostic has its own bins and direct dependencies, with no guest tests.
    deps_end = manifest.index("\n[", deps) + 1
    guest_config = manifest[target:]
    for dep in tomllib.loads(manifest)["replace"].values():
        if "path" in dep:
            path = dep["path"]
            relative = Path(os.path.relpath(production / path, experiment)).as_posix()
            guest_config = guest_config.replace(f'path = "{path}"', f'path = "{relative}"')
    pinned = tomllib.loads((production / "Cargo.lock").read_text())["package"]
    root = tomllib.loads((workspace / "Cargo.toml").read_text())
    # The standalone guest workspace cannot inherit root dependencies.
    etna = root["workspace"]["dependencies"]["etna-core"]
    etna_fields = ", ".join(f"{key} = {json.dumps(value)}" for key, value in etna.items())
    direct = [
        f"etna-core = {{ {etna_fields} }}",
        'raiko2-protocol = { path = "../../crates/protocol" }',
        'raiko2-protocol-etna = { path = "../../crates/protocol-etna" }',
    ]
    for name in ("serde", "serde_json"):
        versions = {pkg["version"] for pkg in pinned if pkg["name"] == name}
        version, = versions
        extra = ', features = ["derive"]' if name == "serde" else ""
        direct.append(f'{name} = {{ version = "={version}"{extra} }}')
    derived = (
        manifest[:bins]
        + '[[bin]]\nname = "sp1-etna-workload"\npath = "guest.rs"\n\n'
        + manifest[deps:deps_end]
        + "\n".join(direct)
        + "\n\n"
        + guest_config
    )
    (experiment / "Cargo.toml").write_text(derived)
    shutil.copyfile(production / "Cargo.lock", experiment / "Cargo.lock")
    for name in ("guest.rs", "modes.rs"):
        guest = experiment / name
        source = Path(__file__).with_name(name)
        if guest.resolve() != source.resolve():
            shutil.copyfile(source, guest)


def check_lock(workspace):
    original = workspace / "guests/sp1/Cargo.lock"
    derived = workspace / "experiments/etna-pos-workload/Cargo.lock"

    def identities(path):
        return {
            (p["name"], p["version"], p.get("source", ""), p.get("checksum", ""))
            for p in tomllib.loads(path.read_text())["package"]
        }

    before, after = identities(original), identities(derived)
    if before != after:
        raise ValueError(f"changed package identities: added {after - before}, removed {before - after}")
    print(f"all {len(before)} locked package identities match")


def sha256_file(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def require_disk_reserve(path):
    if shutil.disk_usage(path).free < DISK_RESERVE_BYTES:
        raise ValueError("benchmark requires the 8 GiB disk reserve")


def stop_runner(process):
    # A runner wrapper can use SIGTERM to stop its own isolated container.
    with suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGTERM)
    try:
        process.wait(timeout=TERMINATION_GRACE_SECONDS)
    except subprocess.TimeoutExpired:
        with suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
        process.wait()


def execute(runner, elf, packet, mode, origin, max_blocks, output, timeout):
    report_path = output / f"mode-{mode}.raw.json"
    with (
        (output / f"mode-{mode}.stdout").open("wb") as stdout,
        (output / f"mode-{mode}.stderr").open("wb") as stderr,
    ):
        process = subprocess.Popen(
            [runner, elf, packet, str(mode), str(origin), str(max_blocks), report_path],
            stdout=stdout,
            stderr=stderr,
            start_new_session=True,
        )
        try:
            returncode = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            stop_runner(process)
            returncode = 124
        except BaseException:
            stop_runner(process)
            raise
    report = None
    if report_path.exists():
        try:
            report = json.loads(report_path.read_text())
        except (ValueError, UnicodeError):
            pass
    return {"mode": mode, "returncode": returncode, "report": report}


def measure(args):
    require_disk_reserve(args.output.parent)
    args.output.mkdir(mode=0o700)
    if not 0 <= args.origin_height < 2**48 or not 0 < args.max_blocks < 2**64:
        raise ValueError("invalid origin height or block budget")
    digest = bytes.fromhex(args.digest.removeprefix("0x"))
    if len(digest) != 32:
        raise ValueError("expected exact 32-byte bare landing digest")
    with args.packet.open("rb") as raw_packet:
        packet_bytes = raw_packet.read(MAX_PACKET_BYTES + 1)
    if len(packet_bytes) > MAX_PACKET_BYTES:
        raise ValueError("input exceeds Etna packet cap")
    packet = args.output / "packet.bin"
    packet.write_bytes(packet_bytes)
    elf = args.output / "program.elf"
    elf_bytes = args.elf.read_bytes()
    elf.write_bytes(elf_bytes)
    identity = {
        "packet_sha256": hashlib.sha256(packet_bytes).hexdigest(),
        "elf_sha256": hashlib.sha256(elf_bytes).hexdigest(),
        "setup_sha256": hashlib.sha256(struct.pack("<QQ", args.origin_height, args.max_blocks)).hexdigest(),
    }
    del packet_bytes, elf_bytes

    rows = []
    for mode in MODES:
        require_disk_reserve(args.output)
        row = execute(
            args.runner.resolve(), elf, packet, mode, args.origin_height, args.max_blocks,
            args.output, args.timeout,
        )
        rows.append({**identity, **row})
        (args.output / "runs.json").write_text(json.dumps(rows, indent=2) + "\n")
        validate_run(rows[-1], identity, digest)
    # Recheck the exact files after the run, before publishing a successful cohort.
    if (
        sha256_file(elf) != identity["elf_sha256"]
        or sha256_file(packet) != identity["packet_sha256"]
    ):
        raise ValueError("benchmark ELF or packet changed during execution")
    summary = summarize_cohort(rows, identity, digest)
    (args.output / "cohort.json").write_text(
        json.dumps({
            "sdk": "6.8.1",
            "origin_height": args.origin_height,
            "max_blocks": args.max_blocks,
            "digest": digest.hex(),
            "summary": summary,
            "rows": rows,
        }, indent=2) + "\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for cmd in ("derive-workspace", "check-lock"):
        commands.add_parser(cmd).add_argument("workspace", type=Path)
    run = commands.add_parser("measure")
    for flag in ("runner", "elf", "packet", "output"):
        run.add_argument(f"--{flag}", type=Path, required=True)
    run.add_argument("--origin-height", type=int, required=True)
    run.add_argument("--max-blocks", type=int, required=True)
    run.add_argument("--digest", required=True)
    run.add_argument("--timeout", type=int, required=True)
    args = parser.parse_args()
    try:
        if args.command == "derive-workspace":
            derive_workspace(args.workspace)
        elif args.command == "check-lock":
            check_lock(args.workspace)
        else:
            if args.timeout < 1:
                raise ValueError("VM timeout must be positive")
            measure(args)
    except (OSError, ValueError) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
