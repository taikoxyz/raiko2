import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import state_growth as growth


class GrowthTests(unittest.TestCase):
    def setUp(self):
        self.reference = growth.load(growth.BASELINE)
        self.rows = {n: dict(row) for n, row in self.reference.items()}

    def test_packet_separates_json_from_arbitrary_raw_frames(self):
        metadata = b'{"payload":{"executions":[]}}'
        frames = b"\x02\x00\x00\x00\xff\x00"
        header = b"ETN9" + len(metadata).to_bytes(4, "little")
        with tempfile.TemporaryDirectory() as root:
            packet = Path(root) / "packet.bin"
            packet.write_bytes(header + metadata + frames)
            self.assertEqual(growth.read_payload(packet), ({"executions": []}, frames))
            for invalid in (metadata, header + metadata[:-1], b"ETN8" + header[4:] + metadata):
                packet.write_bytes(invalid)
                with self.assertRaises(ValueError):
                    growth.read_payload(packet)

    def test_compact_storage_fixture_checks_gas_and_call_count(self):
        import json

        block = {"execution_header": {"gasLimit": hex(45_000_000), "gasUsed": hex(2 * 15_064),
                                      "parentHash": "0x00"}}
        payload = {"input": {"range": {"blocks": [block]}}, "executions": [{}],
                   "expected_statement_hash": "01" * 32}
        metadata = json.dumps({"payload": payload}).encode()
        with tempfile.TemporaryDirectory() as root:
            packet = Path(root) / "packet.bin"
            packet.write_bytes(b"ETN9" + len(metadata).to_bytes(4, "little") + metadata)
            self.assertEqual(growth.inspect_packet(packet, 2, "control")["gas"], 2 * 15_064)
            for n, action in [(1, "control"), (2, "read")]:
                with self.assertRaisesRegex(ValueError, "unexpected fixture"):
                    growth.inspect_packet(packet, n, action)

    def test_reference_and_fixed_cost_reduction_are_accepted(self):
        growth.check(self.rows, self.reference)
        for row in self.rows.values():
            for column in growth.COLUMNS:
                row[column] -= 1
        growth.check(self.rows, self.reference)

    def test_reject_changed_input_or_missing_boundary(self):
        self.rows[12]["inputs"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "input"):
            growth.check(self.rows, self.reference)
        del self.rows[12]
        with self.assertRaisesRegex(ValueError, "sizes"):
            growth.check(self.rows, self.reference)

    def test_whole_block_regression_on_both_sides_of_pair(self):
        self.rows[11]["distinct_control"] += 1
        self.rows[11]["distinct_read"] += 1
        with self.assertRaisesRegex(ValueError, "block"):
            growth.check(self.rows, self.reference)

    def test_control_only_improvement_can_mask_steeper_growth(self):
        self.rows[300]["shared_control"] -= 100
        with self.assertRaisesRegex(ValueError, "slope"):
            growth.check(self.rows, self.reference)

    def test_local_step_between_segment_endpoints(self):
        self.rows[99]["distinct_control"] -= 1_000_000
        with self.assertRaisesRegex(ValueError, "slope"):
            growth.check(self.rows, self.reference)

    def test_verify_pair_before_subtraction(self):
        pair = dict(parent="a", witness={"state": [1]}, gas=15_064)
        growth.check_pair(1, pair, {**pair, "gas": 17_150})
        with self.assertRaises(ValueError):
            growth.check_pair(1, {**pair, "gas": 15_046}, {**pair, "gas": 17_150})
        for key, value in (("parent", "b"), ("witness", {}), ("gas", 17_151)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                growth.check_pair(1, pair, {**pair, "gas": 17_150, key: value})

    def test_loaded_batch_needs_both_exact_input_and_bounded_pgu(self):
        digest, limit = growth.LOADED_BATCHES[1100, 8]
        growth.check_batch(digest, limit, (digest, limit))
        with self.assertRaisesRegex(ValueError, "input"):
            growth.check_batch("0" * 64, limit, (digest, limit))
        with self.assertRaisesRegex(ValueError, "PGU"):
            growth.check_batch(digest, limit + 1, (digest, limit))
