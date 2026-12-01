#!/usr/bin/env python3
"""Summarize opened Unzen guard measurements from normalized, joined evidence."""
import argparse
from bisect import bisect_right
from collections import defaultdict
import hashlib
from pathlib import Path
import re
import zlib

from artifacts import MAX_INPUT, exclusive_json, regular, require
import unzen_guard_collector_parity as parity
import unzen_guard_formula as formula

PROGRAM = {
    'elf_sha256': 'b76baf2e0f3fa3fe6f8a20fe53dbf82f58601ed14b370dfc0f8d31db2069e034',
    'sdk_version': '6.3.0',
    'execution_profile': 'evm-gas-only',
}
GAS_LIMIT = 30_000_000
ACTUAL_BAR = 3_600_000_000
PRIORITY_GAP = 2_000_000_000
# Each reference threshold is in the corresponding model's score unit.
MODELS = {
    'unzen': ('raw Unzen', 64, 100_000_000),
    'node': ('PGU', 128, 3_600_000_000),
    'linear': ('PGU-equivalent', 64, 3_600_000_000),
    'pair_aware': ('PGU-equivalent', 64, 3_600_000_000),
}
KINDS = ('controlled', 'natural_actual_only', 'history_quote_only', 'calibration_control')
POPULATIONS = (*KINDS[1:], 'eligible_controlled', 'controlled_multiblock',
               'controlled_unqualified_gas', 'controlled_over_gas', 'controlled_missing_actual')
SAMPLE_FIELDS = {'input_sha256', 'sample_id', 'families', 'fixture_ids', 'kind', 'block_count',
                 'gas_qualification', 'block_gas_used', 'actual_pgu', 'failure',
                 *(f'{model}_per_block' for model in MODELS if model != 'node')}


def unsigned(value, bits, field):
    require(type(value) is int and 0 <= value < 1 << bits, f'{field} must be a u{bits} integer')


def nonempty_string(value):
    return isinstance(value, str) and bool(value.strip())


def hex_digest(value, digits):
    return isinstance(value, str) and re.fullmatch(rf'[0-9a-f]{{{digits}}}', value) is not None


def record(value, fields, field):
    require(isinstance(value, dict) and fields <= value.keys(), f'incomplete {field} record')


def validate_sample(sample):
    record(sample, SAMPLE_FIELDS, 'sample')
    require(hex_digest(sample['input_sha256'], 64), 'invalid input_sha256')
    require(nonempty_string(sample['sample_id']), 'empty sample_id')
    require(sample['kind'] in KINDS, 'invalid sample kind')
    for field in ('families', 'fixture_ids'):
        values = sample[field]
        require(isinstance(values, list) and all(map(nonempty_string, values))
                and len(values) == len(set(values)), f'{field} must contain unique nonempty strings')
    count = sample['block_count']
    unsigned(count, 64, 'block_count')
    require(count > 0, 'block_count must be positive')
    gas = sample['gas_qualification']
    require(gas in ('receipt_qualified', 'unknown'), 'invalid gas_qualification')
    require(gas != 'receipt_qualified' or sample['block_gas_used'] is not None,
            'receipt-qualified sample requires block gas used')
    arrays = {'block_gas_used': 64, **{f'{m}_per_block': bits for m, (_, bits, _) in MODELS.items()}}
    for field, bits in arrays.items():
        values = sample.get(field)
        if values is not None:
            require(isinstance(values, list) and len(values) == count, f'{field} must match block_count')
            for value in values:
                unsigned(value, bits, field)
    if sample['actual_pgu'] is not None:
        require(sample['kind'] != 'history_quote_only', 'history samples must be quote-only')
        unsigned(sample['actual_pgu'], 128, 'actual_pgu')
    require(sample['failure'] is None or nonempty_string(sample['failure']), 'invalid failure reason')


