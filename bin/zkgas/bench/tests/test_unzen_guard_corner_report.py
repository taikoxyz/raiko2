"""Numerical and file contract checks for the offline Unzen guard report."""
from copy import deepcopy
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

BENCH = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BENCH))
TOOL = BENCH / 'unzen_guard_corner_report.py'


def build_report(data, *args):
    assert TOOL.is_file(), 'Unzen guard corner report tool is missing'
    spec = importlib.util.spec_from_file_location('corner_report_subject', TOOL)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.build_report(data, *args)


def sample(name, **overrides):
    return dict({
        'input_sha256': hashlib.sha256(name.encode()).hexdigest(),
        'sample_id': name,
        'families': ['workload'],
        'fixture_ids': [name, f'{name}-alias'],
        'kind': 'controlled',
        'block_count': 1,
        'gas_qualification': 'receipt_qualified',
        'block_gas_used': [30_000_000],
        'actual_pgu': 3_600_000_000,
        'unzen_per_block': [100_000_000],
        'node_per_block': [3_600_000_000],
        'linear_per_block': [1_600_000_000],
        'pair_aware_per_block': [1_599_999_999],
        'failure': None,
    }, **overrides)


def evidence(*samples):
    return {
        'schema_version': 1,
        'program': {
            'elf_sha256': 'b76baf2e0f3fa3fe6f8a20fe53dbf82f58601ed14b370dfc0f8d31db2069e034',
            'sdk_version': '6.3.0',
            'execution_profile': 'evm-gas-only',
        },
        'candidate_reth_revision': '1' * 40,
        'sources': [{'role': 'test-data', 'sha256': '2' * 64, 'byte_length': 123}],
        'samples': list(samples),
    }


def history(name, **overrides):
    return sample(name, **dict({
        'kind': 'history_quote_only',
        'block_count': 2,
        'gas_qualification': 'unknown',
        'block_gas_used': None,
        'actual_pgu': None,
        'unzen_per_block': [1, 101_000_000],
        'node_per_block': [11, 3_600_000_002],
        'linear_per_block': [11, 1_600_000_002],
        'pair_aware_per_block': [11, 1_600_000_001],
    }, **overrides))


