#!/usr/bin/env python3
"""Compare hash-bound Disabled, Full Shadow and reserve-only native reports.

This file-only tool checks collector conformance on opened evidence. It neither
executes inputs nor certifies workload accuracy or proving throughput. Frozen
integer tariffs are independently recomputed for both reserve-bearing reports.
"""
import argparse
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import zlib

from artifacts import exclusive_json, regular, require
from unzen_guard_formula import check_report

MODES = ('disabled', 'full-shadow', 'reserves-only')
PROFILES = ('linear-key', 'pair-aware')
MAX_MANIFEST = 4 * 1024 * 1024
MAX_REPORT = 8 * 1024 * 1024
MAX_SOURCES = 256 * 1024 * 1024
MAX_SAMPLES = 10_000
RESERVES = frozenset((
    'successful_ecmul_work_units', 'effective_access_list_items', 'raw_access_list_storage_keys',
    'access_list_same_low32_pairs', 'access_list_other_key_pairs', 'access_list_address_pairs',
    'storage_journal_work_units', 'account_journal_work_units', 'account_cache_work_units',
    'storage_transition_work_units',
))
BREAKDOWN = frozenset((
    'raw_unzen', 'converted_unzen_pgu_equivalent', 'ecmul_pgu_equivalent',
    'access_list_linear_pgu_equivalent', 'access_list_pairs_pgu_equivalent',
    'access_list_pgu_equivalent', 'containers_pgu_equivalent', 'total_pgu_equivalent',
))


def unsigned(value, bits, field):
    require(type(value) is int and 0 <= value < 1 << bits, field)


def digest(value):
    return isinstance(value, str) and re.fullmatch('[0-9a-f]{64}', value) is not None


def record(value, fields, field, exact=False):
    require(isinstance(value, dict) and set(fields) <= value.keys(), field)
    require(not exact or set(value) == set(fields), field)


def json_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, 'duplicate JSON key')
        result[key] = value
    return result


def parse_json(raw):
    return json.loads(raw, object_pairs_hook=json_object,
                      parse_constant=lambda _: (_ for _ in ()).throw(ValueError('nonfinite JSON')))


def validate_manifest(data):
    fields = {'schema_version', 'execution_profile', 'native_executable_sha256', 'samples'}
    if isinstance(data, dict) and 'reference_executable_sha256' in data:
        fields.add('reference_executable_sha256')
        require(digest(data['reference_executable_sha256']), 'manifest reference executable hash')
    record(data, fields, 'invalid manifest', exact=True)
    require(type(data['schema_version']) is int and data['schema_version'] == 1, 'manifest schema')
    require(data['execution_profile'] in ('legacy-unzen', 'evm-gas-only'), 'manifest execution profile')
    require(digest(data['native_executable_sha256']), 'manifest executable hash')
    if 'reference_executable_sha256' in data:
        require(data['reference_executable_sha256'] != data['native_executable_sha256'],
                'candidate and reference executable hashes must be distinct')
    samples = data['samples']
    require(isinstance(samples, list) and 1 <= len(samples) <= MAX_SAMPLES, 'sample count limit')
    seen, total = set(), 0
    for row in samples:
        record(row, ('input_sha256', 'canonical_byte_length', 'mode_reports', 'failure'),
               'invalid sample', exact=True)
        key = row['input_sha256']
        require(digest(key), 'input hash')
        require(key not in seen, 'duplicate canonical input')
        seen.add(key)
        unsigned(row['canonical_byte_length'], 64, 'canonical input length')
        require(0 < row['canonical_byte_length'] <= 512 * 1024 * 1024, 'canonical input length limit')
        require(row['failure'] is None or isinstance(row['failure'], str) and row['failure'].strip(),
                'invalid failure annotation')
        record(row['mode_reports'], MODES, 'invalid mode reports', exact=True)
        for ref in row['mode_reports'].values():
            if ref is None:
                continue
            record(ref, ('path', 'sha256', 'byte_length'), 'invalid source reference')
            require(isinstance(ref['path'], str) and ref['path'].strip(), 'source path')
            require(digest(ref['sha256']), 'source hash')
            unsigned(ref['byte_length'], 64, 'source byte length')
            require(ref['byte_length'] <= MAX_REPORT, 'encoded source limit')
            compression = ref.get('compression', 'none')
            require(compression in ('none', 'gzip'), 'source compression')
            expected = {'path', 'sha256', 'byte_length'}
            if 'compression' in ref:
                expected.add('compression')
            total += ref['byte_length']
            if compression == 'gzip':
                expected.update(('decoded_sha256', 'decoded_byte_length'))
                require(digest(ref.get('decoded_sha256')), 'decoded source hash')
                unsigned(ref.get('decoded_byte_length'), 64, 'decoded source byte length')
                require(ref['decoded_byte_length'] <= MAX_REPORT, 'decoded source limit')
                total += ref['decoded_byte_length']
            require(set(ref) == expected, 'invalid source reference fields')
            require(total <= MAX_SOURCES, 'cumulative source limit')


