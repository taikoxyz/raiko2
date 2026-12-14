# Stock CometBFT fixture

`first-block.hex` and `first-commit.hex` are the unmodified `block_proto` and
`commit_proto` bytes of `own_commit_sig_at_unix_epoch` in
`etna-core/testdata/cometbft-v0.40/differential.json`. That file's Git blob is
`cbd2242eb291e1ce3d0e5462155c4fabc3985e80` at the pinned
[Taiko client revision](https://github.com/taikoxyz/taiko-mono/tree/0eecec150b1db241b4ed3ee817e3c6ae2e09d27d/packages/taiko-client-rs/crates/etna-core).
The [upstream generator](https://github.com/taikoxyz/taiko-mono/blob/0eecec150b1db241b4ed3ee817e3c6ae2e09d27d/packages/taiko-client-rs/crates/etna-core/testdata/cometbft-v0.40/generate.go)
uses the stock CometBFT v0.40.1 implementation to sign, verify and marshal
the block and certificate. `envelope.hex` is the hex encoding of the same
directory's `envelope.base64` payload. The expected block hash and parts
header come from the source's `block_rpc.block_id`.

The fixture domain is L1 1, L2 167001, Inbox `0x1111111111111111111111111111111111111111`,
generation 0. The deterministic test scalars are repetitions of bytes 1 and 2,
with powers 10 and 30.
The native body tests use these bytes as an oracle for protobuf commitments.
The envelope uses `[block, anchor]` framing. Its synthetic execution header
does not establish execution validity. The projection tests build complete
headers independently and reject three- and four-field envelopes.

## Etna landing ABI vectors

`land-client.hex` contains the unmodified `land_statements[1].preimage` split into ABI words.
The [client](https://github.com/taikoxyz/taiko-mono/blob/0eecec150b1db241b4ed3ee817e3c6ae2e09d27d/testdata/etna_vectors/vectors.json)
and [contract](https://github.com/taikoxyz/taiko-mono/blob/02902929f554038564e4bc53e51cad74210aa78e/testdata/etna_vectors/vectors.json)
share Git blob `b43011be368b228891fe779248b35a9c1dda8214`.
The test reconstructs the eleven interior leaves at heights 7 through 17 from
`cuts.table` and compares the entire preimage and digest to the published values.

`land-input.hex` and `land-statement.hex` are synthetic wide-integer vectors for the
six-word input and seventeen-word statement. They exercise full ABI widths independently
of range validity. Three-word cut leaves and the corresponding hashes in
`land_statement.rs` were calculated using big-endian ABI words and PyCryptodome Keccak-256.
