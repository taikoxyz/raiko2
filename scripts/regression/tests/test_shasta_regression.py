import contextlib
import json
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

import requests

REGRESSION_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REGRESSION_DIR))

from shasta_regression import load_config, output_paths


class TestConfigAndPaths(unittest.TestCase):
    def test_load_config_and_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            cfg_path = Path(tmp) / "config.json"
            cfg_path.write_text(
                json.dumps(
                    {
                        "l1_rpc": "http://l1",
                        "l2_rpc": "http://l2",
                    }
                )
            )

            cfg = load_config(cfg_path)
            self.assertEqual(cfg["l1_rpc"], "http://l1")

            out_dir = Path(tmp) / "out"
            paths = output_paths(out_dir, proposal_id=42)
            self.assertTrue(paths["input"].name.endswith("proposal_42.json"))
            self.assertTrue(paths["proof"].name.endswith("proposal_42.proof.json"))


class TestBinaries(unittest.TestCase):
    def test_missing_binaries(self):
        from shasta_regression import check_binaries

        missing = check_binaries("/nope/preflight", "/nope/guest-launcher")
        self.assertTrue(missing)


class TestAggregationGrouping(unittest.TestCase):
    def test_grouping(self):
        from shasta_regression import group_for_aggregation

        proofs = ["a", "b", "c", "d", "e"]
        groups = group_for_aggregation(proofs, size=2)
        self.assertEqual(groups, [["a", "b"], ["c", "d"], ["e"]])


class TestAggregationGroupingPaths(unittest.TestCase):
    def test_grouping_paths(self):
        from shasta_regression import group_for_aggregation

        proofs = [Path("/tmp/a"), Path("/tmp/b"), Path("/tmp/c")]
        groups = group_for_aggregation(proofs, size=2)
        self.assertEqual(groups, [[Path("/tmp/a"), Path("/tmp/b")], [Path("/tmp/c")]])


class TestSummary(unittest.TestCase):
    def test_write_summary(self):
        from shasta_regression import write_summary

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "run_summary.json"
            write_summary(path, {"successes": [1], "failures": []})
            data = json.loads(path.read_text())
            self.assertIn("successes", data)


class TestExtradataParsing(unittest.TestCase):
    def test_extract_proposal_id_from_extradata(self):
        from shasta_regression import extract_proposal_id_from_extradata

        # 0x + 1 byte config + 6 bytes proposal id (uint48, big-endian)
        extradata = "0x4b000000000005"
        self.assertEqual(extract_proposal_id_from_extradata(extradata), 5)
        self.assertIsNone(extract_proposal_id_from_extradata("0x"))

    def test_block_without_extradata_is_an_error(self):
        from shasta_regression import proposal_id_for_block

        with (
            mock.patch("shasta_regression.get_l2_block", return_value={"number": "0x1"}),
            self.assertRaises(KeyError),
        ):
            proposal_id_for_block("http://rpc", 1, timeout=1)


class TestProposalSpanDiscovery(unittest.TestCase):
    def test_discover_proposal_spans_from_blocks(self):
        from shasta_regression import discover_proposal_spans_from_blocks

        blocks = [
            {"number": "0x1", "extraData": "0x4b000000000001"},
            {"number": "0x2", "extraData": "0x4b000000000001"},
            {"number": "0x3", "extraData": "0x4b000000000002"},
            {"number": "0x4", "extraData": "0x4b000000000002"},
            {"number": "0x5", "extraData": "0x4b000000000003"},
        ]
        spans = discover_proposal_spans_from_blocks(blocks)
        self.assertEqual(
            spans,
            [
                {"proposal_id": 1, "l2_start": 1, "l2_end": 2, "block_count": 2},
                {"proposal_id": 2, "l2_start": 3, "l2_end": 4, "block_count": 2},
                {"proposal_id": 3, "l2_start": 5, "l2_end": 5, "block_count": 1},
            ],
        )