def read_source(base, ref):
    """Read one bounded source; exceptions are sanitized before reporting paths."""
    path = base / ref['path']
    regular(path)
    with path.open('rb') as source:
        raw = source.read(ref['byte_length'] + 1)
    require(len(raw) == ref['byte_length'] and hashlib.sha256(raw).hexdigest() == ref['sha256'],
            'source identity')
    if ref.get('compression') == 'gzip':
        with gzip.GzipFile(fileobj=io.BytesIO(raw), mode='rb') as source:
            raw = source.read(ref['decoded_byte_length'] + 1)
        require(len(raw) == ref['decoded_byte_length']
                and hashlib.sha256(raw).hexdigest() == ref['decoded_sha256'], 'decoded identity')
    return parse_json(raw)


def counters(value, fields, name):
    record(value, fields, name, exact=True)
    for field in fields:
        unsigned(value[field], 64, f'{name}.{field}')


def validate_report(data, row, manifest, mode):
    record(data, ('schema_version', 'scope', 'unit', 'kind', 'executable', 'guest_input_sha256',
                  'canonical_guest_input_bytes', 'observations', 'profiles'), 'report')
    require(type(data['schema_version']) is int and data['schema_version'] == 1, 'schema_version')
    for field, expected in (('scope', 'node_committed'), ('unit', 'sp1_pgu_equivalent'),
                            ('kind', 'native_collector_experiment')):
        require(data[field] == expected, field)
    record(data['executable'], ('sha256',), 'executable')
    expected = manifest['native_executable_sha256']
    if mode == 'full-shadow':
        expected = manifest.get('reference_executable_sha256', expected)
    require(data['executable']['sha256'] == expected, 'executable.sha256')
    if mode == 'full-shadow':
        # The pinned historical executable predates the implementation label.
        require(data.get('implementation') is None, 'legacy full-shadow implementation role')
    else:
        require(data.get('implementation') == 'standalone-unzen-guard', 'implementation role')
    require(data['guest_input_sha256'] == row['input_sha256'], 'guest_input_sha256')
    unsigned(data['canonical_guest_input_bytes'], 64, 'canonical_guest_input_bytes')
    require(data['canonical_guest_input_bytes'] == row['canonical_byte_length'], 'canonical_guest_input_bytes')
    obs = data['observations']
    record(obs, ('collector', 'execution_profile', 'public_output', 'native_elapsed_ns', 'blocks'), 'observations')
    require(obs['collector'] == mode, 'observations.collector')
    require(obs['execution_profile'] == manifest['execution_profile'], 'observations.execution_profile')
    require(isinstance(obs['public_output'], str)
            and re.fullmatch('0x[0-9a-f]{64}', obs['public_output']), 'observations.public_output')
    unsigned(obs['native_elapsed_ns'], 128, 'observations.native_elapsed_ns')
    blocks = obs['blocks']
    require(isinstance(blocks, list) and blocks, 'observations.blocks')
    previous = None
    for index, block in enumerate(blocks):
        name = f'observations.blocks[{index}]'
        record(block, ('block_index', 'block_number', 'raw_unzen',
                       'reserves', 'attempted_reserves'), name)
        for field in ('block_index', 'block_number', 'raw_unzen'):
            unsigned(block[field], 64, f'{name}.{field}')
        require(block['block_index'] == index, f'{name}.block_index')
        require(previous is None or block['block_number'] == previous + 1, f'{name}.block_number')
        previous = block['block_number']
        if mode == 'full-shadow':
            unsigned(block.get('full_model_node_pgu'), 128, f'{name}.full_model_node_pgu')
        else:
            require(block.get('full_model_node_pgu') is None, f'{name}.full_model_node_pgu')
        attempted = block.get('attempted_transaction_count')
        if mode == 'disabled':
            require(attempted is None, f'{name}.attempted_transaction_count')
        elif mode != 'full-shadow' or 'attempted_transaction_count' in block:
            unsigned(attempted, 64, f'{name}.attempted_transaction_count')
        for field in ('reserves', 'attempted_reserves'):
            if mode == 'disabled':
                require(block[field] is None, f'{name}.{field}')
            else:
                counters(block[field], RESERVES, f'{name}.{field}')
    profiles = data['profiles']
    require(isinstance(profiles, list), 'profiles')
    if mode == 'disabled':
        require(not profiles, 'profiles')
        return
    require(len(profiles) == len(PROFILES), 'profiles.length')
    seen = set()
    for profile in profiles:
        record(profile, ('profile', 'blocks', 'sum_of_block_pgu_equivalent'), 'profiles')
        name = profile['profile']
        require(isinstance(name, str) and name in PROFILES and name not in seen, 'profiles.names')
        seen.add(name)
        require(isinstance(profile['blocks'], list) and len(profile['blocks']) == len(blocks),
                f'profiles.{name}.blocks')
        for index, block in enumerate(profile['blocks']):
            counters(block, BREAKDOWN, f'profiles.{name}.blocks[{index}]')
            require(block['raw_unzen'] == blocks[index]['raw_unzen'],
                    f'profiles.{name}.blocks[{index}].raw_unzen')
        total = profile['sum_of_block_pgu_equivalent']
        require(isinstance(total, str) and re.fullmatch('0|[1-9][0-9]{0,38}', total), f'profiles.{name}.sum')
        require(int(total) < 1 << 128 and int(total) == sum(
            block['total_pgu_equivalent'] for block in profile['blocks']), f'profiles.{name}.sum')


