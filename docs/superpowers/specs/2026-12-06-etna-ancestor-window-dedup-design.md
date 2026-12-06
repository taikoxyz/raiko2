# Etna range-local ancestor normalization deduplication

Tracking: #324 (remaining worklist), #325 (this optimization).
Baseline: `837df75b624cf97129bb775d9778f46a2a052f5a`.

The existing approved host follow-up requires deduplicating repeated ancestor work without changing witness format or weakening anchor/Q checks. The user selected this item for implementation. This is a performance change to the existing Etna verifier, not a new proving architecture.

## Findings and approach

The host already fetches the union of execution headers once in `collect_execution`. The Etna execution verifier still calls `WitnessHeader::from_header` on every full ancestor in every overlapping block window. Full-header deserialization independently recomputes hashes and remains unchanged.

Use a private, range-local rolling cache of canonical full headers. Reuse a cached hash only when the complete supplied full header equals the previously canonicalized header. Use the full header's actual number for lookup, never supplied cached metadata. Recompute differing headers and pass the complete normalized window to the existing stateless verifier. Advance the cache only after successful block execution and commitment comparison; an already verified executed header/hash may seed the next window. Retain at most 256 entries. Existing per-window checks remain authoritative for contiguity, parent identity, pre-state and EVM BLOCKHASH behavior.

Alternatives: a cross-request/RPC cache adds lifetime and fork-consistency concerns while current collection already deduplicates RPC work; a shared serialized header pool would reduce packet bytes but changes the witness schema. Both are outside this increment. The range-local cache implements the already selected format-preserving scope.

## Invariants and limits

- No public API, witness/JSON/bincode format, dependency, stateless/EVM/trie or Unzen path changes.
- Every supplied full header participates in normalization/equality and existing validation. Cached metadata remains ignored; compact or missing full headers remain rejected. Equal height alone is never sufficient for reuse.
- Preserve acceptance and rejection for valid short/suffix/rolling windows and invalid reordered, disconnected, mutated or substituted full headers.
- Cache state is local to one range and bounded to 256 headers; no globals or cross-request state.
- L1 anchor/Q, DA, QC, execution and resource/packet checks remain intact. No packet-size or deserialization-hash reduction is claimed.
- Demonstrate actual normalization hash-call reduction and semantic equivalence with deterministic tests and representative native/SGX inputs. Full proof throughput remains unmeasured.
- Shared guest source changes require canonical current Unzen artifacts/provenance and compatibility verification. No Etna zkVM backend or deployment is added.
