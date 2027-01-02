import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "shadow"))
import replay


CHILD = "0x" + "ab" * 20
DIGEST = "0x" + "12" * 32
REPORT = dict(mode="execute", exit_code=0, verifier=CHILD, gas=345, instructions=111,
              statement_hash=DIGEST, range_pi="0x" + "56" * 32, circuit_version="v6.1.0",
              block_program_id="0x" + "34" * 32)


class ReplayTests(unittest.TestCase):
    def test_strict_execution_report(self):
        for key, value in [
            ("mode", "compressed"), ("exit_code", False), ("exit_code", 1),
            ("gas", None), ("gas", True), ("gas", 0), ("instructions", 1.5),
            ("verifier", "0x" + "cd" * 20), ("range_pi", DIGEST[:-1]),
            ("statement_hash", 1), ("block_program_id", "0x01"), ("circuit_version", ""),
        ]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                replay.check_report({**REPORT, key: value}, CHILD, None)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.packet = self.root / "packet.bin"
        self.packet.write_bytes(b"ETN9" + (2).to_bytes(4, "little") + b"{}")
        self.guest = self.root / "sp1_etna_range.elf"
        self.guest.write_bytes(b"guest")
        self.tool("sp1", """
assert arg('--mode') == 'execute'
assert Path(arg('--request')).read_bytes().startswith(b'ETN9')
out = Path(arg('--output'))
assert not out.exists()
assert not (out.parent.stat().st_mode & 0o077)
if '--zisk-input' in sys.argv:
    Path(arg('--zisk-input')).write_bytes((4).to_bytes(8, 'little') + b'EP12' + bytes(4))
out.write_text(os.environ['REPORT'])
""")
        self.tool("ziskemu", """
assert Path(arg('-i')).read_bytes()[8:12] == b'EP12'
Path(arg('-o')).write_bytes(b'\x56' * 32 + bytes(224))
""")
        self.tool("zisk-estimate", """
rows = [dict(input=Path(arg('-i')).name, workers=w, coordinator_on_worker=True,
             total_s=2.5, steps=43, mem_align_overflow=False) for w in (1,16)]
Path(arg('--json-out')).write_text(json.dumps(rows))
""")

    def tool(self, name, body):
        path = self.root / name
        path.write_text(f"#!{sys.executable}\nimport sys, os, json, time\nfrom pathlib import Path\n"
                        "def arg(flag): return sys.argv[sys.argv.index(flag) + 1]\n"
                        "print('private diagnostic', file=sys.stderr)\n" + body)
        path.chmod(0o700)

    def invoke(self, *extra, success=True, guest_dir=None):
        result = subprocess.run(
            [sys.executable, replay.__file__, "--sp1", self.root / "sp1", "--request", self.packet,
             "--inbox", "0x" + "11" * 20, "--verifier", CHILD, "--max-blocks", "1",
             "--l1-chain-id", "1", *extra], cwd=self.root, text=True, capture_output=True, timeout=10,
            env=dict(os.environ, PATH=str(self.root), TMPDIR=str(self.root),
                     RAIKO2_GUEST_ELF_DIR=str(self.root) if guest_dir is None else guest_dir,
                     REPORT=json.dumps(REPORT)),
        )
        self.assertNotIn("private diagnostic", result.stdout + result.stderr)
        self.assertFalse(any(p.is_dir() for p in self.root.iterdir()))
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertNotIn("Traceback", result.stderr)

    def test_execute_without_exporter(self):
        row = self.invoke("--expected-statement", DIGEST)
        self.assertEqual(row["packet_sha256"], hashlib.sha256(self.packet.read_bytes()).hexdigest())
        self.assertEqual(row["sp1"]["pgu"], 345)
        self.assertEqual(row["sp1"]["instructions"], 111)
        self.assertEqual(row["range_pi"], REPORT["range_pi"])
        self.assertIsNone(row["zisk"])

    def test_explicit_empty_guest_dir_is_invalid_even_with_elf_in_cwd(self):
        self.invoke(guest_dir="", success=False)

    def test_pair_and_fail_closed(self):
        args = ("--zisk-elf", self.guest)
        row = self.invoke(*args)
        self.assertEqual(row["zisk"]["estimated_stark_seconds"], {"1": 2.5, "16": 2.5})
        self.tool("ziskemu", "Path(arg('-o')).write_bytes(bytes(256))")
        self.invoke(*args, success=False)

    def test_skip_estimates_with_missing_prices(self):
        with (self.root / "zisk-estimate").open("a") as tool:
            tool.write("print('1 calls of op, which has no price in the coefficient file')\n")
        self.invoke("--zisk-elf", self.guest, success=False)

    def test_changed_input_cannot_produce_a_measurement(self):
        with (self.root / "sp1").open("a") as tool:
            tool.write("Path(arg('--request')).write_bytes(b'changed')\n")
        self.invoke(success=False)

    def test_never_emit_partial_results(self):
        self.invoke("--expected-statement", "0x" + "ab" * 32, success=False)
        self.invoke("--expected-statement", "", success=False)
        for body in ["pass", "sys.exit(1)", "time.sleep(5)", "Path(arg('--output')).write_text('{')"]:
            with self.subTest(body=body):
                self.tool("sp1", body)
                self.invoke("--timeout", "1", success=False)


if __name__ == "__main__":
    unittest.main()
