# Guard-disabled guest runtime control

This checks the production guest boundary of the native Unzen guard tools. The canonical control uses Alethia main `516bcb98`; the diagnostic revision uses reviewed `8f560065`. Both keep `unzen-guard` off in the actual RISC0 and SP1 guest compilations. The native diagnostic crate alone enables the collector.

Actual guest compiler fingerprint records show empty EVM feature sets for both revisions and both backends. The EVM/block feature-OFF MIR has no collector fields or observers. A separate mixed-feature consumer regression ensures an ordinary block also clears an inherited EVM observation scope.

## One fixed proposal

All runs use mainnet proposal 41455, the existing saved 192-block GuestInput, and the same matched release launcher. Every run matches Atlas commitment `0x459cc28be1f717d59ccfa76de0fe610032429932637f264f5d808fe89bf02941`. SP1 uses SDK 6.8.1 local CPU execution; RISC0 uses SDK 3.1.0 local execution.

| Program | SP1 prover gas | SP1 instructions | RISC0 user cycles | RISC0 padded cycles |
| --- | ---: | ---: | ---: | ---: |
| Saved main `c2db759f` | 2,106,378,680 | 2,234,416,811 | Not run | Not run |
| Canonical Alethia `516bcb98` | 2,105,188,187 | 2,232,612,252 | 2,038,760,559 | 2,487,222,272 |
| Guard-disabled `8f560065` | 2,104,891,099 | 2,232,312,846 | 2,038,083,215 | 2,485,125,120 |

The guard-disabled program uses 297,088 fewer SP1 PGU than canonical on this input (−0.0141122%). Both have 1,075,580 syscalls. This is an observed whole-program control; no change is causally assigned to a particular compiler or source edit. Saved-main input compatibility was established for this fixture by successful execution and the matching commitment.

## Program identities

All six proposal/aggregation digest representations change across the three bundles. Feature isolation removes observer execution, but a later release must compare and register actual verifier identifiers. RISC0 image IDs reported by execution match the independently derived values.

| Backend / stage / representation | Canonical control | Guard-disabled |
| --- | --- | --- |
| risc0 / aggregation / image_id | `0xe792c313e7ce3a3d2115bd532838d54b38f3081010bc871adfc9a3d3c919aa72` | `0x23467a5626731cef7bdc7124f33a93f28e7966defe547cd2b68446d039072231` |
| risc0 / proposal / image_id | `0x9ca6c26fb0d755e736e9ece5318fc73b441347459261faed01534048432d138c` | `0xc3f4712eda33dd204234024c6e07ba6d18eb1ea555bf1042dc4a8b93a5637658` |
| sp1 / aggregation / vk_bn254 | `0x00758d3aedcaaa13c72efe694eb6990c029f85d37b9a4ae92091113361fdbf71` | `0x000ca51861c1a0ec702faa1409427f2a166957ed341b75d20ff3571baf0a357e` |
| sp1 / aggregation / vk_hash_bytes | `0x3ac69d7672aa84f165dfcd296b6990c014fc2e9b6e692ba44122226661fdbf71` | `0x06528c3070683b1c05f542811427f2a1334abf69506dd7481fe6ae372f0a357e` |
| sp1 / proposal / vk_bn254 | `0x00e4918f1a33027ae4d19f79f96e1e41cb62cdf43f55de143cd27807ebc49cd4` | `0x0045f01f518fb995b123fabebecd513c11624ce9f9d43f3d5adb12e1c42d0fac` |
| sp1 / proposal / vk_hash_bytes | `0x7248c78d0cc09eb91a33ef3f16e1e41c5b166fa17d57785079a4f00f6bc49cd4` | `0x22f80fa863ee656c247f57d76cd513c10b12674f6750fcf535b625c3442d0fac` |

## Validation scope

Native core regression: ten tests, including committed versus rejected-nonce attempted receipts; both a swapped-receipt mutation and a dropped-count mutation are rejected. Fixture tools: 83 Rust tests passed with three explicit external-binary ignores, 77 Python tests passed without skips. Focused all-targets Clippy and independent engineering review/behavioral verification passed. Both genuinely rebuilt guest families pass their own source/artifact freshness checks.

The [canonical upgrade report](2026-12-02-alethia-main-alignment.md) records the fixed input, commands and independent production dependency validation. The build controller was explicitly rebound to each worktree after a shared-target compiled-root cache mismatch; stale skips were rejected before accepting genuine exports. No ELF or provenance file was hand-edited.

Pricing coefficients and the original frozen research records are unchanged. These are CPU-execution, source-isolation and compatibility observations on one proposal. Tariff accuracy, application holdouts, GPU proof time, capacity and admission/fee policy need separate evidence and decisions. No genuine ZK proof, registration, activation or deployment was performed. The development Alethia pin must become a reviewed canonical-main pin before landing, with a fresh artifact check at that final revision.
