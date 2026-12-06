# L1 history witnesses

`mainnet.json` combines two frozen public execution-header membership proofs under Q at execution block 26,298,983. Its SHA-256 is `9451624cc7370fa775126075ff5a85ac0c673b3ee320b7a5673ea2d693a47413`. The tests also open Q directly. The snapshot exercises native authentication against the supplied statement hash. Landing, current finality and archive availability are outside its scope.

| Block | Execution hash | Beacon slot |
| --- | --- | --- |
| 25,198,983 | `0xf522b27126a2a639c7bfe1b73f6afb8f15718530eec2ffbbc55ad6f7b23aab74` | 14,434,093 |
| 26,294,192 | `0x953010d1d26d440b970e50a344dcb3c600417007d7dcad86a4b641f99b27db52` | 15,533,510 |
| Q | `0x8f2cf6cd35268b78a0ced65a2ab1f2c865675eb9ed063de464330b2151a6e129` | Parent beacon at 15,538,327 |

The `q_raw` field contains the complete canonical 21-field execution-header RLP reconstructed from the archived JSON-RPC header fields. Its Keccak-256 matches Q's recorded hash. The historical source supplies the original RLP for each target, a 60-sibling completed-period proof and a 34-sibling recent proof. [Historical experiment and original public fixtures](https://github.com/taikoxyz/raiko2/blob/170e0fd7d965b0ee20ac8f9d33295f8fb5d217c6/docs/research/2026-10-29-ethereum-historical-header-proof.md)

Both execution hashes use nine siblings to reach their respective body roots. The complete cached target beacon blocks supplied the body roots and five header fields. The next 13 vector siblings in the completed-period proof open period 1761. The recent path opens offset 1478 of the reference state's block roots. The post-state's cached 38 field roots reproduced its root and supplied the branches for slot and fork. Combining those branches with the two history branches retains the exact missing siblings at ascending generalized indices. The Fork version chunk contains `06000000` followed by 28 zero bytes. The list length chunk contains 1138 as a padded little-endian integer.

| Original public input | SHA-256 |
| --- | --- |
| Committed completed-period fixture | `7eabbeeff217fa8295730bc0fd8b01739560decd8e2f20ca3f9348026fbddea7` |
| Committed recent fixture | `b72e00c404a0159995a8bc6fbd5da5fd4a4adc699ef0e79a0b197495efb80c52` |
| Cached execution RPC batch | `0a93719d8126547b2b654be6a774801c2fd70e3fe717045d11c6dbbde017816b` |
| Cached reference state field roots | `9d4715f6c8b5d3bd7794b0ab9b4a83345b16d474aa7a0990f46e946cf0c6c41d` |
| Cached completed-period target beacon block | `b63907ccc92550aa1dfedd8dc5d6a9eb85fb1169b9c0ea44e336e25e4327aba8` |
| Cached recent target beacon block | `c93de7e05489cfa437ae0d502b6bd5249dac453992d6ad13fd19d192ce3c3d4e` |

