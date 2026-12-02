"""Bounded artifact IO; compression never discards the only verified copy."""
from contextlib import contextmanager
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import tempfile

CHUNK = 1024 * 1024
MIB = CHUNK
MAX_INPUT = 64 * MIB


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(path):
    require(stat.S_ISREG(Path(path).lstat().st_mode), f'not a regular file: {path}')


def identity(path, compressed=False, limit=None):
    regular(path)
    digest, length = hashlib.sha256(), 0
    with (gzip.open(path, 'rb') if compressed else Path(path).open('rb')) as source:
        while block := source.read(CHUNK):
            length += len(block)
            require(limit is None or length <= limit, 'artifact exceeds byte limit')
            digest.update(block)
    return digest.hexdigest(), length


@contextmanager
def exclusive_write(path, mode):
    """Publish a complete synced file atomically, without replacing any path."""
    path = Path(path)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(mode=mode, dir=path.parent, prefix='.' + path.name + '.',
                                         delete=False) as target:
            temporary = Path(target.name)
            yield target
            target.flush()
            os.fsync(target.fileno())
        os.link(temporary, path)
        temporary.unlink()
        temporary = None
        directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def exclusive_json(path, value):
    with exclusive_write(path, 'w') as target:
        json.dump(value, target, indent=2, sort_keys=True, allow_nan=False)
        target.write('\n')


def read_json(path, limit=MAX_INPUT):
    regular(path)
    opener = gzip.open if Path(path).suffix == '.gz' else open
    with opener(path, 'rb') as source:
        raw = source.read(limit + 1)
    require(len(raw) <= limit, 'JSON exceeds byte limit')
    return json.loads(raw)


def receipt(path):
    digest, length = identity(path)
    return {'path': path.name, 'sha256': digest, 'length': length}


def compress(path):
    digest, length = identity(path, limit=MAX_INPUT)
    target = path.with_name(path.name + '.gz')
    with target.open('xb') as output:
        with gzip.GzipFile(fileobj=output, mode='wb', filename='', mtime=0) as archive:
            with path.open('rb') as source:
                shutil.copyfileobj(source, archive, CHUNK)
        output.flush()
        os.fsync(output.fileno())
    require(identity(target, compressed=True, limit=MAX_INPUT) == (digest, length),
            'gzip verification failed; original retained')
    require(identity(path) == (digest, length), 'source changed during compression')
    result = receipt(target)
    result.update(uncompressed_sha256=digest, uncompressed_length=length)
    path.unlink()
    return result


def restore(archive, output, record):
    require(identity(archive) == (record['sha256'], record['length']), 'archive identity mismatch')
    with gzip.open(archive, 'rb') as source, output.open('xb') as target:
        total = 0
        while block := source.read(CHUNK):
            total += len(block)
            require(total <= min(MAX_INPUT, record['uncompressed_length']), 'decompression limit')
            target.write(block)
        target.flush()
        os.fsync(target.fileno())
    require(identity(output) == (record['uncompressed_sha256'], record['uncompressed_length']),
            'restored identity mismatch')