class UnzenGuardCornerReportTests(unittest.TestCase):
    def test_collector_execution_profile_must_match_program(self):
        from test_unzen_guard_collector_parity import INPUT, native
        row = sample('profile-mismatch', input_sha256=INPUT, unzen_per_block=[10],
                     linear_per_block=[1192], pair_aware_per_block=[1192])
        receipt = native('reserves-only')
        receipt['observations']['execution_profile'] = 'legacy-unzen'
        with self.assertRaisesRegex(ValueError, 'collector execution profile mismatch'):
            build_report(evidence(row), None, {INPUT: receipt})

    def test_each_model_is_verified_even_if_other_model_is_unavailable(self):
        from test_unzen_guard_collector_parity import INPUT, native
        for quoted, missing in (('linear', 'pair_aware'), ('pair_aware', 'linear')):
            with self.subTest(quoted=quoted):
                field = quoted + '_per_block'
                row = sample('one-quote', input_sha256=INPUT, unzen_per_block=[10],
                             **{field: [1192], missing + '_per_block': None})
                reports = {INPUT: native('reserves-only')}
                result = build_report(evidence(row), None, reports)
                self.assertEqual(result['formula_verification']['checked_samples'], 1)
                row[field] = [1193]
                with self.assertRaisesRegex(ValueError, quoted + ' quote mismatch'):
                    build_report(evidence(row), None, reports)

    def test_supplied_collector_receipts_reprice_and_bind_normalized_quotes(self):
        import unzen_guard_formula as formula
        from test_unzen_guard_collector_parity import native
        row = sample('verified')
        receipt = native('reserves-only')
        receipt['guest_input_sha256'] = row['input_sha256']
        row['unzen_per_block'] = [10]
        for model, profile in (('linear', 'linear-key'), ('pair_aware', 'pair-aware')):
            row[model + '_per_block'] = [formula.proposal(receipt['observations']['blocks'], profile)
                                      ['blocks'][0]['total_pgu_equivalent']]
        reports = {row['input_sha256']: receipt}
        result = build_report(evidence(row), None, reports)
        self.assertEqual(result['formula_verification']['status'], 'complete')
        self.assertEqual(result['formula_verification']['checked_samples'], 1)
        for field in ('linear_per_block', 'pair_aware_per_block', 'unzen_per_block'):
            changed = deepcopy(row)
            changed[field][0] += 1
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, 'quote|raw Unzen'):
                build_report(evidence(changed), None, reports)
        with self.assertRaisesRegex(ValueError, 'missing collector'):
            build_report(evidence(row), None, {})
        changed = deepcopy(receipt)
        changed['profiles'][0]['blocks'][0]['total_pgu_equivalent'] += 1
        with self.assertRaisesRegex(ValueError, 'formula mismatch'):
            build_report(evidence(row), None, {row['input_sha256']: changed})

    def test_legacy_normalized_quotes_are_explicitly_unverified_without_receipts(self):
        report = build_report(evidence(sample('legacy')))
        self.assertEqual(report['formula_verification']['status'], 'unavailable')
        self.assertEqual(report['formula_verification']['checked_samples'], 0)

    def test_cli_reprices_hash_bound_manifest_sources(self):
        from test_unzen_guard_collector_parity import CollectorParityTests, INPUT
        fixture = CollectorParityTests()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        manifest = fixture.root / 'manifest.json'
        manifest_raw = json.dumps(fixture.evidence()).encode()
        manifest.write_bytes(manifest_raw)
        source = fixture.root / 'normalized.json'
        row = sample('joined', input_sha256=INPUT, unzen_per_block=[10],
                     linear_per_block=[1192], pair_aware_per_block=[1192])
        source.write_text(json.dumps(evidence(row)))
        output = fixture.root / 'corners.json'
        command = [sys.executable, str(TOOL), '--input', str(source), '--collector-manifest',
                   str(manifest), '--output', str(output)]
        result = subprocess.run(command, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        report = json.loads(output.read_bytes())
        self.assertEqual(report['formula_verification']['status'], 'complete')
        self.assertEqual(report['collector_manifest_identity'],
                         dict(sha256=hashlib.sha256(manifest_raw).hexdigest(), byte_length=len(manifest_raw)))
        row['linear_per_block'][0] += 1
        source.write_text(json.dumps(evidence(row)))
        command[-1] = str(fixture.root / 'rejected.json')
        result = subprocess.run(command, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b'linear quote mismatch', result.stderr)
        self.assertFalse((fixture.root / 'rejected.json').exists())

    def test_cli_rejects_duplicate_keys(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / 'input.json'
            source.write_text('{"schema_version":1,"schema_version":1}')
            result = subprocess.run([sys.executable, str(TOOL), '--input', str(source),
                                     '--output', str(root / 'report.json')],
                                    capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b'duplicate JSON key', result.stderr)
            self.assertFalse((root / 'report.json').exists())

    def test_gaps_use_eligible_canonical_inputs_and_strict_pgu_priority(self):
        edge = sample('edge', families=['workload', 'second'], node_per_block=None,
                      failure='node quote was unavailable')
        report = build_report(evidence(edge, sample('over-gas', block_gas_used=[30_000_001]),
                                      sample('header-only', gas_qualification='unknown')))
        self.assertEqual(report['populations']['eligible_controlled']['samples'], 1)
        self.assertEqual(report['populations']['controlled_over_gas']['samples'], 1)
        self.assertEqual(report['populations']['controlled_unqualified_gas']['samples'], 1)
        family = report['families']['workload']
        self.assertEqual((family['samples'], family['eligible_samples']), (3, 1))
        self.assertEqual(report['families']['second']['eligible_samples'], 1)
        self.assertEqual(family['models']['linear']['literal_gap'], {
            'positive_count': 1, 'max_positive_pgu': 2_000_000_000,
            'max_positive_inputs': [edge['input_sha256']], 'above_priority_count': 0,
            'above_priority_inputs': [],
        })
        pair = family['models']['pair_aware']['literal_gap']
        self.assertEqual(pair['max_positive_pgu'], 2_000_000_001)
        self.assertEqual(pair['above_priority_count'], 1)
        self.assertEqual(pair['above_priority_inputs'], [edge['input_sha256']])
        self.assertEqual(family['models']['unzen']['unit'], 'raw Unzen')
        self.assertIsNone(family['models']['unzen']['literal_gap'])
        node = family['models']['node']
        self.assertEqual((node['available'], node['unavailable']), (0, 1))
        self.assertIsNone(node['literal_gap']['max_positive_pgu'])
        self.assertEqual(report['models']['node']['reference']['capacity']['admitted_count'], 0)
        self.assertIsNone(report['models']['node']['reference']['capacity']['max_actual_pgu'])

    def test_fixed_cap_gates_and_tied_frontier_points(self):
        edge = sample('edge')
        lower = sample('lower', unzen_per_block=[99_999_999], actual_pgu=1)
        unsafe_tie = sample('unsafe-tie', actual_pgu=3_600_000_001)
        safe_rejected = sample('safe-rejected', unzen_per_block=[100_000_001], actual_pgu=3_599_999_999)
        upper_missing = sample('upper-missing', unzen_per_block=None, actual_pgu=8_000_000_000)
        report = build_report(evidence(edge, lower, unsafe_tie, safe_rejected, upper_missing, history('past')))
        model = report['models']['unzen']
        capacity = model['reference']['capacity']
        self.assertEqual(model['reference']['threshold'], 100_000_000)
        self.assertEqual(capacity, {'admitted_count': 3, 'max_actual_pgu': 3_600_000_001,
                                    'admitted_above_actual_bar': 1, 'rejected_at_or_below_actual_bar': 1})
        self.assertEqual(set(model['reference']['admitted_inputs']),
                         {edge['input_sha256'], lower['input_sha256'], unsafe_tie['input_sha256']})
        self.assertEqual((model['available'], model['unavailable']), (4, 1))
        points = model['frontier']
        self.assertEqual([point['threshold'] for point in points],
                         [99_999_998, 99_999_999, 100_000_000, 100_000_001, 101_000_000])
        self.assertEqual([point['capacity']['admitted_count'] for point in points], [0, 1, 3, 4, 4])
        self.assertEqual([point['capacity']['max_actual_pgu'] for point in points],
                         [None, 1, 3_600_000_001, 3_600_000_001, 3_600_000_001])
        safe = model['observed_safe']
        self.assertEqual((safe['threshold'], safe['first_violating_score']), (99_999_999, 100_000_000))
        self.assertEqual(safe['capacity']['admitted_count'], 1)
        self.assertEqual((safe['history']['admitted_blocks'], safe['history']['admitted_proposals']), (1, 0))

    def test_interval_endpoints_retain_history_without_expanding_measured_admission(self):
        report = build_report(evidence(
            sample('one', unzen_per_block=[10]),
            sample('tie', unzen_per_block=[10], actual_pgu=2_000_000_000),
            sample('next', unzen_per_block=[20], actual_pgu=3_610_000_000),
            history('before-and-inside', unzen_per_block=[5, 15]),
            history('beyond', unzen_per_block=[15, 25]),
        ))
        points = {point['threshold']: point for point in report['models']['unzen']['frontier']}
        self.assertEqual(list(points), [9, 10, 19, 20, 25, 100_000_000])
        self.assertEqual(points[9]['capacity']['admitted_count'], 0)
        self.assertEqual(points[9]['history'], dict(admitted_blocks=1, admitted_proposals=0))
        self.assertEqual(points[10]['capacity'], points[19]['capacity'])
        self.assertEqual(points[19]['capacity']['admitted_count'], 2)
        self.assertEqual(points[19]['history'], dict(admitted_blocks=3, admitted_proposals=1))
        self.assertEqual(points[20]['capacity']['admitted_count'], 3)
        self.assertEqual(points[25]['history'], dict(admitted_blocks=4, admitted_proposals=2))

    def test_last_interval_reaches_available_history_with_incomplete_history(self):
        report = build_report(evidence(
            sample('one', unzen_per_block=[10]),
            history('above-reference', unzen_per_block=[1, 110_000_000]),
            history('missing', unzen_per_block=None),
        ))
        model = report['models']['unzen']
        self.assertIsNone(model['history']['minimum_retaining_threshold'])
        last = model['frontier'][-1]
        self.assertEqual(last['threshold'], 110_000_000)
        self.assertEqual(last['capacity']['admitted_count'], 1)
        self.assertEqual(last['history'], dict(admitted_blocks=2, admitted_proposals=1))

    def test_history_uses_largest_per_block_quote_and_reports_unsafe_compatibility(self):
        bad = sample('unsafe', actual_pgu=3_600_000_001)
        report = build_report(evidence(bad, history('past')))
        model = report['models']['node']
        self.assertEqual(model['history']['minimum_retaining_threshold'], 3_600_000_002)
        self.assertTrue(model['history']['complete'])
        self.assertEqual(model['history']['at_minimum']['history']['admitted_blocks'], 2)
        self.assertEqual(model['history']['at_minimum']['history']['admitted_proposals'], 1)
        self.assertEqual(model['history']['at_minimum']['capacity']['admitted_above_actual_bar'], 1)
        self.assertEqual(model['observed_safe']['threshold'], 3_599_999_999)
        self.assertEqual(model['observed_safe']['capacity']['admitted_count'], 0)
        self.assertIsNone(model['observed_safe']['capacity']['max_actual_pgu'])
        self.assertEqual(report['models']['linear']['history']['minimum_retaining_threshold'], 1_600_000_002)

    def test_missing_history_quote_prevents_complete_threshold_but_preserves_observed_counts(self):
        report = build_report(evidence(sample('safe'), history('present'), history('missing', node_per_block=None)))
        nodes = report['models']['node']
        self.assertFalse(nodes['history']['complete'])
        self.assertEqual(nodes['history']['unavailable_proposals'], 1)
        self.assertEqual(nodes['history']['unavailable_blocks'], 2)
        self.assertIsNone(nodes['history']['minimum_retaining_threshold'])
        self.assertIsNone(nodes['history']['at_minimum'])
        self.assertEqual(nodes['reference']['history']['admitted_blocks'], 1)
        self.assertEqual(nodes['observed_safe']['status'], 'no_observed_violation')
        self.assertIsNone(nodes['observed_safe']['threshold'])
        self.assertEqual(nodes['observed_safe']['evaluated_threshold'], 3_600_000_002)
        self.assertEqual(nodes['observed_safe']['capacity']['admitted_count'], 1)

    def test_zero_violation_leaves_no_nonnegative_safe_threshold(self):
        bad = sample('zero', unzen_per_block=[0], actual_pgu=3_600_000_001)
        model = build_report(evidence(bad))['models']['unzen']
        self.assertEqual(model['observed_safe']['status'], 'no_nonnegative_threshold')
        self.assertIsNone(model['observed_safe']['threshold'])
        self.assertEqual(model['observed_safe']['first_violating_score'], 0)
        self.assertEqual(model['observed_safe']['capacity']['admitted_count'], 0)
        self.assertEqual([point['threshold'] for point in model['frontier']], [0, 100_000_000])

    def test_excluded_actuals_are_kept_whole(self):
        historic = history('multiblock')
        historic.update(kind='controlled', actual_pgu=12_000_000_000,
                        block_gas_used=[1, 2], gas_qualification='receipt_qualified')
        report = build_report(evidence(historic, sample('normal', kind='natural_actual_only'),
                                      sample('training', kind='calibration_control'),
                                      sample('failed', actual_pgu=None, failure='actual not retained')))
        for group in ('controlled_multiblock', 'natural_actual_only', 'calibration_control',
                      'controlled_missing_actual'):
            self.assertEqual(report['populations'][group]['samples'], 1)
        self.assertEqual(report['populations']['controlled_multiblock']['max_proposal_actual_pgu'],
                         12_000_000_000)
        for model in report['models'].values():
            self.assertEqual(model['available'], 0)
            self.assertEqual(model['observed_safe']['status'], 'no_available_capacity_observations')
            self.assertIsNone(model['reference']['capacity']['max_actual_pgu'])
        self.assertEqual(len(report['failures']), 1)

    def test_duplicate_canonical_input_is_rejected_even_across_kinds(self):
        row = sample('edge')
        alias = sample('alias', kind='calibration_control', input_sha256=row['input_sha256'])
        with self.assertRaisesRegex(ValueError, 'duplicate canonical input'):
            build_report(evidence(row, alias))

    def test_invalid_numeric_fields_are_rejected(self):
        for overrides in (
            {'actual_pgu': False}, {'actual_pgu': 1 << 128}, {'block_count': 0},
            {'block_gas_used': None}, {'block_gas_used': [True]}, {'unzen_per_block': [1.0]},
            {'unzen_per_block': [1 << 64]}, {'node_per_block': [-1]},
            {'pair_aware_per_block': []}, {'linear_per_block': [0, 1]},
        ):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                build_report(evidence(sample('invalid', **overrides)))

    def test_program_mismatch_and_history_actual_are_rejected(self):
        data = evidence(sample('edge'))
        data['program']['execution_profile'] = 'legacy-unzen'
        with self.assertRaisesRegex(ValueError, 'program'):
            build_report(data)
        with self.assertRaisesRegex(ValueError, 'history'):
            build_report(evidence(history('not-quote-only', actual_pgu=0)))

    def test_explicit_expected_program_cannot_relabel_a_different_sdk_profile_or_elf(self):
        data = evidence(sample('edge'))
        expected = dict(data['program'], sdk_version='6.8.1', elf_sha256='a'*64)
        with self.assertRaisesRegex(ValueError, 'program'):
            build_report(data, expected)
        data['program'] = expected.copy()
        del data['samples'][0]['node_per_block']
        output = build_report(data, expected)
        self.assertEqual(output['program'], expected)
        self.assertEqual(output['models']['node']['available'], 0)
        data['samples'][0]['program'] = dict(expected, sdk_version='6.3.0')
        with self.assertRaisesRegex(ValueError, 'mixed'):
            build_report(data, expected)
        del data['samples'][0]['program']
        for key, value in [('sdk_version', '6.3.0'), ('elf_sha256', 'b'*64), ('execution_profile', 'legacy-unzen')]:
            with self.assertRaisesRegex(ValueError, 'program'):
                build_report(data, dict(expected, **{key: value}))

    def test_cli_binds_exact_source_bytes_and_will_not_replace_output(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'source.json'
            output = Path(directory) / 'report.json'
            raw = (json.dumps(evidence(sample('edge'))) + '\n\n').encode()
            source.write_bytes(raw)
            command = [sys.executable, str(TOOL), '--input', str(source), '--output', str(output)]
            result = subprocess.run(command, capture_output=True, check=False, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr.decode())
            original = output.read_bytes()
            self.assertEqual(json.loads(original)['normalized_input'],
                             {'sha256': hashlib.sha256(raw).hexdigest(), 'byte_length': len(raw)})
            source.write_text(json.dumps(evidence()))
            result = subprocess.run(command, capture_output=True, check=False, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(output.read_bytes(), original)


if __name__ == '__main__':
    unittest.main()