class TestProposalMetadata(unittest.TestCase):
    def test_load_proposal_metadata_from_stress_payload(self):
        from shasta_regression import load_proposal_metadata

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "proposals.json"
            path.write_text(
                json.dumps(
                    {
                        "proposals": [
                            {
                                "proposal_id": 7,
                                "l1_inclusion_block_number": 99,
                                "last_anchor_block_number": 88,
                                "l2_start": 100,
                                "l2_end": 110,
                                "l2_block_numbers": list(range(100, 111)),
                            }
                        ]
                    }
                )
            )

            spans = load_proposal_metadata(path)

            self.assertEqual(
                spans,
                [
                    {
                        "proposal_id": 7,
                        "l1_inclusion_block_number": 99,
                        "last_anchor_block_number": 88,
                        "l2_start": 100,
                        "l2_end": 110,
                        "block_count": 11,
                    }
                ],
            )


class TestPreflightCommand(unittest.TestCase):
    def test_build_preflight_command(self):
        from shasta_regression import build_preflight_cmd

        cmd = build_preflight_cmd(
            preflight_bin="/bin/preflight",
            proposal_id=7,
            l1_inclusion_block_number=99,
            last_anchor_block_number=88,
            l2_start=100,
            l2_end=110,
            l2_rpc_url="http://l2",
            l1_rpc_url="http://l1",
            chain_args=["--network", "taiko_dev", "--l1-network", "taiko_dev_l1"],
            output_path=Path("/tmp/out.json"),
            proof_type="native",
        )
        self.assertIn("--rpc-url", cmd)
        self.assertIn("http://l2", cmd)
        self.assertIn("--l1-rpc-url", cmd)
        self.assertIn("http://l1", cmd)
        self.assertEqual(cmd[cmd.index("--network") + 1], "taiko_dev")
        self.assertEqual(cmd[cmd.index("--l1-network") + 1], "taiko_dev_l1")
        self.assertIn("--proposal-id", cmd)
        self.assertIn("--l1-inclusion-block-number", cmd)
        self.assertIn("99", cmd)
        self.assertIn("--last-anchor-block-number", cmd)
        self.assertIn("88", cmd)
        self.assertNotIn("--debug-witness", cmd)


class TestPreflightChains(unittest.TestCase):
    def chain_args(self, config_path):
        import shasta_regression

        proposal = {
            "proposal_id": 7,
            "l1_inclusion_block_number": 99,
            "last_anchor_block_number": 88,
            "l2_start": 100,
            "l2_end": 110,
        }
        with tempfile.TemporaryDirectory() as tmp:
            metadata = Path(tmp) / "proposals.json"
            metadata.write_text(json.dumps([proposal]))
            argv = ["shasta_regression.py", "--config", str(config_path), "--out-dir", tmp]
            argv += ["--proposal-metadata", str(metadata)]
            argv += ["--preflight-bin", str(metadata), "--guest-launcher-bin", str(metadata)]
            done = subprocess.CompletedProcess([], 0, "", "")
            with (
                mock.patch.object(sys, "argv", argv),
                mock.patch.object(shasta_regression, "run_command", return_value=done) as run,
                contextlib.chdir(REGRESSION_DIR.parents[1]),
            ):
                self.assertEqual(shasta_regression.main(), 0)
            cmd = run.call_args_list[0].args[0]
            flags = ("--network", "--l2-chain-id", "--l1-network", "--l1-chain-id")
            return {flag: value for flag, value in zip(cmd, cmd[1:]) if flag in flags}

    def test_checked_in_configs_select_both_chains(self):
        expected = {
            "shasta_regression_devnet.json": {
                "--network": "taiko_dev",
                "--l1-chain-id": "32382",
            },
            "shasta_regression_hoodi.json": {
                "--network": "taiko_hoodi",
                "--l1-network": "hoodi",
            },
        }
        for path in sorted((REGRESSION_DIR / "config").glob("*.json")):
            with self.subTest(config=path.name):
                self.assertEqual(self.chain_args(path), expected[path.name])

    def test_chain_ids_from_the_config_or_its_specs_replace_names(self):
        rpcs = {"l1_rpc": "http://l1", "l2_rpc": "http://l2"}
        specs = [
            {"name": "l1-mirror", "chain_id": 560048},
            {"name": "hoodi-mirror", "chain_id": 167013},
        ]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "config.json"
            spec_path = Path(tmp) / "specs.json"
            spec_path.write_text(json.dumps(specs))
            for chains in (
                {"l1_chain_id": 560048, "l2_chain_id": 167013},
                {
                    "chain_spec_list": str(spec_path),
                    "l1_chain": "l1-mirror",
                    "l2_chain": "hoodi-mirror",
                },
            ):
                with self.subTest(chains=chains):
                    path.write_text(json.dumps(rpcs | chains))
                    self.assertEqual(
                        self.chain_args(path),
                        {"--l2-chain-id": "167013", "--l1-chain-id": "560048"},
                    )