def validate(data, expected_program):
    record(data, {'schema_version', 'program', 'candidate_reth_revision', 'sources', 'samples'}, 'evidence')
    require(type(data['schema_version']) is int and data['schema_version'] == 1, 'unsupported schema_version')
    require(isinstance(expected_program, dict) and expected_program.keys() == PROGRAM.keys()
            and hex_digest(expected_program['elf_sha256'], 64)
            and nonempty_string(expected_program['sdk_version'])
            and expected_program['execution_profile'] in ('evm-gas-only', 'legacy-unzen'),
            'invalid expected program')
    require(data['program'] == expected_program, 'evidence program identity mismatch')
    require(hex_digest(data['candidate_reth_revision'], 40), 'invalid candidate_reth_revision')
    require(isinstance(data['sources'], list), 'sources must be an array')
    for source in data['sources']:
        record(source, {'role', 'sha256', 'byte_length'}, 'source')
        require(nonempty_string(source['role']), 'empty source role')
        require(hex_digest(source['sha256'], 64), 'invalid source sha256')
        unsigned(source['byte_length'], 64, 'source byte_length')
    require(isinstance(data['samples'], list), 'samples must be an array')
    seen = set()
    for sample in data['samples']:
        validate_sample(sample)
        if 'program' in sample:
            require(sample['program'] == expected_program, 'mixed sample program identity')
        for field, value in expected_program.items():
            require(sample.get(field, value) == value, 'mixed sample program identity')
        digest = sample['input_sha256']
        require(digest not in seen, f'duplicate canonical input {digest}')
        seen.add(digest)


def population(sample):
    if sample['kind'] != 'controlled':
        return sample['kind']
    if sample['block_count'] != 1:
        return 'controlled_multiblock'
    if sample['gas_qualification'] != 'receipt_qualified':
        return 'controlled_unqualified_gas'
    if sample['block_gas_used'][0] > GAS_LIMIT:
        return 'controlled_over_gas'
    if sample['actual_pgu'] is None:
        return 'controlled_missing_actual'
    return 'eligible_controlled'


def population_report(samples):
    actuals = [row['actual_pgu'] for row in samples if row['actual_pgu'] is not None]
    return dict(samples=len(samples), blocks=sum(row['block_count'] for row in samples),
                measured_proposals=len(actuals), unmeasured_proposals=len(samples) - len(actuals),
                max_proposal_actual_pgu=max(actuals, default=None))


def input_hashes(rows):
    return sorted(row['input_sha256'] for row in rows)


def literal_gap(rows, field):
    positive = [(row['actual_pgu'] - row[field][0], row) for row in rows
                if row['actual_pgu'] > row[field][0]]
    largest = max((gap for gap, _ in positive), default=None)
    priority = [row for gap, row in positive if gap > PRIORITY_GAP]
    return dict(positive_count=len(positive), max_positive_pgu=largest,
                max_positive_inputs=input_hashes(row for gap, row in positive if gap == largest),
                above_priority_count=len(priority), above_priority_inputs=input_hashes(priority))


def family_report(samples, eligible):
    models = {}
    for model, (unit, _, _) in MODELS.items():
        field = f'{model}_per_block'
        available = [row for row in eligible if row.get(field) is not None]
        all_available = sum(row.get(field) is not None for row in samples)
        models[model] = dict(unit=unit, available=len(available), unavailable=len(eligible) - len(available),
                             total_available=all_available, total_unavailable=len(samples) - all_available,
                             literal_gap=None if model == 'unzen' else literal_gap(available, field))
    return dict(samples=len(samples), eligible_samples=len(eligible), models=models)


def capacity_points(rows, field, thresholds):
    """Sweep sorted inclusive thresholds, admitting every score tie together."""
    points = {}
    count = above = 0
    maximum = None
    at_or_below = sum(row['actual_pgu'] <= ACTUAL_BAR for row in rows)
    for threshold in sorted(thresholds):
        while count < len(rows) and rows[count][field][0] <= threshold:
            actual = rows[count]['actual_pgu']
            maximum = actual if maximum is None else max(maximum, actual)
            above += actual > ACTUAL_BAR
            count += 1
        points[threshold] = dict(admitted_count=count, max_actual_pgu=maximum,
                                 admitted_above_actual_bar=above,
                                 rejected_at_or_below_actual_bar=at_or_below - (count - above))
    return points


