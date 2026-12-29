use super::*;
use alloy_primitives::{Address, B256, Bytes, U256, map::AddressMap};
use alloy_trie::TrieAccount;
use raiko2_primitives::{WitnessHeader, WitnessStateNode};
use raiko2_protocol_etna::statement::LandInput;
use raiko2_provider::AccountProofWitnessNodes;

#[derive(Default)]
struct FixtureProvider {
    block_numbers: Vec<u64>,
    execution_heights: Vec<u64>,
    blocks: Vec<Block>,
    witnesses: Vec<ExecutionWitness>,
    storage_targets: StorageProofTargets,
    storage_nodes: AccountProofWitnessNodes,
    #[cfg(feature = "etna-host")]
    block_reads: Option<std::sync::Mutex<Vec<Vec<u64>>>>,
    #[cfg(feature = "etna-host")]
    header_reads: Option<std::sync::Mutex<Vec<Vec<u64>>>>,
}

impl FixtureProvider {
    fn block_window(&self, heights: &[u64]) -> &[Block] {
        let first = self
            .block_numbers
            .iter()
            .position(|height| height == &heights[0])
            .unwrap();
        let end = first + heights.len();
        assert_eq!(heights, &self.block_numbers[first..end]);
        &self.blocks[first..end.min(self.blocks.len())]
    }
}

#[async_trait::async_trait]
impl Provider for FixtureProvider {
    async fn batch_blocks(&self, blocks: &[u64]) -> RaikoResult<Vec<Block>> {
        #[cfg(feature = "etna-host")]
        if let Some(reads) = &self.block_reads {
            reads.lock().unwrap().push(blocks.to_vec());
        }
        Ok(self.block_window(blocks).to_vec())
    }

    async fn batch_l2_headers(&self, blocks: &[u64]) -> RaikoResult<Vec<Header>> {
        #[cfg(feature = "etna-host")]
        if let Some(reads) = &self.header_reads {
            reads.lock().unwrap().push(blocks.to_vec());
        }
        Ok(self
            .block_window(blocks)
            .iter()
            .map(|block| block.header.clone())
            .collect())
    }

    async fn batch_accounts(
        &self,
        _blocks: &[u64],
        _accounts: &[Vec<Address>],
    ) -> RaikoResult<Vec<AddressMap<TrieAccount>>> {
        panic!("Etna execution collection only needs supplemental storage proofs");
    }

    async fn batch_l1_headers(&self, _blocks: &[u64]) -> RaikoResult<Vec<Header>> {
        panic!("collecting a caller-selected range does not require L1 membership");
    }

    async fn batch_witnesses(&self, blocks: &[u64]) -> RaikoResult<Vec<ExecutionWitness>> {
        assert!(!blocks.is_empty() && blocks == self.execution_heights);
        Ok(self.witnesses.clone())
    }

    async fn batch_storage_proof_witnesses(
        &self,
        blocks: &[u64],
        targets: &StorageProofTargets,
    ) -> RaikoResult<AccountProofWitnessNodes> {
        assert!(!blocks.is_empty() && blocks == self.execution_heights);
        assert_eq!(*targets, self.storage_targets);
        Ok(self.storage_nodes.clone())
    }
}

fn proof_node(parent_height: u64) -> WitnessStateNode {
    WitnessStateNode::from_bytes(Bytes::copy_from_slice(&parent_height.to_be_bytes()))
}