class TestPreflightRpc(unittest.TestCase):
    def test_preflight_rpc_uses_l2(self):
        from shasta_regression import preflight_rpc_from_config

        cfg = {"l1_rpc": "http://l1", "l2_rpc": "http://l2"}
        self.assertEqual(preflight_rpc_from_config(cfg), "http://l2")


class TestGuestLauncherCommand(unittest.TestCase):
    def test_build_guest_launcher_command(self):
        from shasta_regression import build_guest_launcher_cmd

        cmd = build_guest_launcher_cmd(
            guest_bin="/bin/guest-launcher",
            input_path=Path("/tmp/input.json"),
            mode="prove",
            output_path=Path("/tmp/proof.json"),
            proof_type="sp1",
        )
        self.assertIn("--mode", cmd)
        self.assertIn("prove", cmd)
        self.assertIn("--output", cmd)
        self.assertIn("/tmp/proof.json", cmd)
        self.assertIn("--proof-type", cmd)
        self.assertIn("sp1", cmd)


class TestProgressLogging(unittest.TestCase):
    def test_format_progress(self):
        from shasta_regression import format_progress

        msg = format_progress(2, 10, "preflight", proposal_id=42)
        self.assertIn("2/10", msg)
        self.assertIn("preflight", msg)
        self.assertIn("42", msg)


class TestChainSpecCache(unittest.TestCase):
    def test_resolve_rpc_from_specs(self):
        from shasta_regression import resolve_rpc_from_specs

        specs = [
            {"name": "l1", "rpc": "http://l1"},
            {"name": "l2", "rpc": "http://l2"},
        ]
        self.assertEqual(resolve_rpc_from_specs(specs, "l2"), "http://l2")


class TestRpcCall(unittest.TestCase):
    def test_persistent_failure_raises_without_the_rpc_url(self):
        from shasta_regression import rpc_call

        empty = mock.Mock(**{"json.return_value": {"result": None}})
        refused = mock.Mock(**{"json.return_value": {"error": {"message": "limit"}}})
        offline = requests.ConnectionError("cannot reach http://rpc/key")
        for reply, reason in [
            (empty, "empty result"),
            (refused, "limit"),
            (offline, "ConnectionError"),
        ]:
            with (
                self.subTest(reason),
                mock.patch("shasta_regression.time.sleep"),
                mock.patch("shasta_regression.requests.post", side_effect=[reply] * 3),
                self.assertRaisesRegex(RuntimeError, reason) as raised,
            ):
                rpc_call("http://rpc/key", "eth_blockNumber", [], 1)
            self.assertNotIn("http://rpc/key", str(raised.exception))


class TestCountValidation(unittest.TestCase):
    def test_count_is_capped(self):
        from shasta_regression import validate_count_option

        ok, message = validate_count_option(count=6)
        self.assertFalse(ok)
        self.assertIn("max", message.lower())


class TestRangeParsing(unittest.TestCase):
    def test_parse_range_invalid_returns_none(self):
        from shasta_regression import parse_range

        self.assertIsNone(parse_range("1"))
        self.assertIsNone(parse_range("1:"))
        self.assertIsNone(parse_range("1:2:3"))
        self.assertIsNone(parse_range("a:b"))


class TestConfigErrors(unittest.TestCase):
    def test_load_config_missing_file_raises(self):
        from shasta_regression import load_config

        with self.assertRaises(ValueError):
            load_config(Path("/nope/config.json"))

    def test_load_config_invalid_json_raises(self):
        from shasta_regression import load_config

        with tempfile.TemporaryDirectory() as tmp:
            cfg_path = Path(tmp) / "config.json"
            cfg_path.write_text("{invalid json}")
            with self.assertRaises(ValueError):
                load_config(cfg_path)