The verifier uses the mainnet preset, consensus container definitions through Fulu and the chain-specific activation schedules. A configured Sepolia Gloas boundary ends the supported consensus schemas there. [Consensus schemas](https://github.com/ethereum/consensus-specs/tree/8e7f4dc7128ac850299599a548dcd06a1ca0a8cd) · [Mainnet schedule](https://github.com/eth-clients/mainnet/blob/980aee8893a2291d473c38f63797d5bc370fa381/metadata/config.yaml) · [Sepolia schedule](https://github.com/eth-clients/sepolia/blob/ddd2eb069df914017a3a40672dfb56e7e895e129/metadata/config.yaml) · [Hoodi schedule](https://github.com/eth-clients/hoodi/blob/2a7efb3c530cce7c71702cc98d0f965df2411c11/metadata/config.yaml)

## Current internal L1 recent-window witnesses

`devnet-recent.json` and `devnet-live.json` freeze read-only observations of the
reset internal **L1 chain 32382** on **2026-12-01**. They replace the earlier
November deployment snapshots for this chain ID. The production verifier has one
compiled profile for the current deployment; it does not accept old reset
profiles through a request parameter or a compatibility branch.

The unchanged owned `AnchoredL1Blocks` representation carries two distinct
execution anchors under each Q. The temporary portable producer was reused with
the reviewed new genesis constant. It reconstructs canonical execution RLP/Keccak,
full referenced-state SSZ root, target block/body SSZ roots, both payload branches
and a single shared state multiproof before emitting these compact fixtures.
Native verifier regression execution is a separate gate from producer checks;
neither establishes complete L2 execution, real SGX signing or L1 acceptance.

| Fixture | Q | Q hash | Reference beacon slot | SHA-256 |
| --- | --- | --- | --- | --- |
| `devnet-recent.json` | 1,607 | `0xbd9dafc873647beb1b2360dc1159166387881822c8487d4c34c5e8f7395b65f8` | 1,631 | `db5ef53eb86d27509392d7bbccec22cbd2957e8544fd8a1356b4b5903bd2e95b` |
| `devnet-live.json` | 1,608 | `0xa12a7554d3704b0dff5951e7728e452c74d87f21fe472c6b86602c68958e43a3` | 1,632 | `4fb51a74cec225ad14304f6b6e3a696b93ed3c4dd8d8c5914bd950551861915b` |

| Fixture / opening | Execution height | Execution hash | Beacon slot | Age from Q's parent beacon |
| --- | --- | --- | --- | --- |
| `devnet-recent.json` / anchor | 184 | `0xda42f2dde445f1fe3cf28ff574511e1bee9f801d88c89843799c169444a44a62` | 186 | 17,340 seconds |
| `devnet-recent.json` / anchor | 1,136 | `0x8455f85ee2046e18410267d490b9c0d0a4d9e90162505c0e8a4e021a49f39930` | 1,152 | 5,748 seconds |
| `devnet-live.json` / anchor | 200 | `0x24b9007d5905f9ee25817927c436d56878b149d3abb8fff1f55a632ba3981752` | 202 | 17,160 seconds |
| `devnet-live.json` / anchor | 1,200 | `0x02deaea44779c8e4d1dbae88724341c14868e0b27739a0f243198f8ae5afdfb2` | 1,217 | 4,980 seconds |

Each fixture downloads one full immutable reference state and retains **30**
necessary shared helper nodes, ordered by ascending generalized index, plus nine
payload-to-body siblings per target. State leaves are slot `66`, current fork
version `269`, and the two recent block roots at `69 * 8192 + target_slot % 8192`.
There are no historical-summary or legacy-period openings, host-selected network
constants, extra genesis proof leaves, raw-parent-chain fallback, or omitted
anchor openings. Direct-Q and subset coverage are separate verifier/composer
obligations, preserved by the existing tests.

The oldest frozen target is about 4.82 hours behind its reference. The reset
network is too young to demonstrate one-day or two-week history availability;
these fixtures must not retain the previous deployment's 24-hour evidence claim.

### Compiled current deployment profile

The captured genesis time is **1796089284** (formerly 1794749112), with
12 seconds per slot, 32 slots per epoch and an 8,192-slot recent-root vector.
`PRESET_BASE=interop` retains compatible Fulu dimensions. Bellatrix, Capella,
Deneb, Electra and Fulu activate at epoch zero with versions `0x20000091`,
`0x20000092`, `0x20000093`, `0x20000094`, `0x20000095`; Gloas is disabled at
epoch `18446744073709551615`. The genesis validators root remains
`0x83431ec7fcf92cfc44947fc0418e831c25e1d0806590231c439830db7ad54fda`
(provenance, not an added proof leaf).

These are reviewed image constants. Chain ID alone does not distinguish resets;
a future reset or schedule/preset change requires another explicit profile and
fixture review. Unknown profiles remain rejected. Mainnet/public-network checks
and direct-Q behavior remain separate test controls. Consensus SSZ definitions
are pinned to the revision linked above.

### Read-only source provenance

The numbered names below identify exact standard Beacon API and execution
JSON-RPC response bodies captured by the temporary producer. Only compact proof
material is checked in; full state dumps and endpoint-specific tooling remain
outside the repository.

| Capture | Source response | SHA-256 |
| --- | --- | --- |
| Q 1,607 | `000-chain.json` | `8b15e3fcccefd8308f716443cadc9e687d2040bf874c44f96578e7ab6bb8fb0d` |
| Q 1,607 | `001-genesis.json` | `2396c7a291107e029f827d4686b4da9342b85a2179347d2c89c12ae60b758096` |
| Q 1,607 | `002-spec.json` | `5ae4c3594c26832b71b2de635aeaa645c0703dd664b5205d6318874d3122b434` |
| Q 1,607 | `003-q.json` | `0961744a2c3d6dc40e72fc5cc827ac7d5bb588521dde8b71a818376f916b8ce4` |
| Q 1,607 | `004-reference-header.json` | `3450aadf7a61c34713e0c1b9d284f65eaa907dec5579597b6dcd80d3cc9da3d5` |
| Q 1,607 | `005-reference-state.json` | `3f1b05f65ee2fb9a04af3540fa0941ad8f010b8af9d01d319aae96add52f8d50` |
| Q 1,607 | `006-anchor-184.json` | `b734fd6115c3767eacb2ff558fb4351cb9dbc69ef20814c6f0b3644b19dd520d` |
| Q 1,607 | `007-beacon-184.json` | `a3960e8df415e7bdaad74de8f3c70ded66be4467f6fae86156020a2d68bcffc2` |
| Q 1,607 | `008-anchor-1136.json` | `1f772262ac8fc190e2f99f1cec8de8b97fc1fef30f110624f56bb6baccf6b844` |
| Q 1,607 | `009-beacon-1136.json` | `1c3cb6b757c1770e7fad6bed45d9af8e0bbfa916b22a59a6eb75e91464ec10df` |
| Q 1,608 | `000-chain.json` | `8b15e3fcccefd8308f716443cadc9e687d2040bf874c44f96578e7ab6bb8fb0d` |
| Q 1,608 | `001-genesis.json` | `2396c7a291107e029f827d4686b4da9342b85a2179347d2c89c12ae60b758096` |
| Q 1,608 | `002-spec.json` | `5ae4c3594c26832b71b2de635aeaa645c0703dd664b5205d6318874d3122b434` |
| Q 1,608 | `003-q.json` | `c8c3cac5bd4db07022f1ee1db3945f1d6048494ceacdbc73aa2aac9ed81f7726` |
| Q 1,608 | `004-reference-header.json` | `a177a1f8da75cb3c36f127953bd9e18fec65c0ba2b9d20c55036e2fb1ea470ce` |
| Q 1,608 | `005-reference-state.json` | `dc22fa04a09938857643aa466dbc2d29ece4ece5221b8b17318450ad58161183` |
| Q 1,608 | `006-anchor-200.json` | `c2229ba88a3421692331f12cea61cb871e600dbcfe32465340788b203930dbf3` |
| Q 1,608 | `007-beacon-200.json` | `51f173237ff263368ece10aaaf135dc63acf8ece5bc2624ec2d5d09b263e6892` |
| Q 1,608 | `008-anchor-1200.json` | `1ae59224da899e2d34034dc3329f6623ba07f2f5886ac2f1c2eff2d5b548a6a9` |
| Q 1,608 | `009-beacon-1200.json` | `615ca20d205b19183346fa5a0baf1c079a1e58b1582c37058197c9e4f40ecb2b` |