def compare_reports(reports):
    mismatches = []
    original = reports['full-shadow']['observations']
    length = len(original['blocks'])
    comparable = all(len(report['observations']['blocks']) == length for report in reports.values())
    for mode in ('disabled', 'reserves-only'):
        obs = reports[mode]['observations']
        if obs['public_output'] != original['public_output']:
            mismatches.append(f'{mode}.public_output')
        if len(obs['blocks']) != length:
            mismatches.append(f'{mode}.blocks.length')
        for index, (expected, actual) in enumerate(zip(original['blocks'], obs['blocks'])):
            fields = ('block_index', 'block_number', 'raw_unzen')
            if mode == 'reserves-only':
                fields += ('reserves', 'attempted_reserves')
                if 'attempted_transaction_count' in expected:
                    fields += ('attempted_transaction_count',)
            for field in fields:
                if expected[field] != actual[field]:
                    mismatches.append(f'{mode}.blocks[{index}].{field}')
    left = {profile['profile']: profile for profile in reports['full-shadow']['profiles']}
    right = {profile['profile']: profile for profile in reports['reserves-only']['profiles']}
    for name in PROFILES:
        if left[name] != right[name]:
            mismatches.append(f'reserves-only.profiles.{name}')
    return mismatches, length if comparable else 0


