#![no_main]

#[path = "../../guests/sp1/src/crypto.rs"]
mod crypto;
#[path = "../../guests/sp1/src/sys.rs"]
mod sys;
#[path = "../../crates/prover/src/remote_prover/protocol/etna.rs"]
mod wire;

use etna_core::domain::DeploymentDomain;
use raiko2_guest_common::etna::{
    ConsensusParameters, EtnaAcceptancePolicy, EtnaBlockExecutionWitness, etna_devnet_config,
    verify_range_input_acceptance, verify_range_input_consensus, verify_range_input_execution,
};
use raiko2_protocol_etna::range::RangeProjectionContext;
use wire::{RAIKO2_ETNA_MAX_REQUEST_BYTES, RAIKO2_ETNA_REQUEST_SCHEMA, Raiko2EtnaRequest};

sp1_zkvm::entrypoint!(main);

fn main() {
    println!("cycle-tracker-report-start: etna_setup");
    crypto::install_guest_crypto();
    let mode = sp1_zkvm::io::read::<u8>();
    let origin_height = sp1_zkvm::io::read::<u64>();
    let max_blocks = usize::try_from(sp1_zkvm::io::read::<u64>()).expect("block budget width");
    let bytes = sp1_zkvm::io::read_vec();
    assert!(bytes.len() <= RAIKO2_ETNA_MAX_REQUEST_BYTES);
    let request: Raiko2EtnaRequest = serde_json::from_slice(&bytes).expect("Etna request JSON");
    drop(bytes);
    assert_eq!(request.schema, RAIKO2_ETNA_REQUEST_SCHEMA);
    let payload = request.payload;
    let input = &payload.input;
    let statement = &input.range.statement;
    let first = input.range.blocks.first().expect("empty range");
    assert!(input.range.blocks.len() <= max_blocks);
    let config = etna_devnet_config(
        u64::try_from(statement.l2_chain_id).expect("L2 chain ID width"),
        first.execution_header.timestamp,
    )
    .expect("Etna devnet config");
    let policy = EtnaAcceptancePolicy::devnet(
        statement.l1_chain_id,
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
    let execution_witnesses: Vec<_> = payload
        .executions
        .iter()
        .map(|resource| EtnaBlockExecutionWitness {
            witness: &resource.witness,
            ancestor_headers: &resource.ancestor_headers,
        })
        .collect();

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
        0 => verify_range_input_execution(
            &input.range,
            &payload.data_source,
            &context,
            &execution_witnesses,
            &payload.shared_state_nodes,
            policy.history_limits,
            &config,
        ),
        1 => verify_range_input_consensus(
            input,
            &payload.data_source,
            &context,
            &execution_witnesses,
            &payload.shared_state_nodes,
            policy.history_limits,
            &config,
            &parameters,
        ),
        2 => verify_range_input_acceptance(
            input,
            &payload.data_source,
            &execution_witnesses,
            &payload.shared_state_nodes,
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
    sp1_zkvm::io::commit_slice(&journal);
}