fn fixture(first_ancestor: u64, parent: u64, last: u64) -> (FixtureProvider, LandStatementInput) {
    let mut parent_hash = B256::ZERO;
    let blocks = (first_ancestor..=last)
        .map(|number| {
            let header = Header {
                number,
                parent_hash,
                state_root: B256::repeat_byte(0x42),
                ..Header::default()
            };
            parent_hash = header.hash_slow();
            Block {
                header,
                ..Block::default()
            }
        })
        .collect::<Vec<_>>();
    let parent_header = &blocks[usize::try_from(parent - first_ancestor).unwrap()].header;
    let last_header = &blocks.last().unwrap().header;
    let statement = LandStatementInput {
        l1_chain_id: U256::from(1),
        l2_chain_id: U256::from(2),
        inbox: Address::repeat_byte(0x52),
        generation: U256::ONE,
        parent_hash: parent_header.hash_slow(),
        parent_comet_hash: B256::ZERO,
        config_hash: B256::ZERO,
        input: LandInput {
            parent_height: U256::from(parent),
            last_height: U256::from(last),
            last_block_hash: last_header.hash_slow(),
            last_comet_hash: B256::ZERO,
            last_state_root: last_header.state_root,
            l1_reference_block_number: U256::from(100),
        },
        l1_reference_block_hash: B256::repeat_byte(0x37),
        blob_hashes: vec![],
        cut_leaves: (parent + 1..last).map(|_| B256::ZERO).collect(),
    };
    let debug_node = proof_node(0xff00);
    let execution_heights = (parent + 1..=last).collect::<Vec<_>>();
    let witnesses = execution_heights
        .iter()
        .map(|&number| ExecutionWitness {
            state: vec![
                debug_node.clone(),
                proof_node(number - 1),
                debug_node.clone(),
            ],
            codes: vec![Bytes::from_static(b"code")],
            keys: vec![Bytes::copy_from_slice(&number.to_be_bytes())],
            headers: vec![WitnessHeader::default()],
            ..ExecutionWitness::default()
        })
        .collect();
    let storage_targets = execution_heights
        .iter()
        .map(|&number| {
            vec![(
                Address::repeat_byte(0x23),
                vec![B256::left_padding_from(&number.to_be_bytes())],
            )]
        })
        .collect();
    let storage_nodes = execution_heights
        .iter()
        .map(|&number| vec![proof_node(number - 1), proof_node(number - 1 + 1024)])
        .collect();

    (
        FixtureProvider {
            block_numbers: (first_ancestor..=last).collect(),
            execution_heights,
            blocks,
            witnesses,
            storage_targets,
            storage_nodes,
            #[cfg(feature = "etna-host")]
            block_reads: None,
            #[cfg(feature = "etna-host")]
            header_reads: None,
        },
        statement,
    )
}

async fn collect(
    provider: &FixtureProvider,
    statement: &LandStatementInput,
) -> RaikoResult<EtnaExecutionResources> {
    collect_etna_execution_resources(provider, statement, &provider.storage_targets, 2).await
}

async fn assert_preflight_error(
    provider: &FixtureProvider,
    statement: &LandStatementInput,
    expected: &str,
) {
    let error = collect(provider, statement).await.unwrap_err();
    assert!(
        matches!(&error, RaikoError::Preflight(message) if message.contains(expected)),
        "{error}"
    );
}

#[tokio::test]
async fn collects_exact_caller_selected_range_and_full_ancestry() {
    let (provider, statement) = fixture(45, 300, 302);
    let result = collect(&provider, &statement).await.unwrap();

    assert_eq!(result.parent_header, provider.blocks[255].header);
    assert_eq!(result.parent_header.hash_slow(), statement.parent_hash);
    assert_eq!(result.blocks, provider.blocks[256..]);
    assert_eq!(result.witnesses.len(), 2);
    assert_eq!(result.ancestor_headers.len(), 255);
    for (ancestor, source) in result.ancestor_headers.iter().zip(&provider.blocks) {
        assert_eq!(ancestor, &source.header);
    }
    for (index, witness) in result.witnesses.iter().enumerate() {
        assert_eq!(witness.codes, provider.witnesses[index].codes);
        assert_eq!(witness.keys, provider.witnesses[index].keys);
        assert!(witness.headers.is_empty());
        assert!(witness.state_indices.is_empty());
        assert_eq!(witness.state.len(), 3);
        assert!(
            witness
                .state
                .windows(2)
                .all(|pair| pair[0].hash() < pair[1].hash())
        );
        assert!(witness.state.contains(&proof_node(0xff00)));
        assert!(
            witness
                .state
                .contains(&proof_node(300 + u64::try_from(index).unwrap()))
        );
        assert!(
            witness
                .state
                .contains(&proof_node(1324 + u64::try_from(index).unwrap()))
        );
    }
}

