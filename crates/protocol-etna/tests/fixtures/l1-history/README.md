# Execution history fixture

`mainnet-el.json` is an owned `AnchoredL1Blocks` packet for two full EIP-2935
windows on Ethereum mainnet. The protocol and provider tests share these bytes.
Its SHA-256 is `17696a30e8ac312320c63524ab33c8d2eea450e14825d8a9c00a08d1a5257df4`.

| Role | Block number | Execution block hash |
| --- | --- | --- |
| Q | 26,619,727 | `0x949e8adbe34ad98186a3a67b74171be96bcb0b61f936b83118bf6b57c78a89ed` |
| Intermediate | 26,611,536 | `0x2f7422d44c5434d1c3520e2069ea60a6daa754c39df9d811abc61e48448ceb9b` |
| Anchor | 26,603,345 | `0x4e68f0a1a9b12a1b6b6bd57d4a4515092aa8725483bfcb0d12313e37aa0e1b15` |

To reproduce, fetch the three canonical execution headers from a mainnet archive
and check the Keccak hash of each raw RLP against the table. The capture used
`eth_getBlockByNumber` with canonical RLP reconstruction. For each adjacent
pair in the table, request `eth_getProof` at the higher block for
`0x0000F90827F1C53a10cb7A02335B175320002935` with the lower number modulo
8,191 as the 32-byte slot. Record the nonce, balance, storage root and ordered
account and storage paths on the lower header's incoming edge. Both jumps use
the same slot at different state roots. The guest derives the expected account,
code hash, slot and stored value independently.

Run `cargo test --locked -p raiko2-protocol-etna --test history` offline with
cached dependencies. The sample exercises ancestry under a frozen Q. It makes
no claim about current RPC retention, SGX deployment or landing eligibility.
