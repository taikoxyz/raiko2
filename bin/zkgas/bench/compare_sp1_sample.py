#!/usr/bin/env python3
"""Join a qualified standalone native report to one explicitly identified SDK 6.3 sample."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from artifacts import exclusive_json, regular, require
from unzen_guard_formula import check_report
from unzen_guard_collector_parity import MAX_REPORT, digest, parse_json, validate_report, unsigned


def read(path):
    regular(path)
    with path.open('rb') as source:
        raw = source.read(MAX_REPORT + 1)
    require(len(raw) <= MAX_REPORT, 'report limit')
    return parse_json(raw), hashlib.sha256(raw).hexdigest()


def compare(native, sample, program, program_hash, pins):
    fields = ('native_executable_sha256', 'executable_sha256', 'elf_sha256', 'program_manifest_sha256',
              'manifest_sha256', 'cargo_lock_sha256', 'executor_opts_sha256', 'guest_input_sha256')
    require(isinstance(pins, dict) and all(digest(pins.get(k)) for k in fields), 'invalid expected hashes')
    require(isinstance(program, dict) and program.get('sp1_sdk_version') == '6.3.0'
            and type(program.get('schema_version')) is int and program['schema_version'] == 1,
            'program manifest schema/SDK')
    profile = program.get('execution_profile')
    require(profile in ('evm-gas-only', 'legacy-unzen') and program_hash == pins['program_manifest_sha256']
            and program.get('elf_sha256') == pins['elf_sha256'], 'program manifest identity')
    require(isinstance(sample, dict) and all(sample.get(k) == pins[k] for k in fields[1:]),
            'sampler source identity')
    require(sample.get('stage') == 'local_explicit_input_sp1_gas_estimator'
            and type(sample.get('schema_version')) is int and sample['schema_version'] == 1
            and sample.get('execution_profile') == profile and sample.get('sp1_execution_engine') == 'gas-estimator'
            and sample.get('measurement_policy') == 'sp1-6.3-streaming-v1'
            and all(sample.get(k) == '6.3.0' for k in ('sp1_sdk_version', 'sp1_core_executor_version',
                                                       'sp1_core_executor_runner_version')), 'sampler policy')
    unsigned(sample.get('exit_code'), 32, 'guest exit code')
    require(sample['exit_code'] == 0, 'unsuccessful guest')
    options = sample.get('executor_opts')
    require(isinstance(options, dict), 'executor options')
    opt_bytes = json.dumps(options, sort_keys=True, separators=(',', ':'), allow_nan=False).encode()
    require(hashlib.sha256(opt_bytes).hexdigest() == pins['executor_opts_sha256'], 'executor options identity')
    expected = dict(memory_limit=24 * 1024**3, gas_trace_chunk_threshold=134217728, gas_trace_chunk_slots=2,
                    shard_size=1 << 24, minimal_trace_chunk_threshold=16777216, trace_chunk_slots=5,
                    sharding_threshold=dict(element_threshold=402653184, height_threshold=4194304),
                    global_dependencies_opt=False, recompute_gkr_trace=False,
                    retained_events_presets=['Bls12381Field', 'Bn254Field', 'Poseidon2', 'Sha256', 'U256Ops'])
    for key, value in expected.items():
        require(json.dumps(options.get(key), sort_keys=True) == json.dumps(value, sort_keys=True),
                f'noncanonical SDK option: {key}')
    length = sample.get('guest_input_bincode_length')
    unsigned(length, 64, 'sample length')
    require(length > 0, 'empty input')
    validate_report(native, dict(input_sha256=pins['guest_input_sha256'], canonical_byte_length=length),
                    dict(native_executable_sha256=pins['native_executable_sha256'], execution_profile=profile),
                    'reserves-only')
    check_report(native)
    values = sample.get('public_values')
    if isinstance(values, list):
        require(all(type(v) is int and 0 <= v <= 255 for v in values), 'invalid public values')
        values = '0x' + bytes(values).hex()
    require(isinstance(values, str) and re.fullmatch('0x[0-9a-f]{64}', values)
            and values == native['observations']['public_output'], 'native/guest public values')
    unsigned(sample.get('prover_gas'), 64, 'normalized PGU')
    raw = sample.get('execution_report')
    require(isinstance(raw, dict), 'missing SDK execution report')
    unsigned(raw.get('exit_code'), 32, 'SDK exit code')
    unsigned(raw.get('gas'), 64, 'raw SDK gas')
    require(raw['exit_code'] == 0 and raw['gas'] * 10 < 2**64 and
            sample['prover_gas'] == raw['gas'] * 10 // 191 and sample['prover_gas'] > 0,
            'raw/normalized SDK 6.3 gas mismatch')
    return dict(schema_version=1, program=program, pins=pins, public_output=values,
                proposal_actual_pgu=sample['prover_gas'], committed_sum_of_block_pgu_equivalent={
                    p['profile']: p['sum_of_block_pgu_equivalent'] for p in native['profiles']})


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('native', 'sample', 'program-manifest', 'pins', 'output'):
        parser.add_argument('--' + key, required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        native, n_hash = read(args.native)
        sample, s_hash = read(args.sample)
        program, p_hash = read(args.program_manifest)
        pins, pins_hash = read(args.pins)
        report = compare(native, sample, program, p_hash, pins)
        report['sources'] = dict(native=n_hash, sample=s_hash, pins=pins_hash)
        exclusive_json(args.output, report)
    except (ValueError, OSError, RecursionError) as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
