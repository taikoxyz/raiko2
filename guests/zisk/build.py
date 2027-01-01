"""Build both ZisK guests against the same locked engine patches as SP1."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

GUEST = Path(__file__).resolve().parent
ROOT = GUEST.parents[1]
STATE_PATCH = GUEST.parent / "patches" / "evm2-state.patch"
PATCHES = GUEST.parent / "sp1" / "patches"
LINKER = GUEST / "target" / "zisk_linker_script.ld"
LINKER_SHA256 = "6188b208e460f50443b1419bc9233e532d950d26bb2455feaebf8aa65cb05617"


def build(stage):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "+zisk", "metadata", "--locked", "--format-version", "1"], cwd=GUEST
    ))
    engines = {"evm2": stage / "evm2", "alethia-reth-evm": stage / "ale-evm"}
    for name, dest in engines.items():
        source, = (Path(p["manifest_path"]).parent for p in metadata["packages"] if p["name"] == name)
        shutil.copytree(source, dest)
    subprocess.run([
        "git", "apply", f"--directory={stage.relative_to(ROOT)}",
        STATE_PATCH, PATCHES / "evm2.patch", PATCHES / "alethia-reth-evm.patch",
    ], cwd=ROOT, check=True)
    shutil.copyfile(GUEST / "patches/deferred.rs", engines["evm2"] / "src/bytecode/deferred.rs")

    # cargo-zisk 1.5.0-alpha uses Rust 1.99 and cannot forward --ignore-rust-version.
    # Keep its target flags and enable DropGuard for evm2, as the SP1 build does.
    flags = [
        "-C", "target-feature=+unaligned-scalar-mem,+zba", "--cfg", "zisk_guest",
        "-C", f"link-arg=-T{LINKER}", "-Zcrate-attr=feature(drop_guard)",
        f"--remap-path-prefix={stage}=engine",
    ]
    paths = json.dumps([str(path) for path in engines.values()])
    subprocess.run([
        "cargo", "+zisk", "build", "--release", "--locked", "--ignore-rust-version",
        "--target", "riscv64ima-zisk-zkvm-elf", "--target-dir", "target/elf",
        "--config", f"paths={paths}",
    ], cwd=GUEST, check=True, env={**os.environ, "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)})


if __name__ == "__main__":
    if not LINKER.exists() or hashlib.sha256(LINKER.read_bytes()).hexdigest() != LINKER_SHA256:
        raise SystemExit("Fetch the ZisK 1.5.0-alpha linker script as described in guests/zisk/README.md")
    with tempfile.TemporaryDirectory(dir=GUEST / "target") as directory:
        build(Path(directory))
