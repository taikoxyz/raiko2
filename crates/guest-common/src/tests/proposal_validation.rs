//! Rejections of proposal inputs whose proof carry data disagrees with the manifest.

use super::*;
use raiko2_primitives_shasta::instance::SHASTA_PROPOSAL_ID_MAX;
use raiko2_protocol_shasta::{libhash::hash_proposal, shasta::DerivationSource};

fn assert_rejected_with_message(guest_input: &GuestInput, expected: &str) {
    let err = prove_identity(guest_input).expect_err("guest input should fail validation");
    assert!(
        error_chain_contains(&err, expected),
        "expected error containing '{expected}', got chain: {err:?}",
    );
}

#[test]
fn accepts_witness_is_taiko_mismatch_when_chain_id_matches() {
    let mut guest_input = guest_input_with_single_block();
    let mut second = guest_input.witnesses[0].clone();
    second.block.header.number += 1;
    second.block.header.parent_hash = guest_input.witnesses[0].block.header.hash_slow();
    second.chain_spec.is_taiko = false;
    guest_input.witnesses.push(second);
    guest_input.proof_carry_data =
        build_proof_carry_data_from_witness_spec(&guest_input, ProofType::Native)
            .expect("build carry data");

    prove_identity(&guest_input)
        .expect("guest should ignore witness chain_spec.is_taiko when chain_id matches");
}

#[test]
fn rejects_oversized_initial_proposal_ancestor_header_window() {
    let mut guest_input = guest_input_with_single_block();
    // Make blob usage invalid as well. The cheap header-window guard must win before blob/KZG
    // validation so oversized inputs are rejected without doing proposal blob work.
    guest_input.taiko.proposal_event.proposal.sources = vec![DerivationSource::default()];
    let parent = guest_input.proposal_ancestor_headers[0]
        .full_header()
        .expect("fixture parent header")
        .clone();
    guest_input.proposal_ancestor_headers = (0..=ANCESTOR_HEADER_WINDOW_LIMIT)
        .map(|offset| {
            let mut header = parent.clone();
            header.number = u64::try_from(offset).expect("test header number");
            WitnessHeader::from_header(header)
        })
        .collect();

    assert_rejected_with_message(
        &guest_input,
        "proposal ancestor header count (257) exceeds limit (256)",
    );
}

#[test]
fn rejects_proof_carry_data_proposal_id_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input.proof_carry_data.transition_input.proposal_id += 1;

    assert_rejected_with_message(&guest_input, "proof_carry_data.proposal_id mismatch");
}

#[test]
fn rejects_taiko_proposal_id_mismatch_with_event_proposal_id() {
    let mut guest_input = guest_input_with_single_block();
    guest_input.taiko.proposal_event.proposal.id = (guest_input.taiko.proposal_id + 1)
        .try_into()
        .expect("fits in uint48");
    guest_input.proof_carry_data.transition_input.proposal_hash =
        hash_proposal(&guest_input.taiko.proposal_event.proposal);

    assert_rejected_with_message(&guest_input, "taiko.proposal_id mismatch");
}

#[test]
fn rejects_taiko_proposal_id_outside_uint48() {
    let mut guest_input = guest_input_with_single_block();
    guest_input.taiko.proposal_id = SHASTA_PROPOSAL_ID_MAX + 1;
    guest_input.proof_carry_data.transition_input.proposal_id = guest_input.taiko.proposal_id;

    assert_rejected_with_message(&guest_input, "taiko.proposal_id does not fit in uint48");
}

#[test]
fn rejects_transition_timestamp_outside_uint48() {
    let mut guest_input = guest_input_with_single_block();
    // proposal.timestamp is sol uint48 and cannot exceed the bound; force the carry field only
    // so we exercise the fail-closed validation check before hashing (which aborts on overflow).
    guest_input
        .proof_carry_data
        .transition_input
        .transition
        .timestamp = SHASTA_PROPOSAL_ID_MAX + 1;

    assert_rejected_with_message(
        &guest_input,
        "proof_carry_data.transition.timestamp does not fit in uint48",
    );
}