#[tokio::test]
async fn uses_genesis_prefix_without_requesting_execution_at_genesis() {
    let (provider, statement) = fixture(0, 0, 2);
    let result = collect(&provider, &statement).await.unwrap();

    assert_eq!(result.parent_header, provider.blocks[0].header);
    assert_eq!(result.blocks, provider.blocks[1..]);
    assert!(result.ancestor_headers.is_empty());
}

#[tokio::test]
async fn rejects_incomplete_reordered_and_unlinked_block_windows() {
    let (mut provider, statement) = fixture(45, 300, 302);
    provider.blocks.pop();
    assert_preflight_error(&provider, &statement, "block batch length").await;

    let (mut provider, statement) = fixture(45, 300, 302);
    provider.blocks.swap(254, 255);
    assert_preflight_error(&provider, &statement, "block number mismatch").await;

    let (mut provider, statement) = fixture(45, 300, 302);
    provider.blocks[0].header.timestamp += 1;
    assert_preflight_error(&provider, &statement, "parent hash mismatch").await;

    let (mut provider, statement) = fixture(45, 300, 302);
    provider.blocks[256].header.parent_hash = B256::ZERO;
    assert_preflight_error(&provider, &statement, "parent hash mismatch at height 301").await;

    let (mut provider, statement) = fixture(45, 300, 302);
    provider.blocks[256].header.timestamp += 1;
    assert_preflight_error(&provider, &statement, "parent hash mismatch").await;
}

#[tokio::test]
async fn rejects_mismatched_statement_execution_endpoints() {
    let (provider, mut statement) = fixture(0, 1, 3);
    let original = statement.clone();
    statement.parent_hash = B256::ZERO;
    assert_preflight_error(&provider, &statement, "origin execution hash").await;

    statement = original.clone();
    statement.input.last_block_hash = B256::ZERO;
    assert_preflight_error(&provider, &statement, "terminal execution hash").await;

    statement = original;
    statement.input.last_state_root = B256::ZERO;
    assert_preflight_error(&provider, &statement, "terminal state root").await;
}

#[tokio::test]
async fn rejects_missing_witness_and_proof_batches() {
    let (mut provider, statement) = fixture(0, 1, 3);
    let witness = provider.witnesses.pop().unwrap();
    assert_preflight_error(&provider, &statement, "witness batch length").await;
    provider.witnesses.push(witness);

    provider.storage_nodes.pop();
    assert_preflight_error(&provider, &statement, "storage proof batch length").await;
}

#[tokio::test]
async fn rejects_unresolved_shared_witness_indices() {
    let (mut provider, statement) = fixture(0, 1, 3);
    provider.witnesses[0].state_indices = vec![0];

    assert_preflight_error(&provider, &statement, "shared state indices").await;
}

