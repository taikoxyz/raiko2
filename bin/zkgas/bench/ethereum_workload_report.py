#!/usr/bin/env python3
"""Join file-bound native Ethereum quotations and independent SP1 SDK execution reports."""
import argparse
from fractions import Fraction
import hashlib
from itertools import groupby
import json
import math
from pathlib import Path
import re
import struct
import sys

from artifacts import MAX_INPUT, exclusive_json, regular, require
from unzen_guard_collector_parity import digest, parse_json, record, unsigned
from unzen_guard_formula import FIELDS, POLICY, PROFILES, quote

SCOPE = 'ethereum-mainnet-execution-payload'
SDK_VERSION = '6.8.1'
MEASUREMENT_POLICY = 'sp1-sdk-6.8.1-executionreport-gas'
KINDS = ('natural', 'controlled')
MODELS = ('raw-unzen', *PROFILES)
SOURCE_FIELDS = ('chain_id', 'block_number', 'block_hash')
RESULT_FIELDS = (*SOURCE_FIELDS, 'state_root', 'gas_used', 'transaction_count')
PROGRAM_FIELDS = ('elf_sha256', 'sdk_version', 'executor_opts_sha256', 'measurement_policy')
TIMING_FIELDS = ('native_elapsed_ns', 'execution_elapsed_ns')
SP1_DIAGNOSTICS = ('wall_time_ms', 'instructions', 'syscalls')
ARTIFACT_FIELDS = ('path', 'sha256', 'byte_length')
INFINITY = 'infinity'


def read_bytes(path, limit):
    regular(path)
    with path.open('rb') as source:
        return source.read(limit + 1)


def read_artifact(root, ref):
    record(ref, ARTIFACT_FIELDS, 'artifact reference')
    require(digest(ref['sha256']), 'artifact sha256')
    length = ref['byte_length']
    require(type(length) is int and 0 < length <= MAX_INPUT, 'artifact byte_length limit')
    require(isinstance(ref['path'], str) and ref['path'].strip(), 'artifact path')
    relative = Path(ref['path'])
    require(not relative.is_absolute() and '..' not in relative.parts, 'artifact path must be relative')
    parent = (root / relative).parent.resolve()
    require(parent.is_relative_to(root), 'artifact path escapes the catalog directory')
    raw = read_bytes(parent / relative.name, length)
    require(len(raw) == length and hashlib.sha256(raw).hexdigest() == ref['sha256'],
            'artifact identity mismatch')
    try:
        return parse_json(raw)
    except ValueError as error:
        raise ValueError(f'invalid artifact JSON: {error}') from error


def validate_envelope(data, label):
    record(data, ('schema_version', 'execution_scope'), label)
    unsigned(data['schema_version'], 64, f'{label}.schema_version')
    require(data['schema_version'] == 1, f'{label}.schema_version must be 1')
    require(data['execution_scope'] == SCOPE, f'{label}.execution_scope')


def validate_program(program):
    record(program, PROGRAM_FIELDS, 'program identity fields', exact=True)
    for field in ('elf_sha256', 'executor_opts_sha256'):
        require(digest(program[field]), f'program.{field}')
    require(program['sdk_version'] == SDK_VERSION, 'program.sdk_version')
    require(program['measurement_policy'] == MEASUREMENT_POLICY, 'program.measurement_policy')
    return program


def validate_source(value, fields, label):
    record(value, fields, label, exact=True)
    for field in fields:
        if field in ('block_hash', 'state_root'):
            require(isinstance(value[field], str) and re.fullmatch('0x[0-9a-f]{64}', value[field]),
                    f'{label}.{field}')
        else:
            unsigned(value[field], 64, f'{label}.{field}')
    require(value['chain_id'] == 1, f'{label}.chain_id must be Ethereum mainnet')


