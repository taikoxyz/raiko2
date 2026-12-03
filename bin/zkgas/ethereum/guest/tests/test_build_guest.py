"""Test the guest build receipt with simulated Docker and temporary Git checkout."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[2] / "build-guest.sh"
IMAGE_ID = "sha256:" + "1" * 64
GUEST_CRATES = (
    "bin/zkgas/ethereum/core",
    "bin/zkgas/ethereum/guest",
    "crates/guest-common",
    "crates/primitives",
    "crates/primitives-shasta",
    "crates/protocol",
    "crates/protocol-shasta",
    "crates/stateless",
    "guests/sp1",
)
FAKE_DOCKER = r"""
import os
from pathlib import Path
import subprocess
import sys

args = sys.argv[1:]
if args[:2] == ["image", "inspect"]:
    print(os.environ["ORIGINAL_IMAGE_ID"])
    raise SystemExit(0)
assert args[0] == "run"
mounts = dict(
    tuple(value.rsplit(":", 1)[::-1])
    for option, value in zip(args, args[1:])
    if option == "-v"
)
repo = Path(mounts["/work"])
output = Path(mounts["/export"])

# A pull or retag has moved the tag since inspect. Resolve the image requested by run.
original = os.environ["ORIGINAL_IMAGE_ID"]
effective = original if original in args else "sha256:" + "2" * 64
(output / "ethereum-workload-guest").write_bytes(effective.encode())
(output / "toolchain.txt").write_text("fake compiler\n")
(output / "guest-features.txt").write_text(os.environ["GUEST_FEATURES"])
if os.environ.get("CHANGE_SOURCE"):
    (repo / "crates/protocol-shasta/src/lib.rs").write_text("// modified during build\n")
if os.environ.get("CHANGE_HEAD"):
    subprocess.run(["git", "commit", "--allow-empty", "-qm", "move revision"], cwd=repo, check=True)
"""


class GuestBuildReceiptTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        root = Path(fixture.name)
        self.repo = root / "workspace"
        self.repo.mkdir()
        self.output = root / "export"
        mock_bin = root / "mock-bin"
        mock_bin.mkdir()

        script = self.repo / "bin/zkgas/ethereum/build-guest.sh"
        script.parent.mkdir(parents=True)
        shutil.copyfile(SCRIPT, script)
        self.script = script
        for path in (
            "Cargo.toml",
            "Cargo.lock",
            "bin/zkgas/ethereum/Cargo.toml",
            "bin/zkgas/ethereum/Cargo.lock",
            "bin/zkgas/ethereum/host/Cargo.toml",
            "config/chain_spec_list_default.json",
        ):
            file = self.repo / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text("fixture\n")
        for path in GUEST_CRATES:
            source = self.repo / path / "src/lib.rs"
            source.parent.mkdir(parents=True)
            source.write_text(f"// {path}\n")

        docker = mock_bin / "docker"
        docker.write_text(f"#!{sys.executable}\n" + FAKE_DOCKER)
        docker.chmod(0o755)
        self.env = dict(
            os.environ,
            PATH=f"{mock_bin}:{os.environ['PATH']}",
            CARGO_TARGET_DIR=str(root / "cache"),
            PYTHON_BIN=sys.executable,
            SP1_TOOLCHAIN_IMAGE="local-build-image:current",
            ORIGINAL_IMAGE_ID=IMAGE_ID,
            GUEST_FEATURES="\n".join(
                f"crate v0.1.0 (/work/{path})" for path in GUEST_CRATES
            ),
        )
        subprocess.run(["git", "init", "-q"], cwd=self.repo, check=True)
        subprocess.run(["git", "add", "."], cwd=self.repo, check=True)
        subprocess.run(
            [
                "git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "fixture",
            ],
            cwd=self.repo,
            check=True,
        )

    def build(self):
        return subprocess.run(
            ["bash", str(self.script), str(self.output)],
            cwd=self.repo,
            env=self.env,
            capture_output=True,
            text=True,
            check=False,
            timeout=10,
        )

    def test_records_the_inspected_image_and_all_local_guest_crates(self):
        result = self.build()
        self.assertEqual(result.returncode, 0, result.stderr)
        record = json.loads((self.output / "build.json").read_text())
        self.assertEqual(record["toolchain_image_id"], IMAGE_ID)
        self.assertEqual(record["elf_sha256"], hashlib.sha256(IMAGE_ID.encode()).hexdigest())
        for path in GUEST_CRATES:
            source = f"{path}/src/lib.rs"
            self.assertEqual(
                record["local_source_sha256"][source],
                hashlib.sha256((self.repo / source).read_bytes()).hexdigest(),
            )

    def test_rejects_a_compiled_dependency_change(self):
        self.env["CHANGE_SOURCE"] = "1"
        result = self.build()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("crates/protocol-shasta/src/lib.rs", result.stderr)
        self.assertFalse((self.output / "build.json").exists())

    def test_rejects_a_revision_change_with_identical_sources(self):
        self.env.update(
            CHANGE_HEAD="1",
            GIT_AUTHOR_NAME="Test",
            GIT_AUTHOR_EMAIL="test@example.invalid",
            GIT_COMMITTER_NAME="Test",
            GIT_COMMITTER_EMAIL="test@example.invalid",
        )
        result = self.build()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("source revision changed", result.stderr)
        self.assertFalse((self.output / "build.json").exists())

    def test_rejects_an_unrecorded_local_dependency(self):
        self.env["GUEST_FEATURES"] += "\nextra v0.1.0 (/work/crates/new-dependency)\n"
        result = self.build()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("crates/new-dependency", result.stderr)
        self.assertFalse((self.output / "build.json").exists())


if __name__ == "__main__":
    unittest.main()
