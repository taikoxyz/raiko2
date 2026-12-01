#!/usr/bin/env python3
"""Select one hash-bound ProgramRequest from a finite relative-path case catalog."""
import argparse
import hashlib
from pathlib import Path
import re

from artifacts import MIB, regular, require
from unzen_guard_collector_parity import MAX_MANIFEST, MAX_SAMPLES, digest, parse_json, record


def read(path, limit):
    regular(path)
    with path.open('rb') as source:
        data = source.read(limit + 1)
    require(len(data) <= limit, 'file exceeds byte limit')
    return data


def select(path, sample_id):
    catalog = parse_json(read(path, MAX_MANIFEST))
    record(catalog, ('schema_version', 'cases'), 'catalog')
    require(type(catalog['schema_version']) is int and catalog['schema_version'] == 1, 'catalog schema')
    cases = catalog['cases']
    require(isinstance(cases, list) and 0 < len(cases) <= MAX_SAMPLES, 'case count')
    base = path.parent.resolve()
    seen, selected = set(), None
    for case in cases:
        record(case, ('sample_id', 'request_path', 'request_sha256'), 'case')
        sid, name = case['sample_id'], case['request_path']
        require(isinstance(sid, str) and re.fullmatch('[A-Za-z0-9][A-Za-z0-9_.-]{0,127}', sid)
                and sid not in seen, 'invalid or duplicate case ID')
        seen.add(sid)
        require(digest(case['request_sha256']), 'request digest')
        require(isinstance(name, str) and name and not Path(name).is_absolute() and '..' not in Path(name).parts,
                'invalid relative request path')
        if sid == sample_id:
            source = base / name
            require(source.resolve(strict=True).is_relative_to(base), 'request escapes catalog')
            selected = read(source, 32 * MIB)
            require(hashlib.sha256(selected).hexdigest() == case['request_sha256'], 'request identity')
    require(selected is not None, 'case missing')
    return selected


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--catalog', type=Path, required=True)
    parser.add_argument('--sample-id', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        data = select(args.catalog, args.sample_id)
        with args.output.open('xb') as target:
            target.write(data)
    except (ValueError, OSError, RecursionError) as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