def validate_result(data, source):
    record(data, ('result', 'public_values'), 'execution output')
    result = data['result']
    validate_source(result, RESULT_FIELDS, 'result')
    require(all(result[field] == source[field] for field in SOURCE_FIELDS), 'result source mismatch')
    # Bincode 1.3.3 fixed-width LE integers and Alloy B256 serialized as length-prefixed bytes.
    encoded = struct.pack(
        '<QQQ32sQ32sQQ', result['chain_id'], result['block_number'],
        32, bytes.fromhex(result['block_hash'][2:]), 32, bytes.fromhex(result['state_root'][2:]),
        result['gas_used'], result['transaction_count'],
    )
    require(data['public_values'] == '0x' + encoded.hex(), 'public_values do not encode the result')
    return result, data['public_values']


def validate_artifact(data, row, implementation):
    validate_envelope(data, implementation)
    record(data, ('implementation', 'input', 'executable'), implementation)
    require(data['implementation'] == implementation, 'implementation mismatch')
    value = data['input']
    record(value, ('sha256', 'byte_length'), 'input')
    unsigned(value['byte_length'], 64, 'input.byte_length')
    require((value['sha256'], value['byte_length']) == (row['input_sha256'], row['input_byte_length']),
            'input identity mismatch')
    record(data['executable'], ('sha256',), 'executable')
    require(digest(data['executable']['sha256']), 'executable.sha256')


def validate_profile(profile, raw, reserves):
    record(profile, ('profile', 'blocks', 'sum_of_block_pgu_equivalent'), 'profile')
    name, blocks, total = (profile[k] for k in ('profile', 'blocks', 'sum_of_block_pgu_equivalent'))
    require(name in PROFILES, 'invalid profile name')
    require(isinstance(blocks, list) and len(blocks) == 1, f'{name}.blocks')
    errors = profile.get('errors_by_block_index', {})
    record(errors, (), f'{name}.errors_by_block_index')
    require(errors.keys() <= {'0'}, f'{name}.errors_by_block_index')
    breakdown = blocks[0]
    if breakdown is None:
        require(total is None, f'{name} unavailable breakdown must have null sum')
    else:
        require(not errors and raw is not None and reserves is not None,
                f'{name} quote lacks error-free observations')
        try:
            expected = quote(raw, reserves, name)
        except ValueError as error:
            raise ValueError(f'{name} quote: {error}') from error
        record(breakdown, expected, f'{name} breakdown fields', exact=True)
        require(all(type(value) is int for value in breakdown.values()) and breakdown == expected,
                f'{name} quote formula mismatch')
        require(total == str(expected['total_pgu_equivalent']), f'{name} quote sum mismatch')
    return name, breakdown, errors


def validate_native(data, row):
    validate_artifact(data, row, 'ethereum-block-native')
    record(data, ('observations', 'profiles'), 'native')
    obs = data['observations']
    record(obs, ('collector', 'blocks', *TIMING_FIELDS), 'native observations')
    result, public_values = validate_result(obs, row['source'])
    for field in TIMING_FIELDS:
        unsigned(obs[field], 128, field)
    mode, blocks, profiles = obs['collector'], obs['blocks'], data['profiles']
    require(mode in ('reserves-only', 'disabled'), 'collector mode')
    require(isinstance(blocks, list) and len(blocks) == 1, 'native block count must be one')
    block = blocks[0]
    record(block, ('block_index', 'block_number', 'raw_unzen', 'reserves', 'reserves_error'), 'native block')
    for field in ('block_index', 'block_number'):
        unsigned(block[field], 64, f'native.{field}')
    require(block['block_index'] == 0 and block['block_number'] == result['block_number'],
            'native block identity mismatch')
    raw, reserves, error = (block[k] for k in ('raw_unzen', 'reserves', 'reserves_error'))
    require(error is None or isinstance(error, str), 'reserves_error')
    if raw is not None:
        unsigned(raw, 64, 'raw_unzen')
    if reserves is not None:
        require(error is None, 'reserves and reserves_error cannot coexist')
        record(reserves, FIELDS, 'reserves', exact=True)
        for field, value in reserves.items():
            unsigned(value, 64, f'reserves.{field}')
    quotes, errors = {}, {}
    require(isinstance(profiles, list), 'native profiles')
    if mode == 'disabled':
        require(not profiles and raw is None and reserves is None, 'disabled collector has observations')
    else:
        for profile in profiles:
            name, breakdown, profile_errors = validate_profile(profile, raw, reserves)
            require(name not in quotes, f'duplicate native profile {name}')
            quotes[name], errors[name] = breakdown, profile_errors
        require(quotes.keys() == set(PROFILES), 'native profiles must include both frozen profiles')
    return dict(result=result, public_values=public_values, raw_unzen=raw, collector=mode,
                native_timing_ns={field: obs[field] for field in TIMING_FIELDS},
                reserves_error=error, quotes=quotes, profile_errors=errors)