class TestChainSpecErrors(unittest.TestCase):
    def test_load_chain_specs_invalid_json_raises(self):
        from shasta_regression import load_chain_specs

        with tempfile.TemporaryDirectory() as tmp:
            spec_path = Path(tmp) / "chain_spec.json"
            spec_path.write_text("{invalid json}")
            with self.assertRaises(ValueError):
                load_chain_specs(spec_path)


class TestRangeExpansion(unittest.TestCase):
    def test_expand_range_to_proposal_boundaries(self):
        from shasta_regression import expand_range_to_proposal_boundaries

        def extradata(pid: int) -> str:
            return f"0x4b{pid:012x}"

        block_map = {7: {"number": 7, "extraData": extradata(99)}}
        for num in range(8, 13):
            block_map[num] = {"number": num, "extraData": extradata(100)}
        for num in range(13, 16):
            block_map[num] = {"number": num, "extraData": extradata(101)}
        for num in range(16, 19):
            block_map[num] = {"number": num, "extraData": extradata(102)}
        for num in range(19, 23):
            block_map[num] = {"number": num, "extraData": extradata(103)}

        def fake_get_block(_rpc, num, _timeout):
            return block_map.get(num)

        with mock.patch("shasta_regression.get_l2_block", side_effect=fake_get_block):
            with mock.patch(
                "shasta_regression.get_latest_l2_block_number", return_value=22
            ):
                start, end, start_pid, end_pid = expand_range_to_proposal_boundaries(
                    "http://rpc", 11, 17, timeout=1
                )
        self.assertEqual((start, end), (8, 18))
        self.assertEqual((start_pid, end_pid), (100, 102))


class TestCompletedProposalSpanDiscovery(unittest.TestCase):
    def test_discover_latest_completed_proposal_spans_skips_current(self):
        from shasta_regression import discover_latest_completed_proposal_spans_from_l2

        def extradata(pid: int) -> str:
            return f"0x4b{pid:012x}"

        block_map = {}
        for num in range(0, 4):
            block_map[num] = {"number": num, "extraData": extradata(1)}
        for num in range(4, 7):
            block_map[num] = {"number": num, "extraData": extradata(2)}
        for num in range(7, 10):
            block_map[num] = {"number": num, "extraData": extradata(3)}

        def fake_get_block(_rpc, num, _timeout):
            return block_map.get(num)

        with mock.patch("shasta_regression.get_l2_block", side_effect=fake_get_block):
            with mock.patch(
                "shasta_regression.get_latest_l2_block_number", return_value=9
            ):
                spans = discover_latest_completed_proposal_spans_from_l2(
                    "http://rpc", count=2, timeout=1, max_scan=20
                )
        self.assertEqual(
            spans,
            [
                {"proposal_id": 1, "l2_start": 0, "l2_end": 3, "block_count": 4},
                {"proposal_id": 2, "l2_start": 4, "l2_end": 6, "block_count": 3},
            ],
        )

    def test_one_empty_reply_does_not_move_a_span(self):
        from shasta_regression import discover_latest_completed_proposal_spans_from_l2

        def discover(empty_call=None):
            calls = 0

            def post(_url, json, timeout):
                nonlocal calls
                calls += 1
                result = "0x12c"
                if json["method"] == "eth_getBlockByNumber":
                    number = int(json["params"][0], 16)
                    proposal_id = 7 + (number >= 100) + (number >= 240)
                    result = {
                        "number": hex(number),
                        "extraData": f"0x4b{proposal_id:012x}",
                    }
                if calls == empty_call:
                    result = None
                return mock.Mock(**{"json.return_value": {"result": result}})

            with (
                mock.patch("shasta_regression.time.sleep"),
                mock.patch("shasta_regression.requests.post", side_effect=post),
            ):
                spans = discover_latest_completed_proposal_spans_from_l2(
                    "http://rpc", count=1, timeout=1
                )
            return spans, calls

        expected = [
            {"proposal_id": 8, "l2_start": 100, "l2_end": 239, "block_count": 140}
        ]
        spans, calls = discover()
        self.assertEqual(spans, expected)
        for empty_call in range(1, calls + 1):
            with self.subTest(empty_call=empty_call):
                self.assertEqual(discover(empty_call)[0], expected)


if __name__ == "__main__":
    unittest.main()
