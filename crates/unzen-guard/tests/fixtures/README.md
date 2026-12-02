# Access-list profile binding regression

`repeated-access-list-key.json.gz` stores a synthetic post-Unzen Shasta GuestInput
in canonical serialization, using mainnet chain ID 167000. It contains an anchor
and a successful STOP transaction whose access list repeats one
storage key four times. It exercises the public proposal collector with distinct
profile prices, rather than testing the pricing helper in isolation.

The compressed JSON has deterministic gzip metadata (`mtime = 0`). Decompressed
JSON SHA-256 is `9b0e101ed38af624764b3a8e2a19a847508fef16cfab9bbefa89f6a7a13c6ad6`;
canonical bincode SHA-256 is
`6783ca323e02df2146b86b0047f459f9fe35c4ce965329fd0cc3ec2561ba862c`.

The checked-in request records its construction inputs. The optional fixture
constructor is supplied by the stacked tools PR #315 (reviewed source revision
`16423df3d40eeae21e0e4d0500f9b39a32c126d4`, retained by its
`zkgas-provenance/<commit>` tag). This is the frozen producer revision, not the
current tools PR head. Reproduce from that source with:

```sh
fixture_dir=$(mktemp -d)
cargo run --locked -p zkgas --features fixture --bin zkgas-fixture -- \
  --input crates/unzen-guard/tests/fixtures/repeated-access-list-key.request.json \
  --execution-profile legacy-unzen --output "$fixture_dir/input.json" \
  --output-bincode "$fixture_dir/input.bin"
```

The ordinary core test only decodes the stored input. It does not depend on the
optional constructor, network access, an SP1 toolchain or proof execution. Native
canonical reconstruction validates the fixture's state root, transaction/header
fields and public output before the test asserts raw Unzen `1874674`, four raw
storage keys, six same-low32 pairs, linear quote `11179263` and pair-aware quote
`7524815`.
