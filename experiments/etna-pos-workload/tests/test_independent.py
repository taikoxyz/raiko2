"""Independent diagnostic-report controls; synthetic reports never run a VM."""

import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import struct
import tempfile
import types
import unittest
from unittest import mock


def load_candidate():
    default = Path(__file__).resolve().parents[1] / "bench.py"
    path = Path(os.environ.get("ETNA_WORKLOAD_DRIVER", default))
    spec = importlib.util.spec_from_file_location("independent_workload_driver", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


DRIVER = load_candidate()
TAG = b"ETNA-WORKLOAD-V1"
DIGEST = bytes.fromhex("35" * 32)


def sdk_report(mode):
    return {
        "exit_code": 0,
        "public_values": (TAG + bytes([mode]) + DIGEST).hex(),
        "gas": 101 + mode,
        "instructions": 1001 + mode,
        "syscalls": 11 + mode,
        "cycles": {"etna_setup": 97, "etna_verify": 773 + mode},
        "invocations": {"etna_setup": 1, "etna_verify": 1},
    }


class IndependentReportControls(unittest.TestCase):
    def setUp(self):
        self.identity = {
            "packet_sha256": "11" * 32,
            "elf_sha256": "22" * 32,
            "setup_sha256": "33" * 32,
        }
        self.rows = [
            {**self.identity, "mode": mode, "returncode": 0, "report": sdk_report(mode)}
            for mode in range(4)
        ]

    def check(self, rows):
        return DRIVER.summarize_cohort(rows, self.identity, DIGEST)

    def test_real_unzen_default_report_shape_cannot_be_a_cost_sample(self):
        # Prior compatibility execution with calculate_gas(false) produced these
        # default counters. Supply a synthetic valid diagnostic journal here so
        # this check specifically challenges metrics, not the known Unzen tag.
        rows = copy.deepcopy(self.rows)
        rows[2]["report"].update(
            gas=None, instructions=0, syscalls=0, touched_memory_addresses=0,
            cycles={}, invocations={},
        )
        with self.assertRaises(ValueError):
            self.check(rows)

    def test_all_cost_fields_are_positive_integers_not_boolean_float_or_alias(self):
        for metric in ("gas", "instructions", "syscalls"):
            for invalid in (0, -1, None, False, True, 1.0, "1"):
                with self.subTest(metric=metric, invalid=invalid):
                    rows = copy.deepcopy(self.rows)
                    rows[0]["report"][metric] = invalid
                    with self.assertRaises(ValueError):
                        self.check(rows)
        rows = copy.deepcopy(self.rows)
        rows[0]["report"]["total_instruction_count"] = rows[0]["report"].pop("instructions")
        with self.assertRaises(ValueError):
            self.check(rows)

    def test_success_status_cannot_be_a_boolean_or_float(self):
        for field in ("returncode", "exit_code"):
            for invalid in (False, 0.0):
                with self.subTest(field=field, invalid=invalid):
                    rows = copy.deepcopy(self.rows)
                    target = rows[0] if field == "returncode" else rows[0]["report"]
                    target[field] = invalid
                    with self.assertRaises(ValueError):
                        self.check(rows)

    def test_production_digest_or_swapped_mode_cannot_replace_diagnostic_journal(self):
        for journal in (DIGEST.hex(), (TAG + b"\x02" + DIGEST).hex(),
                        (TAG + b"\x00" + DIGEST[:-1]).hex()):
            with self.subTest(journal=journal):
                rows = copy.deepcopy(self.rows)
                rows[0]["report"]["public_values"] = journal
                with self.assertRaises(ValueError):
                    self.check(rows)

    def test_each_phase_has_one_positive_observation(self):
        for phase in ("etna_setup", "etna_verify"):
            for invalid in (None, 0, -1, True, 1.0):
                rows = copy.deepcopy(self.rows)
                rows[1]["report"]["cycles"][phase] = invalid
                with self.subTest(phase=phase, cycles=invalid), self.assertRaises(ValueError):
                    self.check(rows)
            for invalid in (None, 0, 2, True, 1.0):
                rows = copy.deepcopy(self.rows)
                rows[1]["report"]["invocations"][phase] = invalid
                with self.subTest(phase=phase, invocations=invalid), self.assertRaises(ValueError):
                    self.check(rows)

    def test_cohort_cannot_mix_profile_or_packet_or_elf(self):
        for name in self.identity:
            rows = copy.deepcopy(self.rows)
            rows[1][name] = "ef" * 32
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.check(rows)

    def test_nonmonotonic_metrics_are_allowed_without_assuming_additivity(self):
        rows = copy.deepcopy(self.rows)
        for row, gas, cycles in zip(rows, (103, 99, 101, 80), (800, 795, 797, 77), strict=True):
            row["report"]["gas"] = gas
            row["report"]["cycles"]["etna_verify"] = cycles
        self.check(list(reversed(rows)))


    def test_positive_unprofiled_reports_are_not_zero_default_metadata(self):
        rows = copy.deepcopy(self.rows)
        for row in rows:
            row["report"]["cycles"] = {}
            row["report"]["invocations"] = {}
        summary = self.check(rows)
        self.assertIs(summary["sdk_profiling"], False)
        self.assertTrue(all(row["report"]["cycles"] == {} for row in rows))
        self.assertNotIn("setup_adjusted_gas", summary)

    def test_partial_or_mixed_profiling_cannot_be_a_cohort(self):
        for kind in ("cycles", "invocations"):
            rows = copy.deepcopy(self.rows)
            rows[0]["report"][kind] = {}
            with self.subTest(missing=kind), self.assertRaises(ValueError):
                self.check(rows)
        rows = copy.deepcopy(self.rows)
        rows[0]["report"]["cycles"] = {}
        rows[0]["report"]["invocations"] = {}
        with self.assertRaisesRegex(ValueError, "profiling"):
            self.check(rows)

    def test_setup_control_is_required_and_cannot_impersonate_full_acceptance(self):
        with self.assertRaises(ValueError):
            self.check(self.rows[:3])
        rows = copy.deepcopy(self.rows)
        rows[2]["report"]["public_values"] = (TAG + b"\x03" + DIGEST).hex()
        with self.assertRaisesRegex(ValueError, "journal"):
            self.check(rows)

    def test_gas_ratios_and_adjusted_instruction_ratios_use_distinct_units(self):
        rows = copy.deepcopy(self.rows)
        for row, gas, instructions in zip(rows, (500, 600, 540, 100),
                                           (1100, 1300, 1450, 1000), strict=True):
            row["report"].update(gas=gas, instructions=instructions, cycles={}, invocations={})
        summary = self.check(rows)
        self.assertEqual(summary["setup_adjusted_instructions"], [100, 300, 450])
        self.assertEqual(summary["consensus_minus_execution_gas"], 100)
        self.assertEqual(summary["acceptance_minus_consensus_gas"], -60)
        self.assertEqual(summary["consensus_over_execution_gas_percent"], 20)
        self.assertEqual(summary["acceptance_over_consensus_gas_percent"], -10)
        self.assertEqual(summary["consensus_over_execution_instructions_percent"], 200)
        self.assertEqual(summary["acceptance_over_consensus_instructions_percent"], 50)

    def test_nonpositive_adjusted_denominators_are_undefined_not_clamped(self):
        rows = copy.deepcopy(self.rows)
        for row, instructions in zip(rows, (1000, 999, 900, 1000), strict=True):
            row["report"]["instructions"] = instructions
        summary = self.check(rows)
        self.assertEqual(summary["setup_adjusted_instructions"], [0, -1, -100])
        self.assertIsNone(summary["consensus_over_execution_instructions_percent"])
        self.assertIsNone(summary["acceptance_over_consensus_instructions_percent"])


class IndependentPublicationControls(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.packet = self.root / "source.json"
        self.elf = self.root / "source.elf"
        self.packet.write_bytes(b'{"frozen_input":"report-gate-only"}')
        self.elf.write_bytes(b"synthetic-elf-not-executed")
        self.args = types.SimpleNamespace(
            packet=self.packet, elf=self.elf, output=self.root / "output",
            runner=self.root / "runner-not-executed", origin_height=0,
            max_blocks=100, timeout=1, digest=DIGEST.hex(),
        )

    def measure(self, executor):
        with mock.patch.object(DRIVER, "require_disk_reserve"), \
             mock.patch.object(DRIVER, "execute", side_effect=executor):
            DRIVER.measure(self.args)

    def test_failed_full_run_keeps_evidence_but_never_publishes_a_cohort(self):
        def execute(_runner, _elf, _packet, mode, *_):
            return {"mode": mode, "returncode": 124 if mode == 2 else 0,
                    "report": sdk_report(mode)}
        with self.assertRaises(ValueError):
            self.measure(execute)
        evidence = json.loads((self.args.output / "runs.json").read_text())
        self.assertEqual([row["mode"] for row in evidence], [0, 1, 2])
        self.assertEqual(evidence[-1]["returncode"], 124)
        self.assertFalse((self.args.output / "cohort.json").exists())

    def test_truncated_report_is_not_replaced_by_an_earlier_success(self):
        calls = []
        def execute(_runner, _elf, _packet, mode, *_):
            calls.append(mode)
            return {"mode": mode, "returncode": 0,
                    "report": None if mode == 1 else sdk_report(mode)}
        with self.assertRaises(ValueError):
            self.measure(execute)
        self.assertEqual(calls, [0, 1])
        self.assertFalse((self.args.output / "cohort.json").exists())

    def test_modes_receive_frozen_bytes_and_one_origin_budget(self):
        expected_packet = self.packet.read_bytes()
        expected_elf = self.elf.read_bytes()
        observed = []
        def execute(_runner, elf, packet, mode, origin, budget, *_):
            self.assertEqual(packet.read_bytes(), expected_packet)
            self.assertEqual(elf.read_bytes(), expected_elf)
            observed.append((mode, origin, budget))
            self.packet.write_bytes(b"external packet replacement")
            self.elf.write_bytes(b"external ELF replacement")
            return {"mode": mode, "returncode": 0, "report": sdk_report(mode)}
        self.measure(execute)
        self.assertEqual(observed, [(0, 0, 100), (1, 0, 100), (2, 0, 100), (3, 0, 100)])
        cohort = json.loads((self.args.output / "cohort.json").read_text())
        expected = {
            "packet_sha256": hashlib.sha256(expected_packet).hexdigest(),
            "elf_sha256": hashlib.sha256(expected_elf).hexdigest(),
            "setup_sha256": hashlib.sha256(struct.pack("<QQ", 0, 100)).hexdigest(),
        }
        for row in cohort["rows"]:
            for name, value in expected.items():
                self.assertEqual(row[name], value)

    def test_frozen_file_tampering_is_detected_before_cohort_publication(self):
        for name in ("packet", "elf"):
            with self.subTest(name=name):
                self.args.output = self.root / name
                def execute(_runner, elf, packet, mode, *_):
                    if mode == 2:
                        (packet if name == "packet" else elf).write_bytes(b"tampered frozen file")
                    return {"mode": mode, "returncode": 0, "report": sdk_report(mode)}
                with self.assertRaisesRegex(ValueError, "changed"):
                    self.measure(execute)
                self.assertFalse((self.args.output / "cohort.json").exists())

    def test_disk_reserve_failure_is_not_a_successful_sample(self):
        usage = types.SimpleNamespace(free=8 * 1024**3 - 1)
        with mock.patch.object(DRIVER.shutil, "disk_usage", return_value=usage):
            with self.assertRaises(ValueError):
                DRIVER.require_disk_reserve(self.root)


if __name__ == "__main__":
    unittest.main()