#[test]
fn rejects_proof_carry_data_actual_prover_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input.proof_carry_data.transition_input.actual_prover = Address::from([0x55; 20]);

    assert_rejected_with_message(&guest_input, "proof_carry_data.actual_prover mismatch");
}

#[test]
fn rejects_proof_carry_data_proposal_hash_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input.proof_carry_data.transition_input.proposal_hash = B256::from([0x66; 32]);

    assert_rejected_with_message(&guest_input, "proof_carry_data.proposal_hash mismatch");
}

#[test]
fn rejects_proof_carry_data_parent_proposal_hash_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input
        .proof_carry_data
        .transition_input
        .parent_proposal_hash = B256::from([0x77; 32]);

    assert_rejected_with_message(
        &guest_input,
        "proof_carry_data.parent_proposal_hash mismatch",
    );
}

#[test]
fn rejects_transition_proposer_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input
        .proof_carry_data
        .transition_input
        .transition
        .proposer = Address::from([0x88; 20]);

    assert_rejected_with_message(
        &guest_input,
        "proof_carry_data.transition.proposer mismatch",
    );
}

#[test]
fn rejects_transition_timestamp_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input
        .proof_carry_data
        .transition_input
        .transition
        .timestamp += 1;

    assert_rejected_with_message(
        &guest_input,
        "proof_carry_data.transition.timestamp mismatch",
    );
}

#[test]
fn rejects_proof_carry_data_parent_block_hash_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input
        .proof_carry_data
        .transition_input
        .parent_block_hash = B256::from([0x99; 32]);

    assert_rejected_with_message(&guest_input, "proof_carry_data.parent_block_hash mismatch");
}

#[test]
fn rejects_checkpoint_block_number_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input
        .proof_carry_data
        .transition_input
        .checkpoint
        .blockNumber = 2u64.try_into().expect("block number fits in uint48");

    assert_rejected_with_message(
        &guest_input,
        "proof_carry_data.checkpoint.blockNumber mismatch",
    );
}

#[test]
fn rejects_checkpoint_state_root_mismatch() {
    let mut guest_input = guest_input_with_single_block();
    guest_input
        .proof_carry_data
        .transition_input
        .checkpoint
        .stateRoot = B256::from([0xAB; 32]);

    assert_rejected_with_message(
        &guest_input,
        "proof_carry_data.checkpoint.stateRoot mismatch",
    );
}

#[test]
fn wraps_validator_error_with_block_index() {
    let guest_input = guest_input_with_single_block();

    let err = prove_shasta_proposal_with_validator(
        &guest_input,
        |_stateless_input, _ancestor_headers, _runtime| Err(anyhow::anyhow!("boom")),
    )
    .expect_err("validator failure should bubble up");

    let messages = err.chain().map(ToString::to_string).collect::<Vec<_>>();
    assert!(messages
        .iter()
        .any(|message| message.contains("stateless block validation failed at index 0")));
    assert!(messages.iter().any(|message| message.contains("boom")));
}

#[test]
fn top_level_proposal_proof_rejects_invalid_blob_usage_before_execution() {
    let mut guest_input = guest_input_with_single_block();
    guest_input.taiko.data_sources.push(Default::default());
    let data_source = guest_input
        .taiko
        .data_sources
        .last_mut()
        .expect("data source should exist");
    data_source.tx_data_from_blob.push(vec![0u8; 32].into());

    let err = prove_shasta_proposal(&guest_input)
        .expect_err("blob usage mismatch should fail before execution");

    assert!(err
        .to_string()
        .contains("proposal mode blob usage verification failed"));
    assert!(err.chain().any(|cause| cause
        .to_string()
        .contains("missing proposal source for data source index 0")));
}
