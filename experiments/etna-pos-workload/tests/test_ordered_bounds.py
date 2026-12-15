import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from ordered_bounds import MAX_JSON_ENTRIES, hydrations, levels, peaks, writer_nodes


class OrderedBoundsTests(unittest.TestCase):
    def test_minimum_occupancy(self):
        for before, n in enumerate([1, 11, 71, 431, 2591, 15551, 93311, 559871]):
            self.assertEqual(levels(n - 1), before)
            self.assertEqual(levels(n), before + 1)

    def test_loose_packet_bound(self):
        self.assertEqual(MAX_JSON_ENTRIES, 33_554_431)
        self.assertEqual(levels(MAX_JSON_ENTRIES), 10)

    def test_transaction_scope_and_system_call_scope(self):
        tables = peaks(21000, 1, 0, 0)
        self.assertEqual(tables["transaction access-list addresses"], 8)
        self.assertEqual(tables["transaction transient keys"], 210)
        self.assertEqual(tables["system transient keys"], 300000)
        self.assertEqual(peaks(45000000, 1, 0, 0)["transaction transient keys"], 167772)

    def test_refunds_and_all_system_calls_survive_in_block_cache(self):
        tables = peaks(45000000, 1, 0, 0)
        self.assertEqual(tables["block persistent slots"], 29605 + 14285 + 2 * 7989)
        self.assertEqual(levels(tables["block persistent slots"]), 6)

    def test_only_governance_scales_with_range_length_among_peaks(self):
        one = peaks(45000000, 1, 100000, 1000)
        many = peaks(45000000, 100, 100000, 1000)
        self.assertEqual(one.pop("range anchor contexts or governance"), 2)
        self.assertEqual(many.pop("range anchor contexts or governance"), 101)
        self.assertEqual(one, many)
        self.assertEqual(hydrations(100), 405)

    def test_witness_counts_are_independent_of_gas(self):
        tables = peaks(21000, 1, 17, 4000000)
        self.assertEqual(tables["hydration bytecode"], 4000000)
        self.assertEqual(tables["writer proof, all slots deleted"], 17)
        self.assertEqual(writer_nodes(5000, 3, 1), 1155)
        self.assertEqual(writer_nodes(5000, 3, 0), 195)

    def test_invalid_counts(self):
        for args in [(0, 1, 0, 0), (1, 0, 0, 0), (1, 1, -1, 0), (1, 1, 0, -1)]:
            with self.assertRaises(ValueError):
                peaks(*args)
        with self.assertRaises(ValueError):
            writer_nodes(5000, 1, 2)


if __name__ == "__main__":
    unittest.main()
