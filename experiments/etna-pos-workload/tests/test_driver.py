import copy
import shutil
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from bench import derive_workspace, execute, summarize_cohort, validate_cohort


class WorkspaceTests(unittest.TestCase):
    def test_derived_guest_preserves_production_patch_and_direct_dependencies(self):
        repo = Path(__file__).resolve().parents[3]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            (root / "guests/sp1").mkdir(parents=True)
            for path in ("Cargo.toml", "guests/sp1/Cargo.toml", "guests/sp1/Cargo.lock"):
                shutil.copyfile(repo / path, root / path)
            derive_workspace(root)
            experiment = root / "experiments/etna-pos-workload"
            manifest = tomllib.loads((experiment / "Cargo.toml").read_text())
            self.assertIn("serde_json", manifest["dependencies"])
            self.assertIn("etna-core", manifest["dependencies"])
            self.assertNotIn("dev-dependencies", manifest)
            production = tomllib.loads((root / "guests/sp1/Cargo.toml").read_text())
            self.assertEqual(manifest["target"], production["target"])
            self.assertEqual(manifest["replace"].keys(), production["replace"].keys())
            for name, dependency in production["replace"].items():
                if "path" not in dependency:
                    self.assertEqual(manifest["replace"][name], dependency)
                    continue
                patch = manifest["replace"][name]["path"]
                source = production["replace"][name]["path"]
                self.assertEqual(
                    (experiment / patch).resolve(), (root / "guests/sp1" / source).resolve()
                )


class ReportGateTests(unittest.TestCase):
    def setUp(self):
        self.identity = {
            "packet_sha256": "aa" * 32,
            "elf_sha256": "bb" * 32,
            "setup_sha256": "cc" * 32,
        }
        self.digest = bytes.fromhex("dd" * 32)
        self.rows = [
            {
                **self.identity,
                "mode": mode,
                "returncode": 0,
                "report": {
                    "exit_code": 0,
                    "public_values": (b"ETNA-WORKLOAD-V1" + bytes([mode]) + self.digest).hex(),
                    "gas": 100,
                    "instructions": 200,
                    "syscalls": 20,
                    "cycles": {"etna_setup": 80, "etna_verify": 110},
                    "invocations": {"etna_setup": 1, "etna_verify": 1},
                },
            }
            for mode in range(4)
        ]

    def test_accepts_a_complete_matching_cohort(self):
        validate_cohort(self.rows, self.identity, self.digest)

    def test_rejects_missing_zero_and_noninteger_gas(self):
        for value in (None, 0, True, "100"):
            with self.subTest(value=value):
                rows = copy.deepcopy(self.rows)
                rows[0]["report"]["gas"] = value
                with self.assertRaisesRegex(ValueError, "gas"):
                    validate_cohort(rows, self.identity, self.digest)

    def test_rejects_wrong_tag_mode_digest_or_length(self):
        for index in (0, 16, 17, 48):
            with self.subTest(index=index):
                rows = copy.deepcopy(self.rows)
                journal = bytearray.fromhex(rows[1]["report"]["public_values"])
                journal[index] ^= 1
                rows[1]["report"]["public_values"] = journal.hex()
                with self.assertRaisesRegex(ValueError, "journal"):
                    validate_cohort(rows, self.identity, self.digest)
        rows[1]["report"]["public_values"] += "00"
        with self.assertRaisesRegex(ValueError, "journal"):
            validate_cohort(rows, self.identity, self.digest)

    def test_rejects_inconsistent_identities(self):
        for field in self.identity:
            with self.subTest(field=field):
                rows = copy.deepcopy(self.rows)
                rows[2][field] = "ef" * 32
                with self.assertRaisesRegex(ValueError, field):
                    validate_cohort(rows, self.identity, self.digest)

    def test_rejects_failed_runs_even_with_a_report(self):
        for field in ("returncode", "exit_code"):
            rows = copy.deepcopy(self.rows)
            target = rows[2] if field == "returncode" else rows[2]["report"]
            target[field] = 1
            with self.assertRaisesRegex(ValueError, "failed"):
                validate_cohort(rows, self.identity, self.digest)

    def test_rejects_missing_duplicate_and_unexpected_modes(self):
        for modes in ([0, 1, 2], [0, 1, 2, 2], [0, 1, 3, 3], [0, 1, 2, 4]):
            with self.subTest(modes=modes):
                rows = copy.deepcopy(self.rows[: len(modes)])
                for row, mode in zip(rows, modes, strict=True):
                    row["mode"] = mode
                with self.assertRaisesRegex(ValueError, "mode"):
                    validate_cohort(rows, self.identity, self.digest)

    def test_rejects_missing_or_empty_phase_and_instruction_counters(self):
        for field in ("instructions", "syscalls", "cycles", "invocations"):
            rows = copy.deepcopy(self.rows)
            del rows[0]["report"][field]
            with self.assertRaises(ValueError):
                validate_cohort(rows, self.identity, self.digest)


    def test_setup_journal_cannot_substitute_for_acceptance(self):
        self.rows[2]["report"]["public_values"] = self.rows[3]["report"]["public_values"]
        with self.assertRaisesRegex(ValueError, "journal"):
            validate_cohort(self.rows, self.identity, self.digest)

    def test_empty_profiling_maps_with_positive_metrics_are_valid(self):
        for row in self.rows:
            row["report"]["cycles"] = {}
            row["report"]["invocations"] = {}
        result = summarize_cohort(self.rows, self.identity, self.digest)
        self.assertFalse(result["sdk_profiling"])

    def test_setup_subtraction_keeps_instruction_and_gas_units_distinct(self):
        for row, instructions, gas in zip(
            self.rows, (200, 230, 240, 100), (500, 525, 575, 200), strict=True
        ):
            row["report"]["instructions"] = instructions
            row["report"]["gas"] = gas
        result = summarize_cohort(self.rows, self.identity, self.digest)
        self.assertEqual(result["setup_adjusted_instructions"], [100, 130, 140])
        self.assertEqual(result["consensus_minus_execution_gas"], 25)
        self.assertEqual(result["acceptance_minus_consensus_gas"], 50)
        self.assertEqual(result["consensus_over_execution_instructions_percent"], 30)


