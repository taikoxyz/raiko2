#!/usr/bin/env python3
"""Replay an external finite canonical GuestInput catalog with the two native collectors."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import tempfile
import zlib

from artifacts import exclusive_json, exclusive_write, identity, regular, require
import process_guard
import unzen_guard_collector_parity as parity
import unzen_guard_formula as formula

MAX_INPUT = 512 * 1024 * 1024
CANDIDATE_MODES = ('disabled', 'reserves-only')
SOURCE_ERRORS = (OSError, ValueError, EOFError, RecursionError, zlib.error)


def bounded(path, limit):
    regular(path)
    require(path.stat().st_size <= limit, 'source byte limit')
    with path.open('rb') as stream:
        data = stream.read(limit + 1)
    require(len(data) <= limit, 'source byte limit')
    return data


def sha(data):
    return hashlib.sha256(data).hexdigest()


def load_catalog(catalog, profile):
    require(isinstance(catalog, dict) and type(catalog.get('schema_version')) is int
            and catalog['schema_version'] == 1, 'catalog schema')
    require(catalog.get('execution_profile') == profile, 'catalog admission profile')
    rows = catalog.get('rows')
    require(isinstance(rows, list) and 0 < len(rows) <= parity.MAX_SAMPLES, 'catalog size')
    seen = set()
    for row in rows:
        parity.record(row, ('input_sha256', 'canonical_byte_length', 'input'), 'catalog row')
        key, size = row['input_sha256'], row['canonical_byte_length']
        require(parity.digest(key) and key not in seen, 'invalid or duplicate canonical hash')
        require(type(size) is int and 0 < size <= MAX_INPUT, 'canonical byte limit')
        seen.add(key)
    return rows


def materialize(row, base, destination):
    ref = row['input']
    parity.record(ref, ('path', 'sha256', 'byte_length', 'compression'), 'catalog source')
    require(isinstance(ref['path'], str) and ref['path'], 'catalog path')
    require(parity.digest(ref['sha256']), 'encoded hash')
    size = ref['byte_length']
    require(type(size) is int and 0 < size <= MAX_INPUT, 'encoded length')
    require(ref['compression'] in ('none', 'gzip'), 'source compression')
    raw = bounded(base / ref['path'], size)
    require(len(raw) == size and sha(raw) == ref['sha256'], 'encoded input identity')
    if ref['compression'] == 'gzip':
        with gzip.GzipFile(fileobj=io.BytesIO(raw)) as source:
            raw = source.read(row['canonical_byte_length'] + 1)
    require(len(raw) == row['canonical_byte_length'] and sha(raw) == row['input_sha256'],
            'canonical input identity')
    with destination.open('xb') as target:
        target.write(raw)


def retain_report(report, root):
    data = bounded(report, parity.MAX_REPORT)
    target = report.with_suffix('.json.gz')
    encoded = gzip.compress(data, compresslevel=1, mtime=0)
    encoded_sha256 = sha(encoded)
    with exclusive_write(target, 'wb') as out:
        out.write(encoded)
    require(identity(target) == (encoded_sha256, len(encoded)), 'compressed report identity')
    report.unlink()
    return dict(path=str(target.relative_to(root)), compression='gzip', sha256=encoded_sha256,
                byte_length=len(encoded), decoded_sha256=sha(data), decoded_byte_length=len(data))


def run_case(args, root, row, reference):
    key = row['input_sha256']
    case = root / key
    case.mkdir()
    refs = dict.fromkeys(parity.MODES)
    errors = []
    if reference is not None:
        if reference['canonical_byte_length'] != row['canonical_byte_length']:
            errors.append('reference canonical length mismatch')
        elif ref := reference['mode_reports']['full-shadow']:
            refs['full-shadow'] = dict(ref, path=os.path.relpath(args.reference_manifest.parent / ref['path'], root))
        if reference['failure']:
            errors.append('annotated reference failure')
    exclusive_json(case / 'input-source.json', row['input'])
    try:
        with tempfile.TemporaryDirectory(dir=case) as scratch:
            canonical = Path(scratch) / 'input.bin'
            materialize(row, args.catalog.parent, canonical)
            for mode in CANDIDATE_MODES:
                report = case / f'{mode}.json'
                command = [str(args.candidate), '--input-bincode', str(canonical), '--collector', mode,
                           '--execution-profile', args.execution_profile, '--output', str(report)]
                try:
                    process_guard.run(command, case, mode, process_guard.DEFAULT_LIMITS, growing=[report])
                    refs[mode] = retain_report(report, root)
                except (process_guard.StageFailure, *SOURCE_ERRORS) as error:
                    if isinstance(error, InterruptedError):
                        raise
                    errors.append(f'{mode}: {error}')
    except SOURCE_ERRORS as error:
        if isinstance(error, InterruptedError):
            raise
        errors.append(f'input: {error}')
    sample = dict(input_sha256=key, canonical_byte_length=row['canonical_byte_length'],
                  mode_reports=refs, failure='; '.join(errors) or None)
    exclusive_json(case / 'sample.json', sample)
    return sample


def publish_manifest(path, manifest):
    # Check serialized size before publishing through the shared atomic writer.
    raw = (json.dumps(manifest, sort_keys=True, indent=2, allow_nan=False) + '\n').encode()
    require(len(raw) <= parity.MAX_MANIFEST, 'parity manifest byte limit; shard the input catalog')
    exclusive_json(path, manifest)


def execute(args):
    args.catalog = args.catalog.absolute()
    args.reference_manifest = args.reference_manifest.absolute()
    args.candidate = args.candidate.absolute()
    require(parity.digest(args.candidate_sha256) and parity.digest(args.reference_sha256),
            'expected lowercase SHA256 pins')
    manifest_pin = args.reference_manifest_sha256
    require(manifest_pin is None or parity.digest(manifest_pin), 'expected lowercase reference manifest SHA256 pin')
    require(args.candidate_sha256 != args.reference_sha256,
            'candidate and reference executable hashes must be distinct')
    require(identity(args.candidate)[0] == args.candidate_sha256, 'candidate executable identity')
    catalog_bytes = bounded(args.catalog, parity.MAX_MANIFEST)
    rows = load_catalog(parity.parse_json(catalog_bytes), args.execution_profile)
    reference_bytes = bounded(args.reference_manifest, parity.MAX_MANIFEST)
    reference_manifest_sha256 = sha(reference_bytes)
    require(manifest_pin is None or reference_manifest_sha256 == manifest_pin, 'reference manifest identity mismatch')
    reference = parity.parse_json(reference_bytes)
    parity.validate_manifest(reference)
    require(reference['execution_profile'] == args.execution_profile, 'reference admission profile')
    require(reference.get('reference_executable_sha256', reference['native_executable_sha256'])
            == args.reference_sha256, 'reference executable identity')
    refs = {sample['input_sha256']: sample for sample in reference['samples']}
    root = args.output.absolute()
    root.mkdir()
    exclusive_json(root / 'attempt.json', dict(candidate_sha256=args.candidate_sha256,
                   reference_executable_sha256=args.reference_sha256, catalog_sha256=sha(catalog_bytes),
                   reference_manifest_sha256=reference_manifest_sha256, execution_profile=args.execution_profile))
    manifest = dict(schema_version=1, native_executable_sha256=args.candidate_sha256,
                    reference_executable_sha256=args.reference_sha256,
                    execution_profile=args.execution_profile, samples=[])
    for row in rows:
        sample = run_case(args, root, row, refs.get(row['input_sha256']))
        manifest['samples'].append(sample)
    publish_manifest(root / 'manifest.json', manifest)
    require(identity(args.candidate)[0] == args.candidate_sha256, 'candidate changed during replay')
    comparison = parity.build_report(manifest, root)
    manifest_id = identity(root / 'manifest.json')
    comparison['manifest_identity'] = dict(sha256=manifest_id[0], byte_length=manifest_id[1])
    exclusive_json(root / 'parity.json', comparison)
    checks = []
    for sample in manifest['samples']:
        row = dict(input_sha256=sample['input_sha256'], status='unavailable', checked_blocks=0)
        ref = sample['mode_reports']['reserves-only']
        if ref:
            try:
                report = parity.read_source(root, ref)
                parity.validate_report(report, sample, manifest, 'reserves-only')
                row.update(checked_blocks=formula.check_report(report), status='passed')
            except (*SOURCE_ERRORS, KeyError) as error:
                row['error'] = str(error)
        checks.append(row)
    complete = all(r['status'] == 'passed' for r in checks)
    exclusive_json(root / 'formula.json', dict(policy=formula.POLICY, scope='committed',
                   manifest_sha256=manifest_id[0], samples=checks, complete=complete,
                   checked_blocks=sum(r['checked_blocks'] for r in checks)))
    return 0 if complete and comparison['status'] == 'complete' else 2


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('catalog', 'reference-manifest', 'candidate', 'output'):
        parser.add_argument('--' + name, required=True, type=Path)
    for name in ('candidate-sha256', 'reference-sha256'):
        parser.add_argument('--' + name, required=True)
    parser.add_argument('--reference-manifest-sha256', help='expected SHA256 of the exact reference manifest bytes')
    parser.add_argument('--execution-profile', choices=('evm-gas-only', 'legacy-unzen'), required=True)
    args = parser.parse_args(argv)
    try:
        return execute(args)
    except SOURCE_ERRORS as error:
        parser.error(str(error))


if __name__ == '__main__':
    raise SystemExit(main())