def validate_executor_option_numbers(value):
    # SDK 6.8.1 core and worker option numbers are u64 or usize.
    if isinstance(value, dict):
        children = value.values()
    elif isinstance(value, list):
        children = value
    else:
        if type(value) in (int, float):
            unsigned(value, 64, 'executor_opts numeric value must be u64')
        return
    for child in children:
        validate_executor_option_numbers(child)


def validate_actual(data, row, program):
    validate_artifact(data, row, 'ethereum-block-sp1')
    record(data, ('program', 'mode', 'exit_code', 'primary_workload_metric', *SP1_DIAGNOSTICS),
           'actual report')
    require(validate_program(data['program']) == program, 'actual program pin mismatch')
    options = data.get('executor_opts')
    record(options, (), 'actual.executor_opts must be an object')
    validate_executor_option_numbers(options)
    # Match the Rust host's recursively sorted compact serde_json UTF-8 encoding.
    canonical = json.dumps(options, sort_keys=True, separators=(',', ':'), ensure_ascii=False,
                           allow_nan=False).encode('utf-8')
    require(hashlib.sha256(canonical).hexdigest() == program['executor_opts_sha256'],
            'actual.executor_opts_sha256 does not match the executor_opts body')
    unsigned(data['exit_code'], 64, 'actual.exit_code')
    require(data['mode'] == 'execute' and data['exit_code'] == 0, 'expected successful execute mode')
    result, public_values = validate_result(data, row['source'])
    metric = data['primary_workload_metric']
    record(metric, ('label', 'count'), 'primary_workload_metric')
    require(metric['label'] == 'prover_gas', 'expected prover_gas primary workload metric')
    unsigned(metric['count'], 64, 'prover_gas count')
    for field in SP1_DIAGNOSTICS:
        unsigned(data[field], 64, f'actual.{field}')
    return dict(result=result, public_values=public_values, actual_pgu=metric['count'],
                actual_diagnostics={field: data[field] for field in SP1_DIAGNOSTICS})


def actual_to_quote(actual, score):
    if score:
        return Fraction(actual, score)
    return INFINITY if actual else None


def descriptive(value):
    return float(value) if isinstance(value, Fraction) else value


