#![allow(missing_docs)]

use alloy_primitives::{Address, B256};
use raiko2_guest_common::aggregate_shasta_zk_with_verifier;
use raiko2_primitives_shasta::ShastaZkAggregationGuestInput;
use raiko2_protocol_shasta::{libhash::hash_shasta_subproof_input, shasta::ProofCarryData};

#[test]
fn aggregate_rejects_empty_proof_carry_data_vec() {
    let input = ShastaZkAggregationGuestInput {
        image_id: [1u32; 8],
        block_inputs: vec![],
        proof_carry_data_vec: vec![],
        prover_address: Address::ZERO,
    };

    let err = aggregate_shasta_zk_with_verifier(&input, B256::ZERO, |_i, _block_input| Ok(()))
        .expect_err("empty proof carry data should fail");

    assert!(err
        .to_string()
        .contains("proof_carry_data_vec must not be empty"));
}

#[test]
fn aggregate_rejects_block_input_length_mismatch() {
    let proof_carry_data = ProofCarryData::default();
    let input = ShastaZkAggregationGuestInput {
        image_id: [1u32; 8],
        block_inputs: vec![
            hash_shasta_subproof_input(&proof_carry_data),
            hash_shasta_subproof_input(&proof_carry_data),
        ],
        proof_carry_data_vec: vec![proof_carry_data],
        prover_address: Address::ZERO,
    };

    let err = aggregate_shasta_zk_with_verifier(&input, B256::ZERO, |_i, _block_input| Ok(()))
        .expect_err("length mismatch should fail");

    assert!(err
        .to_string()
        .contains("block_inputs/proof_carry_data_vec length mismatch"));
}
