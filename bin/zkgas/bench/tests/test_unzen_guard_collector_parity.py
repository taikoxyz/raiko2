"""File contracts and mode-isolation checks for the native collector comparison."""
from copy import deepcopy
import gzip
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
TOOL = BENCH / 'unzen_guard_collector_parity.py'
MODES = ('disabled', 'full-shadow', 'reserves-only')
INPUT = '1' * 64
EXE = '2' * 64
REFERENCE_EXE = 'a' * 64
RESERVES = (
    'successful_ecmul_work_units', 'effective_access_list_items', 'raw_access_list_storage_keys',
    'access_list_same_low32_pairs', 'access_list_other_key_pairs', 'access_list_address_pairs',
    'storage_journal_work_units', 'account_journal_work_units', 'account_cache_work_units',
    'storage_transition_work_units',
)


def subject():
    assert TOOL.is_file(), 'collector parity report tool is missing'
    spec = importlib.util.spec_from_file_location('collector_parity_subject', TOOL)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def native(mode):
    reserves = dict.fromkeys(RESERVES, 0)
    reserves['storage_journal_work_units'] = 3
    attempted = dict(reserves, account_cache_work_units=7)
    block = dict(block_index=0, block_number=123, raw_unzen=10,
                 full_model_node_pgu=20 if mode == 'full-shadow' else None,
                 attempted_transaction_count=None if mode == 'disabled' else 2,
                 reserves=reserves if mode != 'disabled' else None,
                 attempted_reserves=attempted if mode != 'disabled' else None)
    breakdown = dict(raw_unzen=10, converted_unzen_pgu_equivalent=40,
                     ecmul_pgu_equivalent=0, access_list_linear_pgu_equivalent=0,
                     access_list_pairs_pgu_equivalent=0, access_list_pgu_equivalent=0,
                     containers_pgu_equivalent=1152, total_pgu_equivalent=1192)
    profiles = [dict(profile=name, blocks=[dict(breakdown)], sum_of_block_pgu_equivalent='1192')
                for name in ('linear-key', 'pair-aware')] if mode != 'disabled' else []
    return dict(schema_version=1, scope='node_committed', unit='sp1_pgu_equivalent',
                kind='native_collector_experiment',
                implementation=None if mode == 'full-shadow' else 'standalone-unzen-guard',
                executable={'sha256': REFERENCE_EXE if mode == 'full-shadow' else EXE},
                guest_input_sha256=INPUT, canonical_guest_input_bytes=100,
                observations=dict(collector=mode, execution_profile='evm-gas-only',
                                  public_output='0x' + '3' * 64, native_elapsed_ns=1,
                                  blocks=[block]), profiles=profiles)


class CollectorParityTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.reports = {mode: native(mode) for mode in MODES}

    def evidence(self, compression=False):
        refs = {}
        for mode, data in self.reports.items():
            raw = (json.dumps(data, sort_keys=True) + '\n').encode()
            encoded = gzip.compress(raw, mtime=0) if compression else raw
            name = mode + ('.json.gz' if compression else '.json')
            (self.root / name).write_bytes(encoded)
            refs[mode] = dict(path=name, sha256=hashlib.sha256(encoded).hexdigest(), byte_length=len(encoded))
            if compression:
                refs[mode].update(compression='gzip', decoded_sha256=hashlib.sha256(raw).hexdigest(),
                                  decoded_byte_length=len(raw))
        return dict(schema_version=1, execution_profile='evm-gas-only', native_executable_sha256=EXE,
                    reference_executable_sha256=REFERENCE_EXE, samples=[dict(input_sha256=INPUT, canonical_byte_length=100,
                                  mode_reports=refs, failure=None)])

    def build(self, data=None):
        return subject().build_report(self.evidence() if data is None else data, self.root)

    def test_success_compares_both_receipt_scopes_profiles_and_blocks(self):
        result = self.build()
        self.assertEqual((result['passed_samples'], result['passed_blocks']), (1, 1))
        self.assertEqual((result['mismatch_samples'], result['unavailable_samples']), (0, 0))
        self.assertEqual(result['attempted_transaction_count_coverage'],
                         dict(status='complete', complete_samples=1, unavailable_samples=0))
        self.assertEqual(result['samples'][0]['status'], 'passed')
        self.assertNotIn(str(self.root), json.dumps(result))

    def test_matching_but_wrong_quotes_are_rejected_for_each_reserve_mode(self):
        initial = deepcopy(self.reports)
        for modes in (('full-shadow',), ('reserves-only',), ('full-shadow', 'reserves-only')):
            with self.subTest(modes=modes):
                self.reports = deepcopy(initial)
                for mode in modes:
                    for profile in self.reports[mode]['profiles']:
                        profile['blocks'][0]['total_pgu_equivalent'] += 1
                        profile['sum_of_block_pgu_equivalent'] = '1193'
                result = self.build()
                self.assertEqual(result['mismatch_samples'], 1)
                self.assertTrue(any('formula mismatch' in x for x in result['samples'][0]['mismatches']))

    def test_self_reference_and_wrong_implementation_roles_are_rejected(self):
        data = self.evidence()
        data['reference_executable_sha256'] = EXE
        with self.assertRaisesRegex(ValueError, 'distinct'):
            self.build(data)
        for mode in MODES:
            original = self.reports[mode]['implementation']
            self.reports[mode]['implementation'] = 'standalone-unzen-guard' if mode == 'full-shadow' else 'full-model-reference'
            self.assertEqual(self.build()['mismatch_samples'], 1)
            self.reports[mode]['implementation'] = original

    def test_legacy_reference_missing_attempt_count_is_explicitly_unavailable(self):
        del self.reports['full-shadow']['observations']['blocks'][0]['attempted_transaction_count']
        result = self.build()
        self.assertEqual(result['passed_samples'], 1)
        self.assertEqual(result['samples'][0]['attempted_transaction_count_comparison'], 'unavailable')
        self.assertEqual(result['attempted_transaction_count_coverage'],
                         dict(status='incomplete', complete_samples=0, unavailable_samples=1))
        self.assertEqual(result['samples'][0]['attempted_transaction_count_unavailable_reason'],
                         'historical_reference_omits_count')

    def test_missing_candidate_attempt_count_is_a_mismatch(self):
        del self.reports['reserves-only']['observations']['blocks'][0]['attempted_transaction_count']
        self.assertEqual(self.build()['mismatch_samples'], 1)

    def test_attempted_transaction_count_is_compared(self):
        self.reports['reserves-only']['observations']['blocks'][0]['attempted_transaction_count'] += 1
        self.assertEqual(self.build()['mismatch_samples'], 1)

    def test_timing_and_profile_order_are_not_semantic_differences(self):
        self.reports['reserves-only']['observations']['native_elapsed_ns'] = 99999
        self.reports['reserves-only']['profiles'].reverse()
        self.assertEqual(self.build()['passed_samples'], 1)

    def test_attempted_work_must_not_be_lost_or_folded_into_committed(self):
        block = self.reports['reserves-only']['observations']['blocks'][0]
        block['attempted_reserves'] = deepcopy(block['reserves'])
        result = self.build()
        self.assertEqual(result['mismatch_samples'], 1)
        self.assertTrue(any('attempted_reserves' in field for field in result['samples'][0]['mismatches']))

    def test_semantic_mutations_are_mismatches_not_passes(self):
        mutations = (
            lambda r: r['observations'].update(public_output='0x' + '4' * 64),
            lambda r: r.update(unit='raw_unzen'),
            lambda r: r.update(scope='attempted'),
            lambda r: r.update(guest_input_sha256='4' * 64),
            lambda r: r['executable'].update(sha256='4' * 64),
            lambda r: r.update(canonical_guest_input_bytes=101),
            lambda r: r['observations'].update(collector='full-shadow'),
            lambda r: r['observations'].update(execution_profile='legacy-unzen'),
            lambda r: r['observations']['blocks'][0].update(block_number=124),
            lambda r: r['observations']['blocks'][0].update(block_index=1),
            lambda r: r['observations']['blocks'][0].update(raw_unzen=11),
            lambda r: r['observations']['blocks'][0].update(reserves=None),
            lambda r: r['observations']['blocks'][0]['reserves'].pop('storage_journal_work_units'),
            lambda r: r['observations']['blocks'][0].update(full_model_node_pgu=0),
            lambda r: r['profiles'][0]['blocks'][0].update(containers_pgu_equivalent=4),
            lambda r: r['profiles'][0].update(sum_of_block_pgu_equivalent='15'),
            lambda r: r['profiles'].append(deepcopy(r['profiles'][0])),
        )
        for mutate in mutations:
            with self.subTest(mutate=mutate):
                self.reports = {mode: native(mode) for mode in MODES}
                mutate(self.reports['reserves-only'])
                result = self.build()
                self.assertEqual(result['passed_samples'], 0)
                self.assertEqual(result['mismatch_samples'], 1)

    def test_disabled_absence_and_full_node_observation_are_required(self):
        self.reports['disabled']['observations']['blocks'][0]['reserves'] = dict.fromkeys(RESERVES, 0)
        self.assertEqual(self.build()['mismatch_samples'], 1)
        self.reports = {mode: native(mode) for mode in MODES}
        self.reports['full-shadow']['observations']['blocks'][0]['full_model_node_pgu'] = None
        self.assertEqual(self.build()['mismatch_samples'], 1)

    def test_boolean_and_negative_observations_are_rejected(self):
        for field, value in [('block_number', True), ('raw_unzen', -1), ('raw_unzen', 1 << 64)]:
            with self.subTest(field=field, value=value):
                self.reports = {mode: native(mode) for mode in MODES}
                self.reports['reserves-only']['observations']['blocks'][0][field] = value
                self.assertEqual(self.build()['mismatch_samples'], 1)

    def test_multiple_blocks_preserve_order_count_and_attempted_receipts(self):
        for data in self.reports.values():
            blocks = data['observations']['blocks']
            blocks.append(dict(deepcopy(blocks[0]), block_index=1, block_number=124))
            for profile in data['profiles']:
                profile['blocks'].append(deepcopy(profile['blocks'][0]))
                profile['sum_of_block_pgu_equivalent'] = '2384'
        self.assertEqual(self.build()['passed_blocks'], 2)
        self.reports['reserves-only']['observations']['blocks'][1]['attempted_reserves']['account_cache_work_units'] = 9
        result = self.build()
        self.assertEqual(result['passed_blocks'], 0)
        self.assertIn('reserves-only.blocks[1].attempted_reserves', result['samples'][0]['mismatches'])
        self.reports['disabled']['observations']['blocks'].pop()
        result = self.build()
        self.assertEqual(result['compared_blocks'], 0)
        self.assertIn('disabled.blocks.length', result['samples'][0]['mismatches'])

    def test_missing_reports_and_failed_runs_are_unavailable(self):
        for how in ('null', 'missing', 'bad_hash', 'annotated'):
            data = self.evidence()
            if how == 'null':
                data['samples'][0]['mode_reports']['disabled'] = None
            elif how == 'missing':
                (self.root / 'disabled.json').unlink()
            elif how == 'bad_hash':
                data['samples'][0]['mode_reports']['disabled']['sha256'] = '0' * 64
            else:
                data['samples'][0]['failure'] = 'process guard timeout'
            with self.subTest(how=how):
                result = self.build(data)
                self.assertEqual(result['unavailable_samples'], 1)
                self.assertEqual(result['passed_samples'], 0)

    def test_gzip_sources_bind_encoded_and_decoded_identities(self):
        data = self.evidence(compression=True)
        self.assertEqual(self.build(data)['passed_samples'], 1)
        data['samples'][0]['mode_reports']['disabled']['decoded_sha256'] = '0' * 64
        self.assertEqual(self.build(data)['unavailable_samples'], 1)
        data = self.evidence(compression=True)
        data['samples'][0]['mode_reports']['disabled']['decoded_byte_length'] -= 1
        self.assertEqual(self.build(data)['unavailable_samples'], 1)
        data = self.evidence(compression=True)
        data['samples'][0]['mode_reports']['disabled']['sha256'] = '0' * 64
        self.assertEqual(self.build(data)['unavailable_samples'], 1)

    def test_malformed_gzip_and_invalid_json_are_unavailable(self):
        for payload, compressed in [(b'not gzip', True), (b'{invalid', False)]:
            data = self.evidence(compression=compressed)
            ref = data['samples'][0]['mode_reports']['disabled']
            (self.root / ref['path']).write_bytes(payload)
            ref.update(sha256=hashlib.sha256(payload).hexdigest(), byte_length=len(payload))
            self.assertEqual(self.build(data)['unavailable_samples'], 1)

    def test_corrupted_deflate_is_unavailable_and_other_samples_still_compare(self):
        data = self.evidence(compression=True)
        payload = bytes.fromhex('1f8b08000000000002ff07') + bytes(8)
        ref = data['samples'][0]['mode_reports']['disabled']
        (self.root / ref['path']).write_bytes(payload)
        ref.update(sha256=hashlib.sha256(payload).hexdigest(), byte_length=len(payload))
        second = deepcopy(data['samples'][0]);second['input_sha256'] = '5' * 64
        for mode in MODES:
            report = native(mode);report['guest_input_sha256'] = second['input_sha256']
            raw = json.dumps(report).encode();name = f'valid-{mode}.json'
            (self.root / name).write_bytes(raw)
            second['mode_reports'][mode] = dict(path=name, sha256=hashlib.sha256(raw).hexdigest(),
                                               byte_length=len(raw))
        data['samples'].append(second)
        result = self.build(data)
        self.assertEqual((result['sample_count'], result['unavailable_samples'], result['passed_samples']), (2, 1, 1))

    def test_invalid_manifest_fails_before_opening_any_source(self):
        for field, value in [('schema_version', True), ('execution_profile', 'unknown'),
                             ('native_executable_sha256', 'bad')]:
            data = self.evidence();data[field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.build(data)
        data = self.evidence();data['samples'].append(deepcopy(data['samples'][0]))
        with self.assertRaisesRegex(ValueError, 'duplicate'):
            self.build(data)
        data = self.evidence();data['samples'][0]['canonical_byte_length'] = True
        with self.assertRaises(ValueError):
            self.build(data)
        data = self.evidence();data['samples'][0]['mode_reports']['disabled']['byte_length'] = 8 * 1024 * 1024 + 1
        with self.assertRaisesRegex(ValueError, 'limit'):
            self.build(data)
        data = self.evidence(compression=True)
        data['samples'][0]['mode_reports']['disabled']['decoded_byte_length'] = 8 * 1024 * 1024 + 1
        with self.assertRaisesRegex(ValueError, 'limit'):
            self.build(data)

    def test_declared_cumulative_source_budget_is_enforced(self):
        data = self.evidence()
        data['samples'] = [deepcopy(data['samples'][0]) for _ in range(11)]
        for i, row in enumerate(data['samples']):
            row['input_sha256'] = f'{i:064x}'
            for ref in row['mode_reports'].values():
                ref['byte_length'] = 8 * 1024 * 1024
        with self.assertRaisesRegex(ValueError, 'limit'):
            self.build(data)

    def test_failed_annotation_is_retained_without_disclosing_local_paths(self):
        data = self.evidence()
        data['samples'][0]['failure'] = f'failed to open {self.root}/private-source.json'
        result = self.build(data)
        self.assertEqual(result['unavailable_samples'], 1)
        self.assertNotIn(str(self.root), json.dumps(result))

    def test_source_json_duplicate_keys_do_not_become_a_pass(self):
        data = self.evidence()
        raw = b'{"schema_version":1,"schema_version":1}'
        (self.root / 'disabled.json').write_bytes(raw)
        data['samples'][0]['mode_reports']['disabled'].update(
            sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw))
        self.assertEqual(self.build(data)['unavailable_samples'], 1)

    def test_cli_hashes_manifest_preserves_existing_output_and_reports_partial(self):
        manifest = self.root / 'manifest.json';output = self.root / 'result.json'
        raw = (json.dumps(self.evidence()) + '\n\n').encode();manifest.write_bytes(raw)
        command = [sys.executable, str(TOOL), '--manifest', str(manifest), '--output', str(output)]
        result = subprocess.run(command, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        original = output.read_bytes()
        self.assertEqual(json.loads(original)['manifest_identity'],
                         dict(sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw)))
        result = subprocess.run(command, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(output.read_bytes(), original)
        data = self.evidence();data['samples'][0]['mode_reports']['disabled'] = None
        manifest.write_text(json.dumps(data));command[-1] = str(self.root / 'partial.json')
        self.assertEqual(subprocess.run(command, capture_output=True, timeout=10).returncode, 2)

    def test_cli_invalid_manifest_rejects_before_creating_output(self):
        manifest = self.root / 'manifest.json';output = self.root / 'invalid-output.json'
        command = [sys.executable, str(TOOL), '--manifest', str(manifest), '--output', str(output)]
        manifest.write_text('{"schema_version":1,"schema_version":1}')
        self.assertNotEqual(subprocess.run(command, capture_output=True, timeout=10).returncode, 0)
        self.assertFalse(output.exists())
        data = self.evidence();data['samples'] = []
        manifest.write_text(json.dumps(data))
        self.assertNotEqual(subprocess.run(command, capture_output=True, timeout=10).returncode, 0)
        self.assertFalse(output.exists())


if __name__ == '__main__':
    unittest.main()
