import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

BENCH = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BENCH))
import test_unzen_guard_collector_parity as examples


class CrossExecutableTests(unittest.TestCase):
    def test_legacy_single_hash_reference_cannot_be_used_as_comparison(self):
        fixture = examples.CollectorParityTests()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        manifest = fixture.evidence()
        del manifest['reference_executable_sha256']
        with self.assertRaisesRegex(ValueError, 'legacy single-hash.*reference_executable_sha256'):
            fixture.build(manifest)

    def test_role_bound_sources(self):
        fixture = examples.CollectorParityTests()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        reference = 'a' * 64
        fixture.reports['full-shadow']['executable']['sha256'] = reference
        for mode in ('disabled', 'reserves-only'):
            del fixture.reports[mode]['observations']['blocks'][0]['full_model_node_pgu']
        manifest = dict(fixture.evidence(), reference_executable_sha256=reference)
        result = fixture.build(manifest)
        self.assertEqual(result['reference_executable_sha256'], reference)
        self.assertEqual(result['passed_samples'], 1)
        for mode in fixture.reports:
            original = fixture.reports[mode]['executable']['sha256']
            fixture.reports[mode]['executable']['sha256'] = examples.EXE if mode == 'full-shadow' else reference
            changed = dict(fixture.evidence(), reference_executable_sha256=reference)
            self.assertEqual(fixture.build(changed)['mismatch_samples'], 1)
            fixture.reports[mode]['executable']['sha256'] = original
        for overrides in ({'reference_executable_sha256': 'A' * 64}, {'extra': True}):
            with self.assertRaises(ValueError):
                fixture.build(dict(manifest, **overrides))


class FormulaTests(unittest.TestCase):
    def test_isolated_tariffs_both_profiles_and_sum_of_ceilings(self):
        import unzen_guard_formula as f
        zero = dict.fromkeys(examples.RESERVES, 0)
        for field, tariff in zip(examples.RESERVES, (572936, 8192, 913612, 384, 96, 128, 384, 128, 128, 384)):
            for profile in f.PROFILES:
                with self.subTest(field=field, profile=profile):
                    price = 0 if field == 'raw_access_list_storage_keys' and profile == 'pair-aware' else tariff
                    self.assertEqual(f.quote(0, dict(zero, **{field: 1}), profile)['total_pgu_equivalent'], price)
        blocks = [dict(raw_unzen=42, reserves=zero, attempted_reserves=dict(zero, account_cache_work_units=1))] * 2
        self.assertEqual(f.proposal(blocks, 'linear-key')['sum_of_block_pgu_equivalent'], '336')
        self.assertEqual(f.proposal(blocks, 'linear-key', 'attempted_reserves')['sum_of_block_pgu_equivalent'], '592')
        self.assertEqual(f.quote(84, zero, 'linear-key')['total_pgu_equivalent'], 335)
        self.assertEqual(f.quote(8514368607, zero, 'linear-key')['total_pgu_equivalent'], 33858680912)

    def test_unavailable_and_overflow(self):
        import unzen_guard_formula as f
        zero = dict.fromkeys(examples.RESERVES, 0)
        for bad in (False, 1.0, -1, 2**64):
            with self.assertRaises(ValueError):
                f.quote(bad, zero, 'pair-aware')
            with self.assertRaises(ValueError):
                f.quote(0, dict(zero, account_cache_work_units=bad), 'pair-aware')
        for bad in (None, {}, dict(zero, extra=0), dict(zero, successful_ecmul_work_units=2**64-1)):
            with self.assertRaises(ValueError):
                f.quote(0, bad, 'linear-key')
        with self.assertRaises(ValueError):
            f.quote(2**64-1, zero, 'linear-key')
        self.assertEqual(f.quote(0, dict(zero, raw_access_list_storage_keys=2**64-1),
                                 'pair-aware')['total_pgu_equivalent'], 0)


