//! What the workload guest measures. The `raiko2-guest-common` tests run every mode.

use alloy_primitives::B256;
use etna_core::{
    comet::{
        codec::decode_canonical_block,
        verify::{data_hash, header_hash},
    },
    domain::DeploymentDomain,
};
use raiko2_guest_common::etna::wire::Raiko2EtnaRequest;
use raiko2_guest_common::etna::{
    etna_devnet_config, verify_blob_range_statement_execution, verify_range_input_acceptance,
    verify_range_input_consensus, ConsensusParameters, EtnaAcceptancePolicy,
};
use raiko2_protocol_etna::{
    body::{BodyChecker, CheckedBody},
    input::ConsensusBlockInput,
    projection::EncodedTransaction,
    range::{ExecutionTransactions, RangeBlock, RangeProjectionContext},
};

/// Runs `mode` on a v9 packet and returns the benchmark journal.
pub fn run(mode: u8, origin_height: u64, max_blocks: usize, bytes: Vec<u8>) -> [u8; 49] {
    let request = Raiko2EtnaRequest::decode(&bytes).expect("Etna request packet");
    drop(bytes);
    let payload = request.payload;
    let input = &payload.input;
    let statement = &input.range.statement;
    let first = input.range.blocks.first().expect("empty range");
    assert!(input.range.blocks.len() <= max_blocks);
    let chain_id = u64::try_from(statement.l2_chain_id).expect("L2 chain ID width");
    let config =
        etna_devnet_config(chain_id, first.execution_header.timestamp).expect("Etna devnet config");
    let policy = EtnaAcceptancePolicy::devnet(
        statement.l1_chain_id,
        chain_id,
        statement.inbox,
        payload.staking,
        payload.unsettled_limit,
        max_blocks,
    );
    // The benchmark prepares the same context for all modes. Full acceptance
    // authenticates its own context from Q using the production relation.
    let context = RangeProjectionContext {
        domain: DeploymentDomain {
            l1_chain_id: statement.l1_chain_id,
            l2_chain_id: statement.l2_chain_id,
            inbox: statement.inbox,
            generation: u64::try_from(statement.generation).expect("generation width"),
        },
        origin_height,
        parent_height: u64::try_from(statement.input.parent_height).expect("parent width"),
        last_height: u64::try_from(statement.input.last_height).expect("last width"),
        parent_el_hash: statement.parent_hash,
        parent_comet_hash: statement.parent_comet_hash,
        last_el_hash: statement.input.last_block_hash,
        last_comet_hash: statement.input.last_comet_hash,
        max_blocks,
        max_envelope_bytes: policy.max_envelope_bytes,
    };
    let parameters = ConsensusParameters {
        staking: policy.chain.staking,
        max_uncheckpointed: policy.chain.unsettled_limit,
        max_block_bytes: policy.max_block_bytes,
        max_commit_bytes: policy.max_commit_bytes,
    };
    let execution_witnesses = payload.execution_witnesses();

    // Preserve identical common setup even for the control and acceptance
    // modes, which do not consume the explicit baseline context.
    std::hint::black_box((
        &config,
        &policy,
        &context,
        &parameters,
        &execution_witnesses,
    ));
    println!("cycle-tracker-report-end: etna_setup");
    println!("cycle-tracker-report-start: etna_verify");
    let digest = match mode {
        0 => {
            // Mode E needs the original envelopes for replay. Certificate and
            // validator checks belong to modes C and A.
            let originals = &input.consensus.original_blocks;
            assert_eq!(originals.len(), input.range.blocks.len());
            let mut checker = BodyChecker::default();
            let bodies = input
                .range
                .blocks
                .iter()
                .zip(originals)
                .map(|(block, raw)| {
                    assert!(!raw.is_empty() && raw.len() <= policy.max_block_bytes);
                    let height = block.execution_header.number;
                    checker
                        .check(raw, &block.comet_header, height, origin_height)
                        .unwrap_or_else(|| decode_body(raw, block))
                })
                .collect::<Vec<_>>();
            let blocks = input
                .range
                .blocks
                .iter()
                .zip(&bodies)
                .map(|(header, body)| RangeBlock::<EncodedTransaction<'_>> {
                    comet_header: &header.comet_header,
                    comet_transactions: &[],
                    execution_header: &header.execution_header,
                    execution_transactions: ExecutionTransactions::FromBody(body),
                })
                .collect::<Vec<_>>();
            input
                .range
                .l1_history
                .with_proof(policy.history_limits, |proof| {
                    verify_blob_range_statement_execution(
                        &payload.data_source,
                        &blocks,
                        &context,
                        &statement.as_statement(),
                        &input.range.parent_execution_header,
                        proof,
                        execution_witnesses,
                        &config,
                    )
                })
                .expect("bounded L1 history")
        }
        1 => verify_range_input_consensus(
            input,
            &payload.data_source,
            &context,
            execution_witnesses,
            policy.history_limits,
            &config,
            &parameters,
        ),
        2 => verify_range_input_acceptance(
            input,
            &payload.data_source,
            execution_witnesses,
            &config,
            &policy,
        ),
        // Pure setup control. This mode does not verify the landing digest.
        3 => Ok(payload.expected_statement_hash),
        _ => panic!("unknown benchmark mode"),
    }
    .expect("Etna relation failed");
    println!("cycle-tracker-report-end: etna_verify");
    assert_eq!(digest, payload.expected_statement_hash);

    let mut journal = [0; 49];
    journal[..16].copy_from_slice(b"ETNA-WORKLOAD-V1");
    journal[16] = mode;
    journal[17..].copy_from_slice(digest.as_slice());
    journal
}

/// The body of a block that needs the complete check, like the first one of a generation.
fn decode_body(raw: &[u8], block: &ConsensusBlockInput) -> CheckedBody<'static> {
    let (_, original) = decode_canonical_block(raw).expect("original Comet block");
    let [envelope] = <[_; 1]>::try_from(original.data).expect("one Comet transaction");
    CheckedBody {
        comet_hash: B256::from_slice(header_hash(&block.comet_header).as_bytes()),
        data_hash: data_hash(core::slice::from_ref(&envelope)),
        transaction: envelope.into(),
        committed: None,
    }
}
