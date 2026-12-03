"""File-boundary tests for the Ethereum workload evaluation CLI."""
import copy
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

BENCH = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BENCH))
from unzen_guard_formula import FIELDS

TOOL = BENCH / 'ethereum_workload_report.py'
SCOPE = 'ethereum-mainnet-execution-payload'
# SDK 6.8.1 CPU host settings with both gas worker environment limits set to one.
EXECUTOR_OPTS = {
    'core': {
        'retained_events_presets': ['Bls12381Field', 'Bn254Field', 'Poseidon2', 'Sha256', 'U256Ops'],
        'minimal_trace_chunk_threshold': 16777216,
        'gas_trace_chunk_threshold': 134217728,
        'trace_chunk_slots': 5,
        'gas_trace_chunk_slots': 2,
        'memory_limit': 25769803776,
        'shard_size': 16777216,
        'sharding_threshold': {'height_threshold': 4194304, 'element_threshold': 402653184},
        'global_dependencies_opt': False,
        'recompute_gkr_trace': False,
        'drop_ldes': False,
        'full_size_shards': False,
    },
    'max_cycles': 1000000000000,
    'calculate_gas': True,
    'deferred_proof_verification': True,
    'worker_number_of_gas_executors': 1,
    'worker_gas_executor_buffer_size': 1,
}
PROGRAM = {
    'elf_sha256': 'a' * 64,
    'sdk_version': '6.8.1',
    'executor_opts_sha256': 'f2fd04ad252b68a79dc79c8131227c443685d4ac20f626a345d94397467370c3',
    'measurement_policy': 'sp1-sdk-6.8.1-executionreport-gas',
}


class EthereumWorkloadReportTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.catalog_path = self.root / 'catalog.json'
        self.output_path = self.root / 'report.json'
        self.catalog = dict(schema_version=1, execution_scope=SCOPE, program=dict(PROGRAM), rows=[])

    def artifact(self, row, name, body):
        path = self.root / f'{row["sample_id"]}-{name}.json'
        raw = json.dumps(body).encode()
        path.write_bytes(raw)
        row[name] = dict(path=path.name, sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw))

    def sample(self, name='n1', kind='natural', raw=1, actual=10, keys=0):
        block = len(self.catalog['rows']) + 100
        result = dict(chain_id=1, block_number=block, block_hash='0x' + '61' * 32,
                      state_root='0x' + '62' * 32, gas_used=30000000, transaction_count=123)
        public_values = '0x' + struct.pack('<QQQ32sQ32sQQ', 1, block, 32, b'a' * 32, 32,
                                          b'b' * 32, 30000000, 123).hex()
        body = dict(schema_version=1, execution_scope=SCOPE,
                    input=dict(sha256=hashlib.sha256(name.encode()).hexdigest(), byte_length=123),
                    executable=dict(sha256='c' * 64))
        row = dict(sample_id=name, kind=kind,
                   source={key: result[key] for key in ('chain_id', 'block_number', 'block_hash')},
                   input_sha256=body['input']['sha256'], input_byte_length=123)
        reserves = dict.fromkeys(FIELDS, 0)
        reserves['raw_access_list_storage_keys'] = keys
        # The fixture uses only raw 0..3, where ceil(raw * fixed scale) is 4 * raw.
        profiles = []
        for profile, reserve_cost in (('linear-key', 913612 * keys), ('pair-aware', 0)):
            total = 4 * raw + reserve_cost
            breakdown = dict(raw_unzen=raw, converted_unzen_pgu_equivalent=4 * raw,
                             ecmul_pgu_equivalent=0, access_list_linear_pgu_equivalent=reserve_cost,
                             access_list_pairs_pgu_equivalent=0,
                             access_list_pgu_equivalent=reserve_cost, containers_pgu_equivalent=0,
                             total_pgu_equivalent=total)
            profiles.append(dict(profile=profile, blocks=[breakdown],
                                 sum_of_block_pgu_equivalent=str(total)))
        native = dict(copy.deepcopy(body), implementation='ethereum-block-native', profiles=profiles,
                      observations=dict(collector='reserves-only', result=dict(result),
                                        public_values=public_values, native_elapsed_ns=900,
                                        execution_elapsed_ns=100,
                                        blocks=[dict(block_index=0, block_number=block, raw_unzen=raw,
                                                     reserves=reserves, reserves_error=None)]))
        measured = dict(copy.deepcopy(body), implementation='ethereum-block-sp1',
                        executable=dict(sha256='d' * 64), program=dict(PROGRAM), mode='execute',
                        executor_opts=copy.deepcopy(EXECUTOR_OPTS),
                        exit_code=0, result=dict(result), public_values=public_values,
                        primary_workload_metric=dict(label='prover_gas', count=actual),
                        wall_time_ms=10, instructions=1234, syscalls=1)
        self.catalog['rows'].append(row)
        self.artifact(row, 'native', native)
        self.artifact(row, 'actual', measured)
        return row, native, measured

    def run_cli(self, code=0, error=None):
        self.catalog_path.write_text(json.dumps(self.catalog))
        process = subprocess.run(
            [sys.executable, str(TOOL), '--catalog', str(self.catalog_path), '--output',
             str(self.output_path)], capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(process.returncode, code, process.stderr)
        if error:
            self.assertIn(error, process.stderr)
        if self.output_path.exists():
            return json.loads(self.output_path.read_text())
        return None

    def test_retains_evidence_and_keeps_sample_populations_and_units_separate(self):
        row, _, measured = self.sample(keys=1)
        self.sample('c1', kind='controlled', raw=2, actual=1)
        report = self.run_cli()
        self.assertTrue(report['complete'])
        self.assertEqual(report['program'], PROGRAM)
        first = report['rows'][0]
        for key in ('sample_id', 'source', 'input_sha256', 'input_byte_length', 'native', 'actual'):
            self.assertEqual(first[key], row[key])
        self.assertEqual(first['public_values'], measured['public_values'])
        self.assertEqual(first['result'], measured['result'])
        self.assertEqual(first['raw_unzen'], 1)
        self.assertEqual(first['actual_pgu'], 10)
        self.assertEqual(first['native_timing_ns'], {'native_elapsed_ns': 900, 'execution_elapsed_ns': 100})
        self.assertEqual(first['models']['linear-key']['quote_pgu_equivalent'], 913616)
        self.assertEqual(first['models']['pair-aware']['shortfall_pgu'], 6)
        self.assertEqual(first['models']['pair-aware']['actual_to_quote_ratio'], 2.5)
        self.assertNotIn('raw-unzen', first['models'])
        natural = report['populations']['natural']
        controlled = report['populations']['controlled']
        self.assertEqual(natural['models']['pair-aware']['underquote_count'], 1)
        self.assertEqual(controlled['models']['pair-aware']['underquote_count'], 0)
        self.assertNotIn('wape', natural['models']['raw-unzen'])
        self.assertNotIn('max_actual_to_quote_ratio', natural['models']['raw-unzen'])
        self.assertIsNone(natural['models']['raw-unzen']['spearman']['value'])

    def test_rank_wape_nearest_rank_and_capacity_use_eligible_rows(self):
        for name, raw, actual in [('n1', 1, 10), ('n2', 2, 1), ('n3', 3, 30)]:
            self.sample(name, raw=raw, actual=actual)
        self.catalog['operating_points'] = [
            dict(name='raw-one', model='raw-unzen', limit=1, actual_capacity_pgu=9),
            dict(name='pgus-one', model='pair-aware', limit=1, actual_capacity_pgu=9),
            dict(name='pgus-all', model='linear-key', limit=12, actual_capacity_pgu=50),
        ]
        natural = self.run_cli()['populations']['natural']
        pair = natural['models']['pair-aware']
        self.assertEqual(pair['underquote_count'], 2)
        self.assertEqual(pair['worst_shortfall_pgu'], 18)
        self.assertAlmostEqual(pair['wape']['value'], 31 / 41)
        self.assertEqual(pair['wape']['actual_sum_pgu'], 41)
        self.assertAlmostEqual(pair['spearman']['value'], 0.5)
        self.assertEqual(pair['p95_actual_to_quote_ratio'], 2.5)
        self.assertEqual(pair['p99_actual_to_quote_ratio'], 2.5)
        self.assertEqual(natural['models']['raw-unzen']['spearman']['value'], 0.5)
        first, second, third = natural['operating_points']
        self.assertEqual(first['over_capacity_count'], 2)
        self.assertEqual(first['dangerous_admit_count'], 1)
        self.assertEqual(first['dangerous_admit_rate'], 0.5)
        self.assertEqual(first['max_admitted_actual_pgu'], 10)
        self.assertEqual(first['max_admitted_excess_pgu'], 1)
        self.assertEqual(second['admitted_count'], 0)
        self.assertIsNone(second['max_admitted_excess_pgu'])
        self.assertEqual(third['admitted_count'], 3)
        self.assertIsNone(third['dangerous_admit_rate'])
        self.assertEqual(third['max_admitted_excess_pgu'], 0)

    def test_nearest_rank_percentiles_do_not_interpolate(self):
        for number in range(1, 21):
            self.sample(f'n{number}', raw=1, actual=number * 4)
        pair = self.run_cli()['populations']['natural']['models']['pair-aware']
        self.assertEqual(pair['p95_actual_to_quote_ratio'], 19)
        self.assertEqual(pair['p99_actual_to_quote_ratio'], 20)
        self.assertEqual(pair['max_actual_to_quote_ratio'], 20)

    def test_empty_catalog_has_no_support_and_no_pass(self):
        result = self.run_cli(2)
        self.assertFalse(result['complete'])
        natural = result['populations']['natural']['models']['pair-aware']
        self.assertEqual(natural['sample_count'], 0)
        self.assertIsNone(natural['worst_shortfall_pgu'])
        self.assertIsNone(natural['wape']['value'])
        self.assertIsNone(natural['spearman']['value'])

    def test_zero_and_constant_support_are_explicit(self):
        self.sample('n1', raw=0, actual=3)
        self.sample('n2', raw=0, actual=0)
        self.sample('c1', kind='controlled', raw=1, actual=0)
        report = self.run_cli()
        natural = report['populations']['natural']['models']['linear-key']
        self.assertEqual(natural['zero_actual_count'], 1)
        self.assertEqual(natural['undefined_ratio_count'], 1)
        self.assertEqual(natural['infinite_ratio_count'], 1)
        self.assertEqual(natural['max_actual_to_quote_ratio'], 'infinity')
        self.assertEqual(natural['p95_actual_to_quote_ratio'], 'infinity')
        self.assertEqual(natural['spearman'], {'sample_count': 2, 'score_distinct_count': 1,
                                              'actual_distinct_count': 2, 'value': None})
        self.assertIsNone(report['rows'][1]['models']['linear-key']['actual_to_quote_ratio'])
        controlled = report['populations']['controlled']['models']['linear-key']
        self.assertIsNone(controlled['wape']['value'])
        self.assertEqual(controlled['wape']['actual_sum_pgu'], 0)

    def test_missing_artifacts_and_quotes_are_retained_with_diagnostic_exit(self):
        _, _, _ = self.sample('n1')
        row, native, _ = self.sample('n2')
        native['profiles'][0].update(blocks=[None], sum_of_block_pgu_equivalent=None,
                                     errors_by_block_index={'0': 'unavailable'})
        self.artifact(row, 'native', native)
        missing, _, _ = self.sample('n3')
        missing.update(input_sha256=None, input_byte_length=None, native=None, actual=None)
        report = self.run_cli(2)
        self.assertFalse(report['complete'])
        self.assertEqual([row['complete'] for row in report['rows']], [True, False, False])
        self.assertEqual(report['rows'][2]['unavailable'], ['capture', 'native', 'actual'])
        natural = report['populations']['natural']['models']
        self.assertEqual(natural['linear-key']['sample_count'], 1)
        self.assertEqual(natural['pair-aware']['sample_count'], 1)
        self.assertEqual(natural['raw-unzen']['sample_count'], 1)

    def test_disabled_native_is_retained_without_scores(self):
        row, native, _ = self.sample()
        native['observations']['collector'] = 'disabled'
        native['observations']['blocks'][0].update(raw_unzen=None, reserves=None)
        native['profiles'] = []
        self.artifact(row, 'native', native)
        result = self.run_cli(2)
        self.assertFalse(result['complete'])
        self.assertEqual(result['rows'][0]['native_timing_ns']['execution_elapsed_ns'], 100)
        self.assertEqual(result['populations']['natural']['models']['raw-unzen']['sample_count'], 0)

    def test_duplicate_sample_id_fails_without_report(self):
        row, _, _ = self.sample()
        self.catalog['rows'].append(dict(row))
        self.assertIsNone(self.run_cli(2, 'duplicate sample_id'))

    def test_bad_limits_fail_without_report(self):
        self.sample()
        point = dict(name='bad', model='raw-unzen', limit=1, actual_capacity_pgu=2)
        for changes, error in [(dict(limit=-1), 'limit'), (dict(limit=True), 'limit'),
                               (dict(actual_capacity_pgu=0), 'actual_capacity_pgu'),
                               (dict(model='gas'), 'model')]:
            with self.subTest(changes=changes):
                self.catalog['operating_points'] = [dict(point, **changes)]
                self.assertIsNone(self.run_cli(2, error))

    def test_corruption_in_a_missing_counterpart_row_still_fails(self):
        row, _, actual = self.sample()
        row['native'] = None
        actual['input']['sha256'] = 'e' * 64
        self.artifact(row, 'actual', actual)
        self.assertIsNone(self.run_cli(2, 'input identity'))

    def test_identity_precedes_parsing_and_bad_json_does_not_publish(self):
        row, _, _ = self.sample()
        path = self.root / row['actual']['path']
        path.write_bytes(b'!' * row['actual']['byte_length'])
        self.assertIsNone(self.run_cli(2, 'artifact identity'))
        row['actual']['sha256'] = hashlib.sha256(path.read_bytes()).hexdigest()
        self.assertIsNone(self.run_cli(2, 'JSON'))

    def test_hash_bound_artifact_with_duplicate_json_key_does_not_publish(self):
        row, _, _ = self.sample()
        ref = row['actual']
        path = self.root / ref['path']
        raw = b'{"mode": "prove", ' + path.read_bytes()[1:]
        path.write_bytes(raw)
        ref.update(sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw))
        self.assertIsNone(self.run_cli(2, 'duplicate JSON key'))

    def test_bad_artifact_path_and_length_do_not_publish(self):
        row, _, _ = self.sample()
        path = row['actual']['path']
        row['actual']['path'] = '../' + path
        self.assertIsNone(self.run_cli(2, 'artifact path'))
        row['actual']['path'] = path
        row['actual']['byte_length'] += 1
        self.assertIsNone(self.run_cli(2, 'artifact identity'))

    def test_extra_program_key_in_catalog_does_not_publish(self):
        self.sample()
        self.catalog['program']['executor_opts'] = {'gas': False}
        self.assertIsNone(self.run_cli(2, 'program'))

    def test_extra_program_key_in_actual_does_not_publish(self):
        row, _, actual = self.sample()
        actual['program']['executor_opts'] = {'gas': False}
        self.artifact(row, 'actual', actual)
        self.assertIsNone(self.run_cli(2, 'program'))

    def test_actual_executor_options_body_must_match_pinned_identity(self):
        row, _, original = self.sample()
        for mutate in (
            lambda options: options.update(max_cycles=123),
            lambda options: options['core']['sharding_threshold'].update(height_threshold=1),
            lambda options: options['core']['retained_events_presets'].reverse(),
        ):
            actual = copy.deepcopy(original)
            mutate(actual['executor_opts'])
            self.artifact(row, 'actual', actual)
            self.assertIsNone(self.run_cli(2, 'executor_opts_sha256'))

    def test_actual_executor_options_are_required_as_an_object(self):
        row, _, actual = self.sample()
        del actual['executor_opts']
        self.artifact(row, 'actual', actual)
        self.assertIsNone(self.run_cli(2, 'executor_opts'))
        for options in (None, []):
            with self.subTest(options=options):
                self.artifact(row, 'actual', dict(actual, executor_opts=options))
                self.assertIsNone(self.run_cli(2, 'executor_opts'))

    def test_actual_executor_options_reject_invalid_numbers_even_with_matching_hash(self):
        row, _, actual = self.sample()
        cases = [(-1, 'executor_opts'), (2**64, 'executor_opts'), (123.0, 'executor_opts'),
                 (1e300, 'executor_opts'), (float('nan'), 'nonfinite JSON'),
                 (float('inf'), 'nonfinite JSON')]
        for index, (number, error) in enumerate(cases):
            with self.subTest(number=number):
                self.output_path = self.root / f'number-{index}.json'
                actual['executor_opts']['core']['memory_limit'] = number
                encoded = json.dumps(actual['executor_opts'], sort_keys=True, separators=(',', ':')).encode()
                actual['program']['executor_opts_sha256'] = hashlib.sha256(encoded).hexdigest()
                self.catalog['program'] = dict(actual['program'])
                self.artifact(row, 'actual', actual)
                self.assertIsNone(self.run_cli(2, error))

    def test_actual_pin_input_source_and_public_disagreement_do_not_publish(self):
        row, _, original = self.sample()
        for field, change, error in [
            ('program', dict(PROGRAM, sdk_version='6.8.0'), 'sdk_version'),
            ('program', dict(PROGRAM, executor_opts_sha256='e' * 64), 'program'),
            ('program', dict(PROGRAM, elf_sha256='e' * 64), 'program'),
            ('program', dict(PROGRAM, measurement_policy='raw_gas'), 'measurement_policy'),
            ('input', dict(original['input'], byte_length=124), 'input identity'),
            ('exit_code', False, 'exit_code'),
            ('exit_code', 1, 'successful execute'),
            ('mode', 'prove', 'successful execute'),
            ('wall_time_ms', -1, 'wall_time_ms'),
            ('instructions', 1.0, 'instructions'),
            ('syscalls', 2**64, 'syscalls'),
            ('result', dict(original['result'], block_number=1), 'source'),
            ('result', dict(original['result'], gas_used=True), 'gas_used'),
            ('public_values', original['public_values'][:-2] + 'aa', 'public_values'),
            ('primary_workload_metric', dict(label='instructions', count=10), 'prover_gas'),
            ('primary_workload_metric', dict(label='prover_gas', count=True), 'count'),
        ]:
            with self.subTest(field=field, change=change):
                self.artifact(row, 'actual', dict(original, **{field: change}))
                self.assertIsNone(self.run_cli(2, error))

    def test_individually_valid_but_disagreeing_results_do_not_publish(self):
        row, _, actual = self.sample()
        actual['result']['transaction_count'] = 124
        actual['public_values'] = actual['public_values'][:-16] + '7c' + '00' * 7
        self.artifact(row, 'actual', actual)
        self.assertIsNone(self.run_cli(2, 'successful result/public_values disagree'))

    def test_tied_and_large_integer_samples_rank_without_float_rounding(self):
        for name, raw, actual in [('n1', 1, 2**64 - 3), ('n2', 1, 2**64 - 1),
                                  ('n3', 2, 2**64 - 2)]:
            self.sample(name, raw=raw, actual=actual)
        rank = self.run_cli()['populations']['natural']['models']['raw-unzen']['spearman']
        self.assertEqual(rank, {'sample_count': 3, 'score_distinct_count': 2,
                                'actual_distinct_count': 3, 'value': 0.0})

    def test_shared_garbage_public_values_do_not_publish(self):
        row, native, actual = self.sample()
        for body in (native['observations'], actual):
            body['public_values'] = '0x' + '00' * 112
        self.artifact(row, 'native', native)
        self.artifact(row, 'actual', actual)
        self.assertIsNone(self.run_cli(2, 'public_values'))

    def test_oracle_rejects_wrong_profile_body_total_and_counter_types(self):
        row, original, _ = self.sample(keys=1)
        for mutation in (
            lambda item: item.update(sum_of_block_pgu_equivalent='0913616'),
            lambda item: item.update(sum_of_block_pgu_equivalent='913615'),
            lambda item: item['blocks'][0].update(raw_unzen=True),
            lambda item: item['blocks'][0].update(access_list_linear_pgu_equivalent=0),
            lambda item: item['blocks'][0].update(raw_unzen=2),
        ):
            native = copy.deepcopy(original)
            mutation(native['profiles'][0])
            self.artifact(row, 'native', native)
            self.assertIsNone(self.run_cli(2, 'linear-key'))

    def test_output_no_clobber(self):
        self.sample()
        self.output_path.write_text('{"keep": 1}')
        self.assertEqual(self.run_cli(2, 'exists'), {'keep': 1})
        self.assertEqual(self.output_path.read_text(), '{"keep": 1}')


if __name__ == '__main__':
    unittest.main()
