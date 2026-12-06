# Per-block QC correction: native evidence

This verifies the stronger relation's compatibility with four frozen packets.
It contains no new SP1 gas measurement, ZK proof, SGX hardware proof or rollout.
The binary was built from the source hashes in `native-replays.json`, using the
same SDK-free debug target and unchanged dependency pins.

The three genuine packets now verify 12/144/404 non-Absent signatures for
2/35/100 blocks. Each range also verifies the incoming parent's QC; hence
3/36/101 QC calls. The derived terminal 3-of-4 case verifies 11 signatures and
retains the same bare digest. The independently tested terminal 2-of-4 variant
rejects for insufficient Commit power; it is not a malformed-input rejection.

See the [correction plan and exact validation commands](../../../../docs/superpowers/plans/2026-12-04-etna-per-block-qc.md)
for semantic RED/GREEN, independent source/behavioral review and artifact gates.
The older `../2026-12-04` gas data is explicitly the historical weaker relation.
Two small complete packets are in `../../fixtures`; exact larger packet hashes
are recorded here but those packet files remain separately archived.