def build_report(manifest, base):
    """Compare declared reports without trusting absent observations as zero."""
    validate_manifest(manifest)
    require('reference_executable_sha256' in manifest,
            'legacy single-hash manifests are unsupported for comparison; supply reference_executable_sha256')
    rows = []
    for sample in manifest['samples']:
        reports, identities, unavailable, mismatches = {}, {}, [], []
        for mode, ref in sample['mode_reports'].items():
            identities[mode] = None if ref is None else {key: value for key, value in ref.items() if key != 'path'}
            if ref is None:
                unavailable.append(f'{mode}:missing_report')
                continue
            try:
                data = read_source(Path(base), ref)
            except (OSError, ValueError, EOFError, RecursionError, zlib.error):
                unavailable.append(f'{mode}:source_unavailable_or_invalid')
                continue
            try:
                validate_report(data, sample, manifest, mode)
                if mode != 'disabled':
                    check_report(data)
            except (ValueError, RecursionError) as error:
                mismatches.append(f'{mode}.{error}')
                continue
            reports[mode] = data
        if sample['failure'] is not None:
            unavailable.append('annotated_run_failure')
        compared = 0
        if len(reports) == len(MODES):
            differences, compared = compare_reports(reports)
            mismatches.extend(differences)
        count_comparison = 'complete' if len(reports) == len(MODES) and all(
            'attempted_transaction_count' in block
            for block in reports['full-shadow']['observations']['blocks']) else 'unavailable'
        status = 'unavailable' if unavailable else 'mismatch' if mismatches else 'passed'
        rows.append(dict(input_sha256=sample['input_sha256'], canonical_byte_length=sample['canonical_byte_length'],
                         status=status, compared_blocks=compared,
                         attempted_transaction_count_comparison=count_comparison,
                         attempted_transaction_count_unavailable_reason=(None if count_comparison == 'complete'
                             else 'historical_reference_omits_count' if len(reports) == len(MODES)
                             else 'missing_or_invalid_reports'),
                         mismatches=sorted(set(mismatches)),
                         unavailable=unavailable, mode_reports=identities))
    counts = {status: sum(row['status'] == status for row in rows)
              for status in ('passed', 'mismatch', 'unavailable')}
    count_complete = sum(row['attempted_transaction_count_comparison'] == 'complete' for row in rows)
    return dict(schema_version=1, execution_profile=manifest['execution_profile'],
                attempted_transaction_count_coverage=dict(
                    status='complete' if count_complete == len(rows) else 'incomplete',
                    complete_samples=count_complete, unavailable_samples=len(rows) - count_complete),
                native_executable_sha256=manifest['native_executable_sha256'],
                **{k: manifest[k] for k in ('reference_executable_sha256',) if k in manifest},
                status='complete' if counts['passed'] == len(rows) else 'incomplete',
                sample_count=len(rows), passed_samples=counts['passed'], mismatch_samples=counts['mismatch'],
                unavailable_samples=counts['unavailable'], compared_blocks=sum(row['compared_blocks'] for row in rows),
                passed_blocks=sum(row['compared_blocks'] for row in rows if row['status'] == 'passed'), samples=rows,
                scope='Native collector conformance on opened evidence; no workload or throughput certification.')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--manifest', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        regular(args.manifest)
        with args.manifest.open('rb') as source:
            raw = source.read(MAX_MANIFEST + 1)
        require(len(raw) <= MAX_MANIFEST, 'manifest byte limit')
        report = build_report(parse_json(raw), args.manifest.parent)
        report['manifest_identity'] = dict(sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw))
        exclusive_json(args.output, report)
    except (OSError, ValueError, RecursionError) as error:
        parser.error(str(error))
    return 0 if report['status'] == 'complete' else 2


if __name__ == '__main__':
    raise SystemExit(main())