def model_report(model, unit, reference, eligible, history):
    field = f'{model}_per_block'
    rows = sorted((row for row in eligible if row.get(field) is not None),
                  key=lambda row: row[field][0])
    history_quotes = [row[field] for row in history if row.get(field) is not None]
    blocks = sorted(score for quote in history_quotes for score in quote)
    proposals = sorted(max(quote) for quote in history_quotes)
    complete = bool(history) and len(proposals) == len(history)
    retaining_threshold = blocks[-1] if complete else None
    scores = {row[field][0] for row in rows}
    frontier_thresholds = scores | {reference}
    # History coverage can increase while measured admission stays constant.
    # Keep the largest integer before each score change, then reach all known
    # history in the final interval if its maximum exceeds the other thresholds.
    frontier_thresholds.update(score - 1 for score in scores if score > 0)
    if blocks:
        frontier_thresholds.add(max(max(frontier_thresholds), blocks[-1]))
    if retaining_threshold is not None:
        frontier_thresholds.add(retaining_threshold)

    first_violation = next((row[field][0] for row in rows if row['actual_pgu'] > ACTUAL_BAR), None)
    if not rows:
        status = 'no_available_capacity_observations'
        safe_threshold = evaluated_threshold = None
    elif first_violation is None:
        status = 'no_observed_violation'
        safe_threshold = None
        # Evaluate at the largest observed score across capacity and history.
        evaluated_threshold = max(rows[-1][field][0], blocks[-1] if blocks else 0)
    elif first_violation == 0:
        status = 'no_nonnegative_threshold'
        safe_threshold = evaluated_threshold = None
    else:
        status = 'first_observed_violation'
        safe_threshold = evaluated_threshold = first_violation - 1
    # -1 is an empty prefix for unsigned scores, used when no threshold can be evaluated.
    evaluated_prefix = -1 if evaluated_threshold is None else evaluated_threshold
    capacities = capacity_points(rows, field, frontier_thresholds | {evaluated_prefix})

    def point(threshold):
        return dict(threshold=threshold, capacity=capacities[threshold],
                    history=dict(admitted_blocks=bisect_right(blocks, threshold),
                                 admitted_proposals=bisect_right(proposals, threshold)))

    reference_point = point(reference)
    reference_point['admitted_inputs'] = input_hashes(rows[:capacities[reference]['admitted_count']])
    evaluated = point(evaluated_prefix)
    return dict(
        unit=unit, available=len(rows), unavailable=len(eligible) - len(rows),
        reference=reference_point,
        history=dict(complete=complete, minimum_retaining_threshold=retaining_threshold,
                     available_proposals=len(proposals), unavailable_proposals=len(history) - len(proposals),
                     available_blocks=len(blocks),
                     unavailable_blocks=sum(row['block_count'] for row in history) - len(blocks),
                     at_minimum=None if retaining_threshold is None else point(retaining_threshold)),
        frontier=[point(threshold) for threshold in sorted(frontier_thresholds)],
        observed_safe=dict(status=status, threshold=safe_threshold, evaluated_threshold=evaluated_threshold,
                           first_violating_score=first_violation,
                           capacity=evaluated['capacity'], history=evaluated['history']),
    )


def load_guard_reports(path):
    regular(path)
    with path.open('rb') as source:
        raw = source.read(parity.MAX_MANIFEST + 1)
    require(len(raw) <= parity.MAX_MANIFEST, 'collector manifest byte limit')
    manifest = parity.parse_json(raw)
    parity.validate_manifest(manifest)
    reports = {}
    for row in manifest['samples']:
        ref = row['mode_reports']['reserves-only']
        if ref is None:
            continue
        report = parity.read_source(path.parent, ref)
        parity.validate_report(report, row, manifest, 'reserves-only')
        formula.check_report(report)
        reports[row['input_sha256']] = report
    return reports, dict(sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw))


def validate_guard_quotes(samples, reports):
    quoted = [row for row in samples if any(row.get(m + '_per_block') is not None
                                           for m in ('linear', 'pair_aware'))]
    if reports is None:
        return dict(status='unavailable', checked_samples=0, quoted_samples=len(quoted),
                    reason='No collector receipts supplied; guard quotes are unverified.')
    for row in quoted:
        receipt = reports.get(row['input_sha256'])
        require(receipt is not None, 'missing collector receipt for supplied guard quote')
        require(receipt['guest_input_sha256'] == row['input_sha256'], 'collector input identity')
        blocks = receipt['observations']['blocks']
        require(len(blocks) == row['block_count'], 'collector block count')
        require(row['unzen_per_block'] == [block['raw_unzen'] for block in blocks], 'raw Unzen mismatch')
        formula.check_report(receipt)
        profiles = {profile['profile']: profile for profile in receipt['profiles']}
        for model, profile in (('linear', 'linear-key'), ('pair_aware', 'pair-aware')):
            supplied = row.get(model + '_per_block')
            expected = [block['total_pgu_equivalent'] for block in profiles[profile]['blocks']]
            require(supplied is None or supplied == expected, f'{model} quote mismatch')
    return dict(status='complete', checked_samples=len(quoted), quoted_samples=len(quoted),
                policy=formula.POLICY)


