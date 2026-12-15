"""Encode insertion order from the instrumented distinct-read-1104 execution."""

from hashlib import sha256
from pathlib import Path
import re
import struct
import sys


def ranks(log):
    # Execution has one state writeback. Other hydrations are independent.
    before, after = log.split("BEFORE-WRITES\n")
    before = before.rsplit("HYDRATING\n", 1)[1]
    after = after.split("AFTER-WRITES\n", 1)[0]
    encoded = bytearray()
    for table, size in (("read_roots", 1106), ("storage_roots", 1108), ("storage_nodes", 1108)):
        pattern = rf"^TRACE {table} 0x([0-9a-f]{{64}})$"
        keys = dict.fromkeys(re.findall(pattern, before, re.MULTILINE))
        if len(keys) != size:
            raise ValueError(f"unexpected {table} size before writeback")
        keys.update(dict.fromkeys(re.findall(pattern, after, re.MULTILINE)))
        if len(keys) != size + (table == "storage_roots"):
            raise ValueError(f"unexpected {table} size after writeback")
        rank = {key: i for i, key in enumerate(sorted(keys), start=1)}
        encoded.extend(struct.pack(f"<{len(keys)}H", *(rank[key] for key in keys)))
    return encoded


if __name__ == "__main__":
    log_path, output = map(Path, sys.argv[1:])
    raw = ranks(log_path.read_text())
    if sha256(raw).hexdigest() != "e5ad3e2cc3b7a00781591153cdb719f51d78506d2f7111dc63c5e567c1e3dac9":
        raise ValueError("unexpected insertion order")
    output.write_bytes(raw)