#[tokio::test]
async fn rejects_invalid_ranges_and_targets_before_rpc() {
    // An unexpected provider call panics because there are no configured request heights.
    let provider = FixtureProvider::default();
    let (_, mut statement) = fixture(0, 1, 3);
    let original = statement.clone();
    let targets = vec![vec![], vec![]];
    let overflow = (U256::ONE << 96) + U256::from(3);
    let above_uint48 = U256::ONE << 48;
    let cases = [
        (
            U256::ONE,
            U256::from(3),
            0,
            targets.as_slice(),
            "block budget",
        ),
        (
            U256::ONE,
            U256::from(3),
            1,
            targets.as_slice(),
            "block budget",
        ),
        (
            overflow,
            U256::from(3),
            2,
            targets.as_slice(),
            "height range",
        ),
        (U256::ONE, overflow, 2, targets.as_slice(), "height range"),
        (
            U256::ONE,
            above_uint48,
            2,
            targets.as_slice(),
            "height range",
        ),
        (U256::ONE, U256::ONE, 2, targets.as_slice(), "height range"),
        (
            U256::from(4),
            U256::from(3),
            2,
            targets.as_slice(),
            "height range",
        ),
        (
            U256::ONE,
            U256::from(3),
            2,
            &targets[..1],
            "storage target count",
        ),
    ];
    for (parent, last, max_blocks, targets, expected) in cases {
        statement = original.clone();
        statement.input.parent_height = parent;
        statement.input.last_height = last;
        let error =
            collect_etna_execution_resources(&provider, &statement, &targets.to_vec(), max_blocks)
                .await
                .unwrap_err();
        assert!(
            matches!(&error, RaikoError::InvalidRequestConfig(message) if message.contains(expected)),
            "{error}"
        );
    }
}

#[cfg(feature = "etna-host")]
#[tokio::test]
async fn metered_collection_stops_before_requesting_the_next_header_batch() {
    let (mut provider, statement) = fixture(45, 300, 364);
    provider.block_reads = Some(std::sync::Mutex::new(Vec::new()));
    provider.header_reads = Some(std::sync::Mutex::new(Vec::new()));
    let mut budget = ResourceBudget::new(1);
    let error = collect_execution(
        &provider,
        &statement,
        &provider.storage_targets,
        64,
        Some(&mut budget),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, RaikoError::EtnaResourceLimit(_)), "{error}");
    assert!(
        error
            .to_string()
            .contains("execution header exceeds aggregate resource byte limit"),
        "{error}"
    );
    assert_eq!(
        provider.header_reads.unwrap().into_inner().unwrap(),
        [provider.block_numbers[..METERED_BLOCK_BATCH].to_vec()]
    );
    assert!(
        provider
            .block_reads
            .unwrap()
            .into_inner()
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "etna-host")]
#[tokio::test]
async fn etna_review_full_blocks_are_fetched_only_for_covered_heights() {
    let (mut provider, statement) = fixture(45, 300, 302);
    provider.block_reads = Some(std::sync::Mutex::new(Vec::new()));
    let header_bytes: usize = provider.blocks.iter().map(|b| b.header.length()).sum();
    let mut budget = ResourceBudget::new(header_bytes + 4096);
    let result = collect_execution(
        &provider,
        &statement,
        &provider.storage_targets,
        2,
        Some(&mut budget),
    )
    .await
    .unwrap();
    assert_eq!(result.ancestor_headers.len(), 255);
    assert_eq!(result.ancestor_headers.first().unwrap().number, 45);
    assert_eq!(result.ancestor_headers.last().unwrap().number, 299);
    assert_eq!(
        provider.block_reads.unwrap().into_inner().unwrap(),
        [vec![301, 302]],
        "full execution block RPCs must be limited to the covered interval",
    );
}