def build_report(data: dict, expected_program=PROGRAM, guard_reports=None) -> dict:
    """Report capacity only for measured, receipt-qualified controlled single blocks."""
    expected_program = PROGRAM if expected_program is None else expected_program
    validate(data, expected_program)
    if guard_reports is not None:
        for receipt in guard_reports.values():
            require(receipt['observations']['execution_profile'] == expected_program['execution_profile'],
                    'collector execution profile mismatch')
    verification = validate_guard_quotes(data['samples'], guard_reports)
    groups = {name: [] for name in POPULATIONS}
    families = defaultdict(list)
    samples = data['samples']
    for sample in samples:
        groups[population(sample)].append(sample)
        for family in sample['families']:
            families[family].append(sample)
    eligible = groups['eligible_controlled']
    history = groups['history_quote_only']
    eligible_inputs = {row['input_sha256'] for row in eligible}
    return dict(
        schema_version=1, program=dict(data['program']), candidate_reth_revision=data['candidate_reth_revision'],
        sources=[dict(source) for source in data['sources']],
        gas_limit_evm=GAS_LIMIT, actual_bar_pgu=ACTUAL_BAR, priority_gap_pgu=PRIORITY_GAP,
        sample_count=len(samples), formula_verification=verification,
        populations={name: population_report(rows) for name, rows in groups.items()},
        failures=[{field: row[field] for field in ('input_sha256', 'sample_id', 'failure')}
                  for row in sorted(samples, key=lambda row: row['input_sha256']) if row['failure'] is not None],
        overall=family_report(samples, eligible),
        families={name: family_report(rows, [row for row in rows if row['input_sha256'] in eligible_inputs])
                  for name, rows in sorted(families.items())},
        models={model: model_report(model, unit, reference, eligible, history)
                for model, (unit, _, reference) in MODELS.items()},
        frontier_scope='Measured workload breakpoints and interval endpoints from opened data.',
        scope=('Retrospective observations from opened data. Observed safe thresholds describe this '
               'measured sample only. Actual PGU remains at proposal scope. Historical admission '
               'uses quote-only per-block scores. Each model uses its own score unit. '
               'Guard quote arithmetic is verified only when formula_verification is complete.'),
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--expected-program', type=Path, help='JSON containing elf_sha256, sdk_version and execution_profile')
    parser.add_argument('--collector-manifest', type=Path,
                        help='Hash-bound native reserves-only receipts for quote recomputation')
    parser.add_argument('--input', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        regular(args.input)
        with args.input.open('rb') as source:
            raw = source.read(MAX_INPUT + 1)
        require(len(raw) <= MAX_INPUT, 'normalized JSON exceeds byte limit')
        expected = PROGRAM
        if args.expected_program:
            regular(args.expected_program)
            with args.expected_program.open('rb') as source:
                binding = source.read(65537)
            require(len(binding) <= 65536, 'program manifest exceeds byte limit')
            expected = parity.parse_json(binding)
        guard_reports, collector_identity = None, None
        if args.collector_manifest is not None:
            guard_reports, collector_identity = load_guard_reports(args.collector_manifest)
        report = build_report(parity.parse_json(raw), expected, guard_reports)
        if collector_identity is not None:
            report['collector_manifest_identity'] = collector_identity
        if args.expected_program:
            report['expected_program_manifest'] = dict(sha256=hashlib.sha256(binding).hexdigest(),
                                                       byte_length=len(binding))
        report['normalized_input'] = dict(sha256=hashlib.sha256(raw).hexdigest(), byte_length=len(raw))
        exclusive_json(args.output, report)
    except (OSError, ValueError, EOFError, RecursionError, zlib.error) as error:
        parser.error(str(error))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
