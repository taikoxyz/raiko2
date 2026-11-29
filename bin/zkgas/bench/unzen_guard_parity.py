#!/usr/bin/env python3
"""Compare Rust reserve quotes with the frozen independent Python counterfactual.

This checks implementation parity on already opened observations. It does not fit
prices, replay guest inputs, measure workload, or establish an unopened holdout.
"""
import argparse
from fractions import Fraction
import hashlib
from itertools import zip_longest
import json
from pathlib import Path

import targeted_unzen as oracle
from artifacts import exclusive_json, require

MAX_FILE_BYTES = 256 * 1024 * 1024
MAX_LINE_BYTES = 4 * 1024 * 1024


def file_sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as source:
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def decimal(value):
    require(type(value) is str and value and value.isascii() and value.isdecimal(),
            'expected decimal integer string')
    return int(value)


def read_json(path):
    require(path.is_file() and path.stat().st_size <= MAX_FILE_BYTES, 'unbounded reference file')
    return oracle._json(path.read_bytes())


def records(path):
    require(path.is_file() and path.stat().st_size <= MAX_FILE_BYTES, 'unbounded JSONL file')
    with path.open('rb') as source:
        count = 0
        while raw := source.readline(MAX_LINE_BYTES + 1):
            require(len(raw) <= MAX_LINE_BYTES, 'JSONL record limit exceeded')
            count += 1
            require(count <= 10_000, 'JSONL row limit exceeded')
            record = raw.rstrip(b'\r\n')
            require(record, 'empty JSONL record')
            yield record, oracle._json(record)


