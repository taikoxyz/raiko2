import hashlib
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "shadow"))
import zisk


PI = bytes(range(32))
PUBLIC = PI + bytes(224)
FRAME = (5).to_bytes(8, "little") + b"EP12!" + bytes(3)


class MeasureTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.elf = self.work / "guest"
        self.packet = self.work / "range.zisk"
        self.packet.write_bytes(FRAME)
        self.public = PUBLIC
        self.rows = [
            dict(input="range.zisk", workers=w, steps=42, coordinator_on_worker=True,
                 mem_align_overflow=False, total_s=seconds, tool_ms=10)
            for w, seconds in [(16, 1.5), (1, 3)]
        ]
        self.calls = []

    def run_tool(self, stage, argv):
        self.calls.append(argv[0])
        self.assertEqual(argv[1:5], ["-e", self.elf, "-i", self.packet])
        if argv[0] == "ziskemu":
            self.assertIn("-X", argv)
            self.assertEqual(argv[argv.index("--max-input-mem") + 1], "1073741824")
            Path(argv[argv.index("-o") + 1]).write_bytes(self.public)
        else:
            self.assertIn("--no-asm", argv)
            self.assertIn("--coordinator-on-worker", argv)
            self.assertEqual(argv[argv.index("--proof-type") + 1], "stark")
            self.assertEqual(argv[argv.index("--workers") + 1], "1,16")
            Path(argv[argv.index("--json-out") + 1]).write_text(json.dumps(self.rows))

    def measure(self, run=None):
        return zisk.measure(self.work, self.elf, "0x" + PI.hex(), run or self.run_tool)

    def test_pair_by_worker_count(self):
        for frame, encoding in (
            (FRAME, "EP12"),
            (FRAME.replace(b"EP12", b"EP10"), "EP10"),
            ((8).to_bytes(8, "little") + b"EP12abcd", "EP12"),
        ):
            self.packet.write_bytes(frame)
            self.assertEqual(self.measure(), {
                "zisk_input_sha256": hashlib.sha256(frame).hexdigest(),
                "encoding": encoding,
                "steps": 42,
                "estimated_stark_seconds": {"1": 3, "16": 1.5},
            })
            self.assertEqual(self.calls, ["ziskemu", "zisk-estimate"])
            self.calls.clear()

    def test_keep_exporter_fallback_separate(self):
        self.packet.write_bytes(FRAME.replace(b"EP12", b"ETN9"))
        self.assertEqual(self.measure()["encoding"], "ETN9")

    def test_reject_bad_frame_before_emulation(self):
        for frame in (b"", FRAME[:-1], FRAME + bytes(8), FRAME[:-1] + b"!",
                      FRAME.replace(b"EP12", b"ETP9"), bytes(8) + FRAME[8:]):
            self.packet.write_bytes(frame)
            with self.assertRaises(ValueError):
                self.measure()
        self.assertEqual(self.calls, [])

    def test_check_all_public_words_before_estimation(self):
        for self.public in (PI, PUBLIC[:-1], PUBLIC + b"\0", PUBLIC[:-1] + b"!", bytes(256)):
            with self.assertRaises(ValueError):
                self.measure()
            self.assertEqual(self.calls, ["ziskemu"])
            self.calls.clear()

    def test_detect_changed_input_after_either_tool(self):
        def mutate(stage, argv):
            self.run_tool(stage, argv)
            if argv[0] == tool:
                self.packet.write_bytes(FRAME.replace(b"!", b"?"))

        for tool in ("ziskemu", "zisk-estimate"):
            self.packet.write_bytes(FRAME)
            with self.assertRaises(ValueError):
                self.measure(mutate)
            self.assertEqual(self.calls[-1], tool)

    def test_reject_unpaired_or_invalid_estimates(self):
        left, right = self.rows
        for self.rows in (None, [left], [left, right, left], [left, right, None],
                          [left, left], [left, {}], [left, None]):
            with self.assertRaises(ValueError):
                self.measure()

        for field, values in {
            "input": ["private-name", None],
            "workers": [True, 1.0, 2, "1"],
            "steps": [0, 41, 42.0, True, 2**64],
            "coordinator_on_worker": [False, 1],
            "mem_align_overflow": [True, 0, None],
            "total_s": [0, -1, True, "1", None, float("inf"), float("nan"), 10**400],
        }.items():
            for value in values:
                with self.subTest(field=field, value=value), self.assertRaises(ValueError) as err:
                    self.rows = [left, {**right, field: value}]
                    self.measure()
                self.assertNotIn("private-name", str(err.exception))

    def test_memory_fallback_is_explicit(self):
        self.rows[0]["mem_align_overflow"] = True
        with self.assertRaisesRegex(ValueError, "mem_align_overflow"):
            self.measure()

    def test_reject_ambiguous_or_missing_reports(self):
        report = self.work / "report.json"
        with self.assertRaisesRegex(ValueError, "^invalid JSON report$"):
            zisk.load_json(report)
        for data in (b'{"steps":1,"steps":42}', b'NaN', b'Infinity', b'1e999', b'\xff', b'{'):
            report.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "^invalid JSON report$"):
                zisk.load_json(report)

    def test_missing_tool_outputs_fail_without_paths(self):
        def no_output(stage, argv):
            self.calls.append(argv[0])

        with self.assertRaises(ValueError) as err:
            self.measure(no_output)
        self.assertNotIn(str(self.work), str(err.exception))
        self.assertEqual(self.calls, ["ziskemu"])

        self.packet.unlink()
        with self.assertRaises(ValueError) as err:
            self.measure(no_output)
        self.assertNotIn(str(self.work), str(err.exception))
        self.assertEqual(self.calls, ["ziskemu"])