def evaluate_row(row, root, program):
    record(row, ('sample_id', 'kind', 'source', 'input_sha256', 'input_byte_length', 'native', 'actual'),
           'catalog row')
    require(isinstance(row['sample_id'], str) and row['sample_id'].strip(), 'invalid sample_id')
    require(row['kind'] in KINDS, 'invalid sample kind')
    validate_source(row['source'], SOURCE_FIELDS, 'source')
    input_hash, input_length = row['input_sha256'], row['input_byte_length']
    unavailable = []
    if input_hash is None:
        require(input_length is None and row['native'] is None and row['actual'] is None,
                'missing capture has downstream evidence or a byte length')
        unavailable.append('capture')
    else:
        require(digest(input_hash), 'input_sha256')
        unsigned(input_length, 64, 'input_byte_length')
        require(input_length > 0, 'input_byte_length must be positive')
    evidence = {}
    executable_sha256 = {}
    for role in ('native', 'actual'):
        if row[role] is None:
            unavailable.append(role)
            continue
        artifact = read_artifact(root, row[role])
        evidence[role] = (validate_native(artifact, row) if role == 'native' else
                          validate_actual(artifact, row, program))
        executable_sha256[role] = artifact['executable']['sha256']
    native, actual = (evidence.get(role, {}) for role in ('native', 'actual'))
    if native and actual:
        require(native['result'] == actual['result'] and native['public_values'] == actual['public_values'],
                'native and actual successful result/public_values disagree')
    models = {}
    for name in PROFILES:
        breakdown = native.get('quotes', {}).get(name)
        if breakdown is None:
            if native:
                unavailable.append(name)
            models[name] = None
            continue
        score, measured = breakdown['total_pgu_equivalent'], actual.get('actual_pgu')
        models[name] = dict(quote_pgu_equivalent=score, breakdown=breakdown,
                            shortfall_pgu=None if measured is None else max(0, measured - score),
                            actual_to_quote_ratio=None if measured is None else
                            descriptive(actual_to_quote(measured, score)))
    if native and native['raw_unzen'] is None:
        unavailable.append('raw-unzen')
    return dict(
        sample_id=row['sample_id'], kind=row['kind'], source=row['source'],
        input_sha256=input_hash, input_byte_length=input_length, native=row['native'], actual=row['actual'],
        complete=not unavailable, unavailable=unavailable, executable_sha256=executable_sha256,
        result=(native or actual).get('result'), public_values=(native or actual).get('public_values'),
        raw_unzen=native.get('raw_unzen'), collector=native.get('collector'),
        native_timing_ns=native.get('native_timing_ns'), reserves_error=native.get('reserves_error'),
        profile_errors=native.get('profile_errors'), models=models, actual_pgu=actual.get('actual_pgu'),
        actual_diagnostics=actual.get('actual_diagnostics'),
    )


def doubled_ranks(values):
    # Twice each midrank keeps ties and all correlation terms integral.
    ranks = {}
    index = 0
    for value, ties in groupby(sorted(values)):
        size = sum(1 for _ in ties)
        ranks[value] = 2 * index + size + 1
        index += size
    return ranks


def spearman(scores, actuals):
    score_ranks, actual_ranks = doubled_ranks(scores), doubled_ranks(actuals)
    count = len(scores)
    value = None
    if len(score_ranks) > 1 and len(actual_ranks) > 1:
        # Doubled ranks have mean count + 1, including when averaged over ties.
        x = [score_ranks[score] - count - 1 for score in scores]
        y = [actual_ranks[actual] - count - 1 for actual in actuals]
        value = sum(a * b for a, b in zip(x, y)) / math.sqrt(sum(a * a for a in x) * sum(b * b for b in y))
    return dict(sample_count=count, score_distinct_count=len(score_ranks),
                actual_distinct_count=len(actual_ranks), value=value)


def model_metrics(model, scores, actuals):
    metrics = dict(sample_count=len(scores), spearman=spearman(scores, actuals))
    if model == 'raw-unzen':
        return dict(metrics, score_unit='raw-unzen')
    errors = [actual - score for actual, score in zip(actuals, scores)]
    ratios = [actual_to_quote(actual, score) for actual, score in zip(actuals, scores)]
    finite = sorted(ratio for ratio in ratios if isinstance(ratio, Fraction))
    infinite = ratios.count(INFINITY)
    ratio_count = len(finite) + infinite
    actual_sum = sum(actuals)
    absolute_error = sum(abs(error) for error in errors)

    def percentile(percent):
        if not ratio_count:
            return None
        rank = (percent * ratio_count + 99) // 100
        return descriptive(finite[rank - 1]) if rank <= len(finite) else INFINITY

    return dict(
        metrics, score_unit='pgu-equivalent', underquote_count=sum(error > 0 for error in errors),
        worst_shortfall_pgu=max(0, max(errors)) if errors else None, zero_actual_count=actuals.count(0),
        ratio_sample_count=ratio_count, infinite_ratio_count=infinite, undefined_ratio_count=ratios.count(None),
        max_actual_to_quote_ratio=percentile(100), p95_actual_to_quote_ratio=percentile(95),
        p99_actual_to_quote_ratio=percentile(99),
        wape=dict(value=float(Fraction(absolute_error, actual_sum)) if actual_sum else None,
                  absolute_error_pgu=absolute_error, actual_sum_pgu=actual_sum, sample_count=len(scores)),
    )