class CorpusTests(unittest.TestCase):
    def test_published_manifest_is_accepted_by_file_only_reader_or_requires_sharding(self):
        import unzen_guard_corpus as driver
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            fixture = examples.CollectorParityTests()
            self.addCleanup(fixture.doCleanups)
            fixture.setUp()
            manifest = fixture.evidence()
            output = root / 'manifest.json'
            length = len((json.dumps(manifest, sort_keys=True, indent=2) + '\n').encode())
            with patch.object(driver.parity, 'MAX_MANIFEST', length - 1):
                with self.assertRaisesRegex(ValueError, 'shard'):
                    driver.publish_manifest(output, manifest)
                self.assertFalse(output.exists())
            with patch.object(driver.parity, 'MAX_MANIFEST', length):
                driver.publish_manifest(output, manifest)
                raw = driver.bounded(output, length)
                self.assertEqual(driver.parity.parse_json(raw), manifest)

    def test_driver_rejects_self_reference_before_reading_or_creating_artifacts(self):
        from argparse import Namespace
        import unzen_guard_corpus as driver
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            args = Namespace(catalog=root / 'missing-catalog', reference_manifest=root / 'missing-reference',
                             candidate=root / 'missing-candidate', candidate_sha256='a' * 64,
                             reference_sha256='a' * 64, reference_manifest_sha256=None, output=root / 'attempt')
            with self.assertRaisesRegex(ValueError, 'distinct'):
                driver.execute(args)
            self.assertFalse(args.output.exists())

    def test_driver_rejects_changed_reference_manifest_bytes_before_creating_output(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            candidate = root / 'candidate'
            candidate.write_bytes(b'candidate')
            reference_pin = 'a' * 64
            profile = 'evm-gas-only'
            sample = dict(input_sha256='b' * 64, canonical_byte_length=1)
            catalog = root / 'catalog.json'
            catalog.write_text(json.dumps(dict(schema_version=1, execution_profile=profile,
                                               rows=[dict(sample, input={})])))
            manifest = root / 'reference.json'
            reference = dict(schema_version=1, execution_profile=profile, native_executable_sha256=reference_pin,
                             samples=[dict(sample, mode_reports=dict.fromkeys(examples.MODES), failure=None)])
            pinned = json.dumps(reference).encode()
            manifest.write_bytes(pinned + b'\n')
            attempt = root / 'attempt'
            command = [sys.executable, str(BENCH / 'unzen_guard_corpus.py'), '--catalog', str(catalog),
                       '--reference-manifest', str(manifest), '--candidate', str(candidate),
                       '--candidate-sha256', hashlib.sha256(candidate.read_bytes()).hexdigest(),
                       '--reference-sha256', reference_pin, '--execution-profile', profile,
                       '--output', str(attempt), '--reference-manifest-sha256', hashlib.sha256(pinned).hexdigest()]
            result = subprocess.run(command, capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 2)
            self.assertIn(b'reference manifest identity', result.stderr)
            self.assertFalse(attempt.exists())

    def test_actual_stages_bind_candidate_continue_after_bad_gzip_and_exclude_other_runners(self):
        import gzip
        from argparse import Namespace
        from unittest.mock import patch
        import unzen_guard_corpus as driver
        import unzen_guard_formula as formula
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            rows, samples = [], []
            pin = 'a' * 64
            for name in ('bad', 'good'):
                raw = name.encode()
                key = driver.sha(raw)
                encoded = raw if name == 'bad' else gzip.compress(raw)
                (base / name).write_bytes(encoded)
                rows.append(dict(input_sha256=key, canonical_byte_length=len(raw),
                            input=dict(path=name, sha256=driver.sha(encoded), byte_length=len(encoded), compression='gzip')))
                report = examples.native('full-shadow')
                report.update(guest_input_sha256=key, canonical_guest_input_bytes=len(raw))
                report['executable']['sha256'] = pin
                report['profiles'] = [formula.proposal(report['observations']['blocks'], p) for p in formula.PROFILES]
                ref = json.dumps(report).encode()
                (base / f'{name}.json').write_bytes(ref)
                sources = dict.fromkeys(examples.MODES)
                sources['full-shadow'] = dict(path=f'{name}.json', sha256=driver.sha(ref), byte_length=len(ref))
                samples.append(dict(input_sha256=key, canonical_byte_length=len(raw), mode_reports=sources, failure=None))
            profile = 'evm-gas-only'
            catalog, manifest = base / 'catalog', base / 'reference'
            catalog.write_text(json.dumps(dict(schema_version=1, rows=rows, execution_profile=profile)))
            manifest.write_text(json.dumps(dict(schema_version=1, samples=samples, execution_profile=profile,
                                           native_executable_sha256=pin)))
            candidate = base / 'candidate'
            for n in range(2):
                candidate.write_bytes(bytes([n]))
                args = Namespace(catalog=catalog, reference_manifest=manifest, candidate=candidate,
                                 candidate_sha256=driver.sha(candidate.read_bytes()), reference_sha256=pin,
                                 reference_manifest_sha256=driver.sha(manifest.read_bytes()) if n else None,
                                 execution_profile=profile, output=base / f'attempt-{n}')
                def fake_run(command, folder, stage, limits, growing):
                    self.assertEqual(Path(command[2]).read_bytes(), b'good')
                    report = examples.native(stage)
                    report.update(guest_input_sha256=driver.sha(b'good'), canonical_guest_input_bytes=4)
                    report['executable']['sha256'] = args.candidate_sha256
                    if stage == 'reserves-only':
                        report['profiles'] = [formula.proposal(report['observations']['blocks'], p)
                                              for p in formula.PROFILES]
                    Path(command[-1]).write_text(json.dumps(report))
                with patch.object(driver.process_guard, 'run', side_effect=fake_run) as mock:
                    self.assertEqual(driver.execute(args), 2)
                    self.assertEqual([call.args[2] for call in mock.call_args_list], ['disabled', 'reserves-only'])
                    with self.assertRaises(FileExistsError):
                        driver.execute(args)
                result = json.loads((args.output / 'parity.json').read_bytes())
                attempt = json.loads((args.output / 'attempt.json').read_bytes())
                self.assertEqual(attempt['reference_manifest_sha256'], driver.sha(manifest.read_bytes()))
                self.assertEqual(result['native_executable_sha256'], args.candidate_sha256)
                self.assertEqual((result['passed_samples'], result['unavailable_samples']), (1, 1))
                self.assertEqual(json.loads((args.output / 'formula.json').read_bytes())['checked_blocks'], 1)


class AdditionalFileInterfaces(unittest.TestCase):
    def test_required_native_e2e_fails_when_binary_environment_is_missing(self):
        env = dict(os.environ)
        for name in ('ZKGAS_FIXTURE_BIN', 'ZKGAS_NATIVE_BIN'):
            env.pop(name, None)
        result = subprocess.run([sys.executable, str(BENCH / 'tests' / 'test_native_e2e.py')],
                                env=env, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b'ZKGAS_FIXTURE_BIN', result.stderr)
        self.assertIn(b'ZKGAS_NATIVE_BIN', result.stderr)

    def test_failed_gzip_file_sync_never_publishes_or_removes_source(self):
        import unzen_guard_corpus as driver
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            report = root / 'report.json'
            report.write_bytes(b'{"value": 1}\n')
            with patch('os.fsync', side_effect=OSError('file sync failed')):
                with self.assertRaisesRegex(OSError, 'file sync failed'):
                    driver.retain_report(report, root)
            self.assertEqual(report.read_bytes(), b'{"value": 1}\n')
            self.assertEqual(list(root.iterdir()), [report])

    def test_failed_gzip_directory_sync_retains_source(self):
        import gzip
        import stat
        import unzen_guard_corpus as driver
        from unittest.mock import patch
        fsync = os.fsync

        def fail_directory_sync(fd):
            if stat.S_ISDIR(os.fstat(fd).st_mode):
                raise OSError('directory sync failed')
            fsync(fd)

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            report = root / 'report.json'
            report.write_bytes(b'{"value": 1}\n')
            with patch('os.fsync', side_effect=fail_directory_sync):
                with self.assertRaisesRegex(OSError, 'directory sync failed'):
                    driver.retain_report(report, root)
            self.assertEqual(report.read_bytes(), b'{"value": 1}\n')
            self.assertEqual(gzip.decompress(report.with_suffix('.json.gz').read_bytes()), report.read_bytes())

    def test_failed_json_encoding_never_publishes_partial_output(self):
        from artifacts import exclusive_json
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'report.json'
            with self.assertRaises(ValueError):
                exclusive_json(path, {'invalid': float('nan')})
            self.assertFalse(path.exists())
            self.assertEqual(list(path.parent.iterdir()), [])

    def test_program_request_selection_binds_exact_bytes_and_contains_paths(self):
        from select_program_request import select
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / 'catalog.json'
            data = b'{"schema_version": 1}\n'
            (root / 'case.json').write_bytes(data)
            case = dict(sample_id='case-1', request_path='case.json',
                        request_sha256=hashlib.sha256(data).hexdigest(), role='fixture')
            def catalog(*cases):
                path.write_text(json.dumps(dict(schema_version=1, cases=cases)))
            catalog(case)
            self.assertEqual(select(path, 'case-1'), data)
            for cases in ((case, case), (dict(case, request_path='../case.json'),),
                          (dict(case, request_sha256='f'*64),)):
                catalog(*cases)
                with self.assertRaises(ValueError):
                    select(path, 'case-1')

    def test_sp1_join_binds_actual_to_native_input_output_and_program(self):
        from compare_sp1_sample import compare
        native = examples.native('reserves-only')
        options = dict(memory_limit=24 * 1024**3, trace_chunk_slots=5, gas_trace_chunk_slots=2,
                       gas_trace_chunk_threshold=134217728, minimal_trace_chunk_threshold=16777216,
                       shard_size=1 << 24, sharding_threshold=dict(element_threshold=402653184, height_threshold=4194304),
                       global_dependencies_opt=False, recompute_gkr_trace=False,
                       retained_events_presets=['Bls12381Field', 'Bn254Field', 'Poseidon2', 'Sha256', 'U256Ops'])
        options_hash = hashlib.sha256(json.dumps(options, sort_keys=True, separators=(',', ':')).encode()).hexdigest()
        pins = dict(native_executable_sha256=examples.EXE, executable_sha256='a'*64, elf_sha256='b'*64,
                    program_manifest_sha256='c'*64, manifest_sha256='d'*64, cargo_lock_sha256='e'*64,
                    executor_opts_sha256=options_hash, guest_input_sha256=examples.INPUT)
        program = dict(schema_version=1, execution_profile='evm-gas-only', sp1_sdk_version='6.3.0',
                       elf_sha256=pins['elf_sha256'])
        sample = dict(pins, schema_version=1, stage='local_explicit_input_sp1_gas_estimator',
                      execution_profile='evm-gas-only', sp1_execution_engine='gas-estimator',
                      sp1_sdk_version='6.3.0', sp1_core_executor_version='6.3.0',
                      sp1_core_executor_runner_version='6.3.0', measurement_policy='sp1-6.3-streaming-v1',
                      exit_code=0, executor_opts=options, guest_input_bincode_length=100, prover_gas=10,
                      execution_report={'exit_code': 0, 'gas': 191}, public_values=native['observations']['public_output'])
        args = (program, pins['program_manifest_sha256'], pins)
        # Corrupt a correctly priced report while retaining consistent totals.
        native['profiles'][0]['blocks'][0]['total_pgu_equivalent'] += 1
        native['profiles'][0]['sum_of_block_pgu_equivalent'] = '1193'
        with self.assertRaisesRegex(ValueError, 'formula mismatch'):
            compare(native, sample, *args)
        import unzen_guard_formula as formula
        native['profiles'] = [formula.proposal(native['observations']['blocks'], p) for p in formula.PROFILES]
        self.assertEqual(compare(native, sample, *args)['proposal_actual_pgu'], 10)
        for mismatch in (dict(executable_sha256='f'*64), dict(elf_sha256='f'*64), dict(exit_code=False),
                         dict(prover_gas=191), dict(public_values='0x'+'a'*64), dict(guest_input_bincode_length=101),
                         dict(execution_profile='legacy-unzen'), dict(executor_opts=dict(options, shard_size=10)),
                         dict(cargo_lock_sha256='f'*64), dict(sp1_sdk_version='6.8.1')):
            with self.assertRaises(ValueError):
                compare(native, dict(sample, **mismatch), *args)
