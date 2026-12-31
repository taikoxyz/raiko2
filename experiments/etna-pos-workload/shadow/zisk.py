"""ZisK 1.5.0-alpha execution and STARK estimates for the SP1 host's framed input."""

import hashlib
import json
import math
import re
import sys
from pathlib import Path


def sha256(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def load_json(path: Path):
    def unique_fields(pairs):
        fields = dict(pairs)
        if len(fields) != len(pairs):
            raise ValueError
        return fields

    def finite_number(token):
        number = float(token)
        if not math.isfinite(number):
            raise ValueError
        return number

    try:
        return json.loads(
            path.read_text(encoding="utf-8"), object_pairs_hook=unique_fields,
            parse_float=finite_number, parse_constant=finite_number,
        )
    except (OSError, ValueError, RecursionError):
        raise ValueError("invalid JSON report") from None


def _encoding(packet: Path) -> str:
    if not packet.is_file():
        raise ValueError("missing ZisK input")
    # Read only the framing here. The payload can be up to 512 MiB.
    with packet.open("rb") as source:
        length = int.from_bytes(source.read(8), "little")
        padding = -length % 8
        # The magic of the private SP1 packet depends on the exporter's revision. Every exporter
        # falls back to ETN9 if the aligned packet exceeds the budget.
        magic = source.read(4)
        if not 4 <= length <= 512 * 1024**2 or magic not in (b"EP10", b"EP12", b"ETN9"):
            raise ValueError("invalid ZisK input")
        source.seek(8 + length)
        if packet.stat().st_size != 8 + length + padding or source.read(8) != bytes(padding):
            raise ValueError("invalid ZisK frame length or padding")
    return magic.decode("ascii")


def _estimates(rows, input_name):
    if not isinstance(rows, list) or len(rows) != 2:
        raise ValueError("expected two ZisK estimates")
    seconds = {}
    steps = None
    for row in rows:
        if not isinstance(row, dict) or row.get("input") != input_name:
            raise ValueError("unexpected ZisK estimate input")
        workers = row.get("workers")
        if type(workers) is not int or workers not in (1, 16) or str(workers) in seconds:
            raise ValueError("unexpected ZisK worker count")
        if row.get("coordinator_on_worker") is not True:
            raise ValueError("unexpected ZisK coordinator placement")
        if row.get("mem_align_overflow") is not False:
            raise ValueError("ZisK mem_align_overflow must be false")
        count = row.get("steps")
        if type(count) is not int or not 0 < count < 2**64 or steps not in (None, count):
            raise ValueError("invalid or inconsistent ZisK steps")
        steps = count
        total = row.get("total_s")
        if type(total) not in (int, float) or not 0 < total <= sys.float_info.max:
            raise ValueError("invalid ZisK total_s")
        seconds[str(workers)] = total
    return steps, seconds


def measure(work: Path, elf: Path, range_pi: str, run) -> dict:
    if not isinstance(range_pi, str) or not re.fullmatch(r"0x[0-9a-fA-F]{64}", range_pi):
        raise ValueError("invalid SP1 range_pi")
    packet = work / "range.zisk"
    public = work / "public.bin"
    estimates = work / "estimates.json"
    common = ["-e", elf, "-i", packet]
    encoding = _encoding(packet)
    digest = sha256(packet)
    run("ziskemu", ["ziskemu", *common, "--max-input-mem", "1073741824", "-X", "-o", public])
    # get_output_8 writes all 64 u32 public words, including unused words.
    expected = bytes.fromhex(range_pi[2:]).ljust(64 * 4, b"\0")
    if not public.is_file() or public.stat().st_size != len(expected):
        raise ValueError("missing or malformed ZisK public output")
    if public.read_bytes() != expected:
        raise ValueError("ZisK public output does not match SP1 range_pi")
    if sha256(packet) != digest:
        raise ValueError("ZisK input changed during emulation")
    run("zisk-estimate", [
        "zisk-estimate", *common, "--no-asm", "--proof-type", "stark",
        "--workers", "1,16", "--coordinator-on-worker", "--json-out", estimates,
    ])
    if sha256(packet) != digest:
        raise ValueError("ZisK input changed during estimation")
    steps, seconds = _estimates(load_json(estimates), packet.name)
    return {
        "encoding": encoding, "zisk_input_sha256": digest,
        "steps": steps, "estimated_stark_seconds": seconds,
    }