def compare(quotes, rust_quotes, profile_path, frozen_report_path):
    profile = read_json(profile_path)
    frozen = read_json(frozen_report_path)
    require(frozen['baseline_id'] == profile['baseline_id'], 'reference profile/report mismatch')
    conversion = frozen['conversion']['ratio']
    scale = Fraction(conversion['numerator'], conversion['denominator'])
    indexed = {row['guest_input_sha256']: row for row in frozen['rows']}
    require(len(indexed) == len(frozen['rows']), 'duplicate frozen report input')
    expected_profile = 'pair-aware' if profile['tariffs']['access_list_key_pgu'] == 0 else 'linear-key'
    seen, frozen_seen = set(), set()
    blocks = 0
    for pair in zip_longest(records(quotes), records(rust_quotes)):
        require(all(item is not None for item in pair), 'source/Rust row count mismatch')
        (raw, source), (_, rust) = pair
        key = source['key']['guest_input_sha256']
        require(key not in seen, 'duplicate source canonical input')
        seen.add(key)
        require(rust['key'] == source['key'], 'quote key mismatch')
        require(rust['schema_version'] == 1, 'Rust schema mismatch')
        require(rust['profile'] == expected_profile, 'Rust profile mismatch')
        require(rust['source_model_id'] == profile['comparison_model_id'] == source['quote']['model_id'], 'source model mismatch')
        require(rust['source_execution_profile'] == source.get('execution_profile', 'legacy-unzen')
                == source['quote'].get('execution_profile', 'legacy-unzen'), 'source admission profile mismatch')
        require(rust['proposal_id'] == source['proposal']['proposal_id'], 'proposal identity mismatch')
        require(rust['collection_mode'] == 'reused_full_shadow'
                and rust['scope'] == 'node_committed'
                and rust['unit'] == 'sp1_pgu_equivalent', 'wrong experiment scope or unit')
        require(rust['source_quote_sha256'] == hashlib.sha256(raw).hexdigest(), 'source record digest mismatch')
        canonical = oracle.canonical_quote_sha256(source)
        require(rust['canonical_quote_sha256'] == canonical, 'canonical source digest mismatch')
        require(rust['public_output'] == source['proposal']['public_output'], 'public output mismatch')
        source_blocks = source['quote']['blocks']
        row = dict(guest_input_sha256=key, canonical_quote_sha256=canonical,
                   raw_unzen_per_block=[b['node']['unzen_zkgas'] for b in source_blocks],
                   baseline_blocks=source_blocks)
        expected = oracle._stage_prices(row, scale, profile, {}, set())
        require(len(rust['blocks']) == len(source_blocks), 'block count mismatch')
        require(decimal(rust['raw_unzen_sum']) == sum(row['raw_unzen_per_block'])
                == int(source['quote']['node']['unzen_zkgas_sum']), 'raw Unzen sum mismatch')
        require(decimal(rust['full_model_sum_of_block_node_pgu']) == sum(
                    int(block['node']['pricing']['known_subtotal_pgu']) for block in source_blocks),
                'full-model block sum mismatch')
        require(decimal(rust['full_model_aggregate_ceil_node_pgu']) == int(
                    source['quote']['node']['block_local_known_pgu']), 'full-model aggregate ceiling mismatch')
        for index, (original, actual) in enumerate(zip(source_blocks, rust['blocks'])):
            require(actual['block_index'] == original['block_index'] == index
                    and actual['block_number'] == original['block_number'], 'block topology mismatch')
            require(decimal(actual['full_model_node_pgu']) == int(original['node']['pricing']['known_subtotal_pgu']),
                    'block full-model price mismatch')
            stages = {stage: expected[stage]['per_block_pgu_equivalent'][index] for stage in profile['stages']}
            require(all(type(value) is int for value in actual['stages'].values()), 'stage values must be integers')
            breakdown = dict(raw_unzen=row['raw_unzen_per_block'][index],
                converted_unzen_pgu_equivalent=stages['calibrated_unzen'],
                ecmul_pgu_equivalent=stages['ecmul']-stages['calibrated_unzen'],
                access_list_linear_pgu_equivalent=stages['access_list_linear']-stages['ecmul'],
                access_list_pairs_pgu_equivalent=stages['access_list_pairs']-stages['access_list_linear'],
                access_list_pgu_equivalent=stages['access_list_pairs']-stages['ecmul'],
                containers_pgu_equivalent=stages['container']-stages['access_list_pairs'],
                total_pgu_equivalent=stages['container'])
            require(actual['breakdown'] == breakdown, 'component breakdown mismatch')
        blocks += len(source_blocks)
        require(blocks <= 100_000, 'block limit exceeded')
        for stage in profile['stages']:
            actual = [int(block['stages'][stage]) for block in rust['blocks']]
            require(actual == expected[stage]['per_block_pgu_equivalent'],
                    f'{key}: {stage} block price mismatch')
            require(decimal(rust['sum_of_block_stages'][stage]) == expected[stage]['sum_of_block_pgu_equivalent'],
                    f'{key}: {stage} sum mismatch')
        if key in indexed:
            reference = indexed[key]
            require(reference['canonical_quote_sha256'] == canonical, 'frozen quote identity mismatch')
            require(reference['stages'] == expected, 'frozen Python report mismatch')
            frozen_seen.add(key)
    require(seen, 'empty comparison')
    require(frozen_seen == set(indexed), 'not all frozen report rows were checked')
    return dict(schema_version=1, status='complete', profile=expected_profile,
                canonical_inputs=len(seen), blocks=blocks, stages_per_block=len(profile['stages']),
                frozen_report_inputs=len(frozen_seen), additional_observed_controls=len(seen-frozen_seen),
                scope='Exact implementation parity on opened evidence; no new calibration or workload measurements.',
                sources={name: file_sha256(path) for name, path in (
                    ('quotes', quotes), ('rust_quotes', rust_quotes), ('profile', profile_path),
                    ('frozen_report', frozen_report_path))})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--quotes', type=Path, required=True)
    parser.add_argument('--rust-quotes', type=Path, required=True)
    parser.add_argument('--profile', type=Path, required=True)
    parser.add_argument('--frozen-report', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    exclusive_json(args.output, compare(args.quotes, args.rust_quotes, args.profile, args.frozen_report))


if __name__ == '__main__':
    main()