#[cfg(feature = "etna-host")]
#[tokio::test]
async fn only_a_missing_manifest_method_uses_the_legacy_witness_batch() {
    use httpmock::MockServer;
    use raiko2_provider::{NetworkProvider, RpcClientConfig};
    use serde_json::json;

    let server = MockServer::start();
    let url = server.base_url();
    let provider = NetworkProvider::new_etna_pair_with_witness_rpc(
        &url,
        &url,
        &url,
        &RpcClientConfig::default(),
        4096,
    )
    .unwrap();
    let blocks = [Block::default()];
    let query = json!({"jsonrpc":"2.0","id":1,"method":"debug_executionWitnessManifestV1","params":[blocks[0].header.hash_slow()]});
    let chain = server.mock(|when, then| {
        when.body_contains("eth_chainId");
        then.json_body(json!({"jsonrpc":"2.0","id":0,"result":"0x1"}));
    });
    let legacy = server.mock(|when, then| {
        when.json_body(
            json!([{"jsonrpc":"2.0","id":1,"method":"debug_executionWitness","params":["0x1"]}]),
        );
        then.json_body(json!([{"jsonrpc":"2.0","id":1,"result":{
            "codes":["0x42"],"state":[],"keys":[],"headers":[]
        }}]));
    });
    for failure in [
        json!({"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no state"}}),
        json!({"jsonrpc":"2.0","id":1,"result":"broken"}),
        json!({"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"missing"}}),
        json!({"jsonrpc":"2.0","id":1,"result":"","error":{"code":-32601,"message":"missing"}}),
    ] {
        let mut invalid = server.mock(|when, then| {
            when.json_body(query.clone());
            then.json_body(failure);
        });
        assert!(
            collect_witnesses(&provider, &[1], &blocks, &vec![vec![]], None)
                .await
                .is_err()
        );
        invalid.assert_hits(1);
        invalid.delete();
    }
    legacy.assert_hits(0);
    chain.assert_hits(0);
    let missing = server.mock(|when, then| {
        when.json_body(query);
        then.json_body(
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"method not found"}}),
        );
    });
    let result = collect_witnesses(&provider, &[1], &blocks, &vec![vec![]], None)
        .await
        .unwrap();
    assert_eq!(result[0].codes, [Bytes::from_static(&[0x42])]);
    missing.assert_hits(1);
    legacy.assert_hits(1);
}

#[cfg(feature = "etna-host")]
#[tokio::test]
async fn execution_nodes_spend_the_packet_budget_and_l1_nodes_the_metadata() {
    use raiko2_guest_common::etna::wire::{
        RAIKO2_ETNA_MAX_METADATA_BYTES as METADATA, RAIKO2_ETNA_MAX_REQUEST_BYTES as PACKET,
    };
    let (mut provider, statement) = fixture(0, 1, 3);
    let node = WitnessStateNode::from_bytes(vec![0; METADATA].into());
    provider.witnesses[0].state.push(node.clone());
    provider.storage_nodes[1].push(node);
    for (limit, fits) in [(PACKET, true), (2 * METADATA, false)] {
        let result = collect_execution(
            &provider,
            &statement,
            &provider.storage_targets,
            2,
            Some(&mut ResourceBudget::new(limit)),
        )
        .await;
        assert_eq!(result.is_ok(), fits);
        assert!(fits || matches!(result, Err(RaikoError::EtnaResourceLimit(_))));
    }
    assert!(matches!(
        ResourceBudget::new(PACKET).charge_witness(&provider.witnesses[0]),
        Err(RaikoError::EtnaResourceLimit(_))
    ));

    // Each execution node still costs metadata for its index.
    let mut budget = ResourceBudget::new(PACKET);
    budget.charge(METADATA, "metadata").unwrap();
    assert!(matches!(
        budget.charge_execution_nodes(&[proof_node(0)]),
        Err(RaikoError::EtnaResourceLimit(_))
    ));
}

#[cfg(feature = "etna-host")]
#[test]
fn only_raw_frames_can_spend_the_extra_packet_budget() {
    use raiko2_guest_common::etna::wire::{
        RAIKO2_ETNA_MAX_METADATA_BYTES as METADATA, RAIKO2_ETNA_MAX_REQUEST_BYTES as PACKET,
    };
    let mut budget = ResourceBudget::new(PACKET);
    budget.charge(METADATA, "metadata").unwrap();
    assert!(matches!(
        budget.charge(1, "metadata"),
        Err(RaikoError::EtnaResourceLimit(_))
    ));
    budget.charge_total(PACKET - METADATA, "frames").unwrap();
    assert!(matches!(
        budget.charge_total(1, "frames"),
        Err(RaikoError::EtnaResourceLimit(_))
    ));
    assert!(
        ResourceBudget::new(METADATA)
            .charge_total(METADATA + 1, "frames")
            .is_err()
    );
}
