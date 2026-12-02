# Etna recent-history producer fixture

Public development-chain responses captured on 2026-12-02 by a cold, read-only acquisition. This fixture contains no private signing material. It is reference data for the host-side witness producer, not a preassembled proving packet.

- L1 chain ID: 32382.
- Reference Q: 3852, hash `0x77f1a0bd1b0f3044654d6402ac0bfda805b3f814bc199dd4af34d69ccaa6755a`.
- Anchor: 3534, hash `0x5b001077212e9f4f1cc178eb20f28c1c86c4bc9b575eddd60924ba79fe9e2508`.
- Trusted development genesis time: 1796089284; Fulu from epoch0.
- Reference beacon header and exact post-state were retrieved by the hashes committed by Q, using `/eth/v1/beacon/headers/{root}` and `/eth/v2/debug/beacon/states/{state_root}`.
- The target full beacon block was retrieved by its authenticated recent-ring root using `/eth/v2/beacon/blocks/{root}`.
- `request.json` supplies exact canonical raw execution headers and explicit proof budgets; it does not supply beacon witnesses.
- `expected.json` is the independently checked `AnchoredL1Blocks` result: 21 shared state helpers and9 execution-payload/body siblings. All30 helper mutations were rejected by a separate diagnostic verifier; the old genesis profile also rejected.

The `.json.zlib` files are standard zlib-compressed original API responses. `manifest.json` records compressed and uncompressed lengths and SHA256 hashes. Full state JSON is6,164,820bytes before compression. Tests must enforce decompression limits before parsing and must not contact external endpoints.

The ordinary state/target JSON contains all SSZ fields, including nontrivial historical vectors and validator state. Tests should compare the constructed roots/helpers to `expected.json` rather than assume empty fields or regenerate expected hashes with the producer under test.

The two-pre-Q extension adds actual anchor3851. Its beacon header equals Q's parent-beacon reference (age zero), and its execution hash equals Q's EL parent hash. `request-two-preq.json` / `expected-two-preq.json` require both3534 and3851: still21shared helpers, with9payload siblings per anchor. Its full target-body response was independently fetched on the same date; the full reference-state response was identical to the original fixture. A separate diagnostic recomputed the first opening, reference-header commitment and second execution-payload branch.