def validate_operating_points(points):
    require(isinstance(points, list), 'operating_points must be a list')
    fields = ('name', 'model', 'limit', 'actual_capacity_pgu')
    normalized = []
    for point in points:
        record(point, fields, 'operating point')
        require(isinstance(point['name'], str) and point['name'].strip(), 'operating point name')
        require(point['model'] in MODELS, 'operating point model')
        for field, minimum in (('limit', 0), ('actual_capacity_pgu', 1)):
            require(type(point[field]) is int and point[field] >= minimum, f'operating point {field}')
        normalized.append({field: point[field] for field in fields})
    return normalized


def operating_point(point, scores, actuals):
    limit, capacity = point['limit'], point['actual_capacity_pgu']
    admitted = [actual for score, actual in zip(scores, actuals) if score <= limit]
    over_capacity = sum(actual > capacity for actual in actuals)
    dangerous = sum(actual > capacity for actual in admitted)
    maximum = max(admitted, default=None)
    return dict(
        point, sample_count=len(scores), admitted_count=len(admitted), over_capacity_count=over_capacity,
        dangerous_admit_count=dangerous,
        dangerous_admit_rate=float(Fraction(dangerous, over_capacity)) if over_capacity else None,
        max_admitted_actual_pgu=maximum,
        max_admitted_excess_pgu=max(0, maximum - capacity) if maximum is not None else None,
    )


def population(rows, points):
    complete = [row for row in rows if row['complete']]
    actuals = [row['actual_pgu'] for row in complete]
    scores = {'raw-unzen': [row['raw_unzen'] for row in complete]}
    scores.update({name: [row['models'][name]['quote_pgu_equivalent'] for row in complete] for name in PROFILES})
    return dict(
        row_count=len(rows), complete_count=len(complete),
        models={name: model_metrics(name, values, actuals) for name, values in scores.items()},
        operating_points=[operating_point(point, scores[point['model']], actuals) for point in points],
    )


def build_report(catalog_path):
    raw = read_bytes(catalog_path, MAX_INPUT)
    require(len(raw) <= MAX_INPUT, 'catalog JSON exceeds byte limit')
    catalog = parse_json(raw)
    validate_envelope(catalog, 'catalog')
    record(catalog, ('program', 'rows'), 'catalog')
    program = validate_program(catalog['program'])
    points = validate_operating_points(catalog.get('operating_points', []))
    require(isinstance(catalog['rows'], list), 'catalog rows must be a list')
    root = catalog_path.parent.resolve()
    rows, seen = [], set()
    for index, row in enumerate(catalog['rows']):
        try:
            item = evaluate_row(row, root, program)
            sample_id = item['sample_id']
            require(sample_id not in seen, f'duplicate sample_id {sample_id!r}')
            seen.add(sample_id)
            rows.append(item)
        except (ValueError, OSError) as error:
            raise ValueError(f'catalog row {index}: {error}') from error
    populations = {kind: population([row for row in rows if row['kind'] == kind], points) for kind in KINDS}
    return dict(
        schema_version=1, execution_scope=SCOPE, program=program, guard_formula=POLICY,
        catalog_identity=dict(sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw)),
        complete=bool(rows) and all(row['complete'] for row in rows), rows=rows, populations=populations,
        metric_population='same complete samples per kind for every model and operating point',
        operating_point_scope='diagnostic thresholds on observed Ethereum program samples',
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--catalog', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        report = build_report(args.catalog)
        exclusive_json(args.output, report)
    except (OSError, ValueError, RecursionError, RuntimeError) as error:
        parser.error(str(error))
    if not report['complete']:
        print('Ethereum workload campaign is incomplete; see report rows for unavailable evidence.', file=sys.stderr)
        return 2
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