class RunnerDeadlineTests(unittest.TestCase):
    def test_timeout_runs_termination_cleanup_and_reaps_descendant(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            runner = output / "runner"
            runner.write_text(
                f"#!{sys.executable}\n"
                "import pathlib, signal, subprocess, sys\n"
                "child = subprocess.Popen([sys.executable, '-c', 'import signal; signal.pause()'])\n"
                "def stop(*_):\n"
                "    child.wait(timeout=3)\n"
                "    pathlib.Path(sys.argv[-1]).with_suffix('.cleanup').write_text('reaped')\n"
                "    raise SystemExit(0)\n"
                "signal.signal(signal.SIGTERM, stop)\n"
                "signal.pause()\n"
            )
            runner.chmod(0o755)
            row = execute(runner, output / "elf", output / "packet", 0, 0, 100, output, 1)
            self.assertEqual(row, {"mode": 0, "returncode": 124, "report": None})
            self.assertEqual((output / "mode-0.raw.cleanup").read_text(), "reaped")


class IsolatedRunnerTests(unittest.TestCase):
    def run_wrapper(self, *, running=False, stop_failure=False, image=None, timeout="180"):
        import json
        import os
        import subprocess

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            docker = root / "docker"
            docker.write_text(
                f"#!{sys.executable}\n"
                "import json, os, pathlib, sys\n"
                "root = pathlib.Path(os.environ['MOCK_DOCKER_ROOT'])\n"
                "argv = sys.argv[1:]\n"
                "with (root / 'docker.log').open('a') as log: print(json.dumps(argv), file=log)\n"
                "if argv[0] == 'run':\n"
                "    pathlib.Path(argv[argv.index('--cidfile') + 1]).write_text('a' * 64)\n"
                "    if os.environ['MOCK_DOCKER_RUNNING'] == 'True': (root / 'active').touch()\n"
                "    sys.exit(124)\n"
                "if argv[:2] == ['container', 'ls']:\n"
                "    if (root / 'active').exists(): print('a' * 64)\n"
                "    sys.exit(0)\n"
                "if argv[0] == 'stop' and os.environ['MOCK_DOCKER_STOP_FAILURE'] == 'False':\n"
                "    (root / 'active').unlink()\n"
                "    sys.exit(0)\n"
                "sys.exit(1)\n"
            )
            docker.chmod(0o755)
            elf = root / "program.elf"
            packet = root / "packet.bin"
            elf.touch()
            packet.touch()
            env = {
                "PATH": str(root) + os.pathsep + os.environ["PATH"],
                "MOCK_DOCKER_ROOT": str(root),
                "MOCK_DOCKER_RUNNING": str(running),
                "MOCK_DOCKER_STOP_FAILURE": str(stop_failure),
                "ETNA_VM_RUNNER": str(docker),
                "ETNA_VM_IMAGE": image if image is not None else "sha256:" + "b" * 64,
                "ETNA_VM_TIMEOUT_SECONDS": timeout,
            }
            script = Path(__file__).resolve().parents[1] / "run-isolated.sh"
            result = subprocess.run(
                [script, elf, packet, "0", "0", "100", root / "report.json"],
                capture_output=True,
                text=True,
                env=env,
                timeout=20,
                check=False,
            )
            log = root / "docker.log"
            calls = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
            return result, calls

    def test_deadline_retains_bounds_and_stops_only_its_owned_vm(self):
        result, calls = self.run_wrapper(running=True)
        self.assertEqual(result.returncode, 124, result.stderr)
        argv = calls[0]
        for option, value in (
            ("--network", "none"), ("--pull", "never"), ("--cpus", "2"),
            ("--shm-size", "5g"), ("--memory", "8g"), ("--memory-swap", "8g"),
        ):
            self.assertEqual(argv[argv.index(option) + 1], value)
        self.assertIn("--read-only", argv)
        self.assertIn("180s", argv)
        self.assertEqual([call[0] for call in calls], ["run", "container", "stop", "container"])
        self.assertEqual(calls[2][-1], "a" * 64)

    def test_stop_failure_is_reported_instead_of_returning_censored_sample(self):
        result, calls = self.run_wrapper(running=True, stop_failure=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("unable to verify shutdown", result.stderr)
        self.assertEqual(calls[-1][:2], ["container", "ls"])

    def test_unpinned_image_and_excessive_timeout_fail_before_docker(self):
        for options in ({"image": "cpu:latest"}, {"timeout": "601"}):
            with self.subTest(**options):
                result, calls = self.run_wrapper(**options)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(calls, [])


if __name__ == "__main__":
    unittest.main()
