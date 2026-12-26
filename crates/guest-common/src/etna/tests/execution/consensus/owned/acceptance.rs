//! Complete retained-context PoC controls use real EVM execution, MPT roots and native QCs.
use super::*;
use crate::etna::{
    etna_devnet_config, verify_range_input_acceptance,
    wire::{
        Raiko2EtnaPayload, Raiko2EtnaRequest, RAIKO2_ETNA_MAX_REQUEST_BYTES,
        RAIKO2_ETNA_REQUEST_SCHEMA,
    },
    EtnaAcceptancePolicy,
};

fn fixture_with_context(count: usize, overrides: &[(U256, U256)]) -> Fixture {
    fixture_in_generation(count, overrides, 2)
}

fn fixture_in_generation(count: usize, overrides: &[(U256, U256)], generation: u64) -> Fixture {
    Fixture::with_fixture_parameters(
        count,
        Candidate::Valid,
        U256::from(1),
        false,
        overrides,
        U256::from(0x0701),
        Some(FixtureContext {
            generation,
            interval: 4,
        }),
    )
}
fn policy(input: &ConsensusRangeInput<ExecutionWitness>) -> EtnaAcceptancePolicy {
    EtnaAcceptancePolicy::devnet(
        input.range.statement.l1_chain_id,
        L2_CHAIN_ID.get(),
        input.range.statement.inbox,
        staking(),
        parameters().max_uncheckpointed,
        input.range.blocks.len(),
    )
}
fn verify_acceptance(
    fixture: &Fixture,
    start: usize,
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    policy: &EtnaAcceptancePolicy,
) -> anyhow::Result<B256> {
    let resources = fixture.execution.resources(start);
    let config = etna_devnet_config(
        L2_CHAIN_ID.get(),
        input.range.blocks[0].execution_header.timestamp,
    )?;
    verify_range_input_acceptance(input, source, resources, &config, policy)
}

#[test]
fn native_acceptance_verifies_genuine_ranges_and_exports_sgx_request() {
    // At a fresh start both the generation counter and S have zero-valued MPT
    // openings. The L1 start block must still be present in generation zero.
    for (generation, count, start) in [
        (0, 1, 0),
        (2, 1, 0),
        (2, 2, 0),
        (2, 3, 0),
        (2, 4, 2),
        (2, 100, 0),
    ] {
        let fixture = fixture_in_generation(count, &[], generation);
        let (input, source, context) = owned(&fixture, start);
        if count != 100 {
            assert!(
                verify_owned(&fixture, start, &input, &source, &context, &parameters()).is_ok()
            );
        }
        if count == 100 {
            // Synthetic chain with genuine execution/MPT/QCs; not live devnet evidence.
            let mut accepted = policy(&input);
            for limit in [0, 64, 99] {
                accepted.max_blocks = limit;
                let error =
                    verify_acceptance(&fixture, start, &input, &source, &accepted).unwrap_err();
                assert!(
                    error.to_string().contains("block budget"),
                    "{limit}: {error:#}"
                );
            }
        }
        let digest = verify_acceptance(&fixture, start, &input, &source, &policy(&input)).unwrap();
        assert_eq!(
            digest,
            input.range.statement.as_statement().try_digest().unwrap()
        );
        if generation == 0 {
            export_request(
                &fixture,
                &input,
                &source,
                digest,
                "RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT",
            );
        }
        if count == 100 && start == 0 {
            export_request(
                &fixture,
                &input,
                &source,
                digest,
                "RAIKO2_ETNA_TEST_REQUEST_OUTPUT",
            );
        }
    }
}

fn range_request(
    fixture: &Fixture,
    input: ConsensusRangeInput<ExecutionWitness>,
    data_source: InputDataSource,
    digest: B256,
    verifier_address: Address,
) -> Raiko2EtnaRequest {
    let start = fixture.execution.witnesses.len() - input.range.blocks.len();
    let resources = fixture.execution.resources(start);
    let mut request = Raiko2EtnaRequest {
        schema: RAIKO2_ETNA_REQUEST_SCHEMA.to_owned(),
        payload: Raiko2EtnaPayload {
            input,
            data_source,
            executions: resources.blocks.to_vec(),
            ancestor_headers: resources.ancestor_headers.to_vec(),
            shared_state_nodes: Vec::new(),
            shared_codes: Vec::new(),
            staking: staking(),
            unsettled_limit: parameters().max_uncheckpointed,
            verifier_address,
            expected_statement_hash: digest,
        },
    };
    request.payload.compact_execution_state().unwrap();
    request.payload.compact_execution_codes().unwrap();
    request
}

fn qc_request(fixture: &Fixture, start: usize) -> Raiko2EtnaRequest {
    let (input, source, _) = owned(fixture, start);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    range_request(
        fixture,
        input,
        source,
        digest,
        Address::with_last_byte(0x99),
    )
}

fn sgx_digest(request: &Raiko2EtnaRequest) -> anyhow::Result<B256> {
    let payload = &request.payload;
    let first = &payload.input.range.blocks[0].execution_header;
    crate::etna::verify_sgx_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        payload.execution_witnesses(),
        &etna_devnet_config(L2_CHAIN_ID.get(), first.timestamp)?,
        &policy(&payload.input),
    )
}

#[test]
fn sgx_checks_embedded_qcs_even_when_required_commits_verify() {
    // Exercise both committees, the change point with its own valid standalone QC,
    // and the incoming parent QC of a suffix containing just one block.
    for (count, index, start) in [(4, 1, 0), (4, 2, 0), (4, 3, 0), (3, 2, 2)] {
        let mut fixture = fixture_with_context(count, &[]);
        let commit = fixture.execution.authenticated.range.blocks[index]
            .comet
            .last_commit
            .as_mut()
            .unwrap();
        let height = commit.height.value();
        forge_signature(commit);
        independent_reseal_suffix(&mut fixture, index);
        let request = qc_request(&fixture, start);
        let packet = request.encode().unwrap();
        if let (1, Some(path)) = (
            index,
            std::env::var_os("RAIKO2_ETNA_INVALID_QC_TEST_REQUEST_OUTPUT"),
        ) {
            std::fs::write(path, &packet).unwrap();
        }
        crate::etna::verify_sp1_range(packet.into()).unwrap();
        let error = sgx_digest(&request).unwrap_err();
        let reason = format!("{error:#}");
        assert!(
            reason.contains(&format!("embedded QC at predecessor height {height}")),
            "{reason}"
        );
        assert!(reason.contains("signature"), "{reason}");
    }
}

#[test]
fn sgx_requires_strictly_more_than_two_thirds_in_an_embedded_qc() {
    // One of three equal-power votes is absent. The miss bitmap accounts for it,
    // and the other two votes are genuine.
    let fixture = Fixture::with_fixture_parameters(
        2,
        Candidate::Valid,
        U256::from(1),
        true,
        &[],
        U256::from(0x0701),
        Some(FixtureContext {
            generation: 2,
            interval: 4,
        }),
    );
    let request = qc_request(&fixture, 0);
    crate::etna::verify_sp1_range(request.encode().unwrap().into()).unwrap();
    let error = sgx_digest(&request).unwrap_err();
    assert!(
        format!("{error:#}").contains("insufficient commit power"),
        "{error:#}"
    );
}

#[test]
fn sgx_preserves_the_digest_and_still_requires_standalone_commits() {
    for (count, start) in [(1, 0), (4, 0), (4, 2)] {
        let fixture = fixture_with_context(count, &[]);
        let mut request = qc_request(&fixture, start);
        assert_eq!(
            sgx_digest(&request).unwrap(),
            request.payload.expected_statement_hash
        );
        request.payload.input.consensus.required_commits.remove(0);
        assert!(sgx_digest(&request).is_err());
    }
}

fn export_request(
    fixture: &Fixture,
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    digest: B256,
    output_env: &str,
) {
    if let Some(path) = std::env::var_os(output_env) {
        let request = range_request(
            fixture,
            input.clone(),
            source.clone(),
            digest,
            Address::with_last_byte(0x99),
        );
        let bytes = request.encode().unwrap();
        assert!(
            bytes.len() < RAIKO2_ETNA_MAX_REQUEST_BYTES,
            "fixture exceeds Etna HTTP body cap"
        );
        eprintln!(
            "synthetic Etna request: blocks={}, serialized_bytes={}",
            input.range.blocks.len(),
            bytes.len()
        );
        std::fs::write(path, bytes).unwrap();
    }
}

#[test]
fn native_acceptance_rejects_proven_context_words_after_valid_native_composition() {
    let base = fixture_with_context(1, &[]);
    let anchor = etna_core::l1_header::L1HeaderView::from_raw(
        &base.execution.authenticated.range.l1_headers[0],
    )
    .unwrap()
    .timestamp();
    let origin = origin_slots(2);
    for (slot, value, expected) in [
        (U256::from(253), U256::from(2), "checkpoint"),
        (U256::from(260), U256::from(1) << 48, "ruleset"),
        (
            U256::from(260),
            U256::from(anchor - 1) << 144,
            "planned stop",
        ),
        (
            U256::from_be_bytes(origin[1].0),
            U256::from(19),
            "L1 origin",
        ),
        (
            U256::from_be_bytes(origin[2].0),
            U256::from(anchor + 1),
            "initial Comet time",
        ),
    ] {
        let fixture = fixture_with_context(1, &[(slot, value)]);
        let (input, source, context) = owned(&fixture, 0);
        assert!(
            verify_owned(&fixture, 0, &input, &source, &context, &parameters()).is_ok(),
            "native control for {expected}"
        );
        let error =
            verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).expect_err(expected);
        assert!(
            format!("{error:#}").contains(expected),
            "{expected}: {error:#}"
        );
    }
}

/// The generation-0 record is independent of the active recovery generation.
#[test]
fn native_acceptance_requires_the_deployment_start_at_q() {
    let start = origin_slots(0);
    for (slot, value) in [
        (start[1], U256::ZERO),     // Missing start.
        (start[1], U256::from(19)), // After this generation's L1 origin.
        (start[0], U256::ONE),      // After this generation's L2 origin.
        (start[0], U256::ONE << 48),
    ] {
        let fixture = fixture_with_context(
            1,
            &[
                (U256::from_be_bytes(slot.0), value),
                // The former packed start word cannot stand in for the mapping proof.
                (U256::from(272), U256::from(15) << 48),
            ],
        );
        let (input, source, _) = owned(&fixture, 0);
        let error = verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap_err();
        assert!(
            format!("{error:#}").contains("invalid generation origin record"),
            "{error:#}"
        );
    }
}

#[test]
fn native_acceptance_enforces_the_immutable_generation_age_at_its_boundary() {
    let age_slot = U256::from_be_bytes(origin_slots(2)[4].0);
    for age in [1152u64, 1153, 7200, 7201] {
        let fixture = Fixture::with_fixture_parameters(
            2,
            Candidate::Valid,
            U256::from(1),
            false,
            &[(age_slot, U256::from(7200))],
            U256::from(0x0701),
            Some(FixtureContext {
                generation: 2,
                interval: age,
            }),
        );
        let (input, source, context) = owned(&fixture, 0);
        verify_owned(&fixture, 0, &input, &source, &context, &parameters()).unwrap();
        let result = verify_acceptance(&fixture, 0, &input, &source, &policy(&input));
        if age <= 7200 {
            assert!(result.is_ok(), "generation age {age}: {result:#?}");
        } else {
            let error = result.unwrap_err();
            assert!(format!("{error:#}").contains("maximum age"), "{error:#}");
        }
    }
}

#[test]
fn native_acceptance_rejects_invalid_origin_timing() {
    let age_slot = U256::from_be_bytes(origin_slots(2)[4].0);
    for invalid in [
        U256::ZERO,
        U256::from(1151),
        U256::from(1152) | (U256::ONE << 48),
        U256::from(1) | (U256::from(1152) << 48), // Legacy packed word.
    ] {
        let fixture = fixture_with_context(2, &[(age_slot, invalid)]);
        let (input, source, _) = owned(&fixture, 0);
        assert!(verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).is_err());
    }
}

#[test]
fn native_acceptance_distinguishes_amsterdam_block_gas_from_receipt_gas() {
    use alloy_consensus::{proofs::calculate_receipt_root, TxReceipt, TxType};
    use reth_ethereum_primitives::Receipt;
    use reth_revm::primitives::eip7708::{ETH_TRANSFER_LOG_ADDRESS, ETH_TRANSFER_LOG_TOPIC};

    let mut fixture = fixture_with_context(2, &[]);
    let (code, storage) = super::anchor_change::initial_staking_state(&fixture);
    let mut range = fixture.execution.authenticated.range;
    // A zero-value call fits Etna's lower intrinsic limit. A subsequent value transfer
    // creates a new account and commits 120 bytes of state at 1,530 gas per byte.
    let recipient = Address::with_last_byte(0x98);
    let state_gas = 120 * 1_530;
    let charged = state_gas + 21_000;
    range.blocks[0].transactions = vec![signed_call(0, 15_000, recipient, U256::ZERO)];
    range.blocks[1].transactions = vec![signed_call(1, charged, recipient, U256::ONE)];
    fixture.execution = ExecutingRange::from_range(range, Some(code), &storage, vec![]);
    fixture.seal_consensus(false);

    let blocks = &fixture.execution.authenticated.range.blocks;
    assert_eq!(blocks[0].execution.gas_used, 15_000);
    assert_eq!(blocks[1].execution.gas_used, state_gas);
    // Independently encoded EIP-7928 lists: history, beacon roots and staking at index 0,
    // then sender, beneficiary and recipient at index 1. No zero-share treasury access.
    let expected = [
        alloy_primitives::b256!("71fac9f6e9e5a832037522932be5b95c4a2a97b1ee35f70e450a38bacb3741f7"),
        alloy_primitives::b256!("0d3b006ec406b04761606427a5e420284666e8067ac52ba2255976dfbb6f47d4"),
    ];
    for (block, hash) in blocks.iter().zip(expected) {
        assert_eq!(block.execution.block_access_list_hash, Some(hash));
    }
    let sender = blocks[1].transactions[0].recover_signer().unwrap();
    let transfer = alloy_primitives::Log::new(
        ETH_TRANSFER_LOG_ADDRESS,
        vec![
            ETH_TRANSFER_LOG_TOPIC,
            sender.into_word(),
            recipient.into_word(),
        ],
        U256::ONE.to_be_bytes::<32>().to_vec().into(),
    )
    .unwrap();
    let receipt = Receipt {
        tx_type: TxType::Eip1559,
        success: true,
        cumulative_gas_used: charged,
        logs: vec![transfer],
    };
    assert_eq!(
        blocks[1].execution.receipts_root,
        calculate_receipt_root(&[receipt.with_bloom_ref()])
    );
    let (input, source, _) = owned(&fixture, 0);
    let digest = verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap();
    assert_eq!(
        digest,
        input.range.statement.as_statement().try_digest().unwrap()
    );
    export_request(
        &fixture,
        &input,
        &source,
        digest,
        "RAIKO2_ETNA_AMSTERDAM_TEST_REQUEST_OUTPUT",
    );

    // Recommit the payload and sign it again so only replay can catch the wrong total.
    fixture.execution.authenticated.range.blocks[1]
        .execution
        .gas_used = charged;
    fixture.execution.rebind();
    fixture.seal_consensus(false);
    let (input, source, _) = owned(&fixture, 0);
    let error = verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap_err();
    assert!(
        format!("{error:#}").contains("block gas used mismatch"),
        "{error:#}"
    );
}

#[test]
fn native_acceptance_rejects_resigned_wrong_block_access_list_hash() {
    let mut fixture = fixture_with_context(2, &[]);
    let (input, source, _) = owned(&fixture, 0);
    verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap();

    // Even a block without user transactions must record its block-start system accesses.
    // Recommit and sign a header that incorrectly claims an empty list.
    let block = &mut fixture.execution.authenticated.range.blocks[1];
    assert!(block.transactions.is_empty());
    block.execution.block_access_list_hash =
        Some(alloy_eips_execution::eip7928::EMPTY_BLOCK_ACCESS_LIST_HASH);
    fixture.execution.rebind();
    fixture.seal_consensus(false);
    let (input, source, _) = owned(&fixture, 0);
    let error = verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap_err();
    assert!(
        format!("{error:#}").contains("block access list hash mismatch"),
        "{error:#}"
    );
}

#[test]
fn native_acceptance_rejects_gas_and_mix_with_otherwise_valid_execution_and_resigned_qc() {
    for mutation in ["gas", "mix"] {
        let mut fixture = fixture_with_context(1, &[]);
        let header = &mut fixture.execution.authenticated.range.blocks[0].execution;
        if mutation == "gas" {
            header.gas_limit -= 1;
        } else {
            header.mix_hash = B256::ZERO;
        }
        fixture.execution.rebind();
        fixture.seal_consensus(false);
        let (input, source, context) = owned(&fixture, 0);
        assert!(
            verify_owned(&fixture, 0, &input, &source, &context, &parameters()).is_ok(),
            "otherwise valid {mutation} execution must pass component"
        );
        let error =
            verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).expect_err(mutation);
        assert!(format!("{error:#}").contains(mutation), "{error:#}");
    }
}

#[test]
fn native_acceptance_binds_statement_reference_policy_and_actual_state_nodes() {
    let fixture = fixture_with_context(2, &[]);
    for mutation in [
        "Q",
        "Q height",
        "L2 chain",
        "parent",
        "deployment",
        "origin_nodes",
        "anchor_nodes",
        "gas_policy",
    ] {
        let (mut input, source, _) = owned(&fixture, 0);
        let mut accepted = policy(&input);
        match mutation {
            "Q" => input.range.statement.l1_reference_block_hash = B256::ZERO,
            "Q height" => input.range.statement.input.l1_reference_block_number += U256::ONE,
            "L2 chain" => input.range.statement.l2_chain_id += U256::ONE,
            "parent" => input.range.statement.parent_hash = B256::ZERO,
            "deployment" => accepted.chain.inbox = Address::with_last_byte(0x77),
            "origin_nodes" => input.consensus.reference_state.state.clear(),
            "anchor_nodes" => input.consensus.anchors[0].witness.state.clear(),
            "gas_policy" => accepted.chain.block_gas_limit -= 1,
            _ => unreachable!(),
        }
        assert!(
            verify_acceptance(&fixture, 0, &input, &source, &accepted).is_err(),
            "{mutation}"
        );
    }
    assert!(etna_devnet_config(167_000, 100).is_err());
    assert!(etna_devnet_config(167_013, 100).is_err());
}

#[test]
fn native_acceptance_ignores_recovery_nonce_for_carried_and_inherited_anchors() {
    for (count, start) in [(1, 0), (2, 1)] {
        let fixture = fixture_with_context(count, &[(U256::from(259), U256::MAX)]);
        let (input, source, _) = owned(&fixture, start);
        let digest = verify_acceptance(&fixture, start, &input, &source, &policy(&input)).unwrap();
        assert_eq!(
            digest,
            input.range.statement.as_statement().try_digest().unwrap()
        );
    }
}

#[test]
fn native_acceptance_rejects_empty_or_wrong_account_carried_inbox_witnesses() {
    for bad_account in [false, true] {
        let mut fixture = fixture_with_context(1, &[]);
        let range = &mut fixture.execution.authenticated.range;
        let raw_header = range.l1_headers[0].clone();
        let inbox = if bad_account {
            inbox_fixture(Address::repeat_byte(0x44), &[]).1
        } else {
            vec![0xc0]
        };
        range.blocks[0].anchor_witness =
            Some(list(&[&alloy_rlp::encode(raw_header.as_slice()), &inbox]));
        fixture.execution.rebind();
        fixture.seal_consensus(false);
        let (input, source, _) = owned(&fixture, 0);
        let error = verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap_err();
        assert!(format!("{error:#}").contains("Inbox witness"), "{error:#}");
    }
}

#[test]
fn pooled_code_is_available_only_to_blocks_that_reference_it() {
    use crate::etna::verify_sp1_range;

    let fixture = fixture_with_context(3, &[]);
    let (input, source, _) = owned(&fixture, 1);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    let request = range_request(&fixture, input, source, digest, Address::repeat_byte(0x37));
    let run = |r: &Raiko2EtnaRequest| verify_sp1_range(r.encode()?.into());
    run(&request).unwrap();
    let pool = &request.payload.shared_codes;
    assert!(!pool.is_empty());
    let mut inline = request.clone();
    inline.payload.shared_codes.clear();
    for (block, original) in inline
        .payload
        .executions
        .iter_mut()
        .zip(&fixture.execution.witnesses[1..])
    {
        assert!(block.witness.codes.is_empty());
        block.witness.codes = std::mem::take(&mut block.code_indices)
            .into_iter()
            .map(|index| pool[index as usize].clone())
            .collect();
        assert_eq!(block.witness.codes, original.witness.codes);
    }
    assert!(run(&inline).is_err());

    let mut bad = request.clone();
    assert!(bad.payload.compact_execution_codes().is_err());
    bad.payload.executions[1].code_indices.push(u32::MAX);
    assert!(format!("{:#}", run(&bad).unwrap_err()).contains("code index out of bounds"));
    bad = request.clone();
    bad.payload.executions[1].code_indices.clear();
    assert!(
        run(&bad).is_err(),
        "the first block's code must not leak into the second"
    );
    bad = request.clone();
    bad.payload.shared_codes[0] = Bytes::from_static(&[0xef, 0x01]);
    assert!(format!("{:#}", run(&bad).unwrap_err()).contains("invalid witness bytecode"));
    bad = request.clone();
    bad.payload.shared_codes.fill(Bytes::from_static(&[0]));
    assert!(
        run(&bad).is_err(),
        "the account's code hash must still match"
    );
    bad = request.clone();
    bad.payload.executions[1]
        .witness
        .codes
        .push(pool[0].clone());
    assert!(run(&bad).is_err());

    for (i, block) in inline.payload.executions.iter_mut().enumerate() {
        block.witness.codes = vec![Bytes::from(vec![i as u8; 128])];
    }
    inline.payload.compact_execution_codes().unwrap();
    assert_eq!(inline.payload.shared_codes.len(), 2);
    assert_eq!(inline.payload.executions[0].code_indices, [0]);
    assert_eq!(inline.payload.executions[1].code_indices, [1]);
}

#[test]
fn trie_nodes_are_framed_once_and_restored_for_each_block() {
    let fixture = fixture_with_context(3, &[]);
    let (input, source, _) = owned(&fixture, 0);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    let mut request = range_request(&fixture, input, source, digest, Address::repeat_byte(0x37));
    let packet = request.encode().unwrap();
    let decoded = Raiko2EtnaRequest::decode(&packet).unwrap().payload;
    let pool = &decoded.shared_state_nodes;
    let originals = || fixture.execution.witnesses.iter().map(|b| &b.witness.state);
    let unique =
        ExecutionWitness::canonicalize_state_nodes(originals().flatten().cloned().collect());
    assert!(unique.len() < originals().map(Vec::len).sum());
    // The guest builds its node maps faster from nodes in hash order.
    assert_eq!(pool, &unique);
    for (block, original) in decoded.executions.iter().zip(originals()) {
        assert!(block.witness.state.is_empty());
        let indices = &block.witness.state_indices;
        let nodes = indices.iter().map(|&i| pool[i as usize].clone()).collect();
        assert_eq!(
            ExecutionWitness::canonicalize_state_nodes(nodes),
            ExecutionWitness::canonicalize_state_nodes(original.clone())
        );
    }

    // Never rebind an existing index to a new pool.
    assert!(request.payload.compact_execution_state().is_err());
    request.payload.shared_state_nodes.clear();
    assert!(request.payload.compact_execution_state().is_err());
}

fn sp1_request(count: usize) -> Raiko2EtnaRequest {
    let fixture = fixture_with_context(count, &[]);
    let (input, source, _) = owned(&fixture, 0);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    range_request(&fixture, input, source, digest, Address::repeat_byte(0x37))
}

fn sp1_packet(magic: &[u8; 4], metadata: &Raiko2EtnaRequest, frames: &[u8]) -> Vec<u8> {
    let mut packet = magic.to_vec();
    packet.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut packet, metadata).unwrap();
    packet.resize(packet.len().next_multiple_of(8), b' ');
    let len = (packet.len() - 8) as u32;
    packet[4..8].copy_from_slice(&len.to_le_bytes());
    packet.extend_from_slice(frames);
    packet
}

#[test]
fn aligned_sp1_frames_preserve_the_statement_and_reject_malformed_data() {
    use crate::etna::verify_sp1_range;
    let request = sp1_request(2);
    let packet = request.encode().unwrap();
    let mut aligned = request.clone().encode_sp1().unwrap();
    assert!(aligned.starts_with(b"EP10"));
    assert!(aligned.len() < packet.len());
    assert!(Raiko2EtnaRequest::metadata(&aligned).is_err());
    assert!(Raiko2EtnaRequest::decode(&aligned).is_err());
    assert!(Raiko2EtnaRequest::decode_owned(aligned.clone()).is_err());
    let encode = |limit| request.clone().encode_sp1_with_limit(limit);
    assert_eq!(encode(aligned.len()).unwrap(), aligned);
    assert!(encode(aligned.len() - 1).is_err());
    let expected = verify_sp1_range(packet.into()).unwrap();
    assert_eq!(verify_sp1_range(aligned.clone().into()).unwrap(), expected);

    let start = 8 + u32::from_le_bytes(aligned[4..8].try_into().unwrap()) as usize;
    let metadata: Raiko2EtnaRequest = serde_json::from_slice(&aligned[8..start]).unwrap();
    assert!(metadata.payload.input.consensus.original_blocks.is_empty());
    assert!(metadata.payload.data_source.tx_data_from_blob.is_empty());
    let blocks = &request.payload.input.consensus.original_blocks;
    let blobs = &request.payload.data_source.tx_data_from_blob;
    let mut offset = start;
    for frame in blocks.iter().chain(blobs) {
        assert_eq!(offset % 8, 0);
        assert_eq!(
            &aligned[offset..offset + 4],
            &(frame.len() as u32).to_le_bytes()
        );
        let end = offset + 4 + frame.len();
        assert_eq!(&aligned[offset + 4..end], frame);
        let next = end.next_multiple_of(8);
        assert!(aligned[end..next].iter().all(|&b| b == 0));
        for cut in [offset + 3, end - 1, next - 1] {
            assert!(Raiko2EtnaRequest::decode_sp1(aligned[..cut].to_vec().into()).is_err());
        }
        let missing = [&aligned[..offset], &aligned[next..]].concat();
        let extra = [&aligned[..next], &aligned[offset..]].concat();
        assert!(Raiko2EtnaRequest::decode_sp1(missing.into()).is_err());
        assert!(Raiko2EtnaRequest::decode_sp1(extra.into()).is_err());
        let mut bad = aligned.clone();
        bad[offset..offset + 4].fill(0xff);
        assert!(Raiko2EtnaRequest::decode_sp1(bad.into()).is_err());
        if end < next {
            let mut bad = aligned.clone();
            bad[end] = 1;
            assert!(Raiko2EtnaRequest::decode_sp1(bad.into()).is_err());
        }
        let mut tampered = aligned.clone();
        tampered[offset + 4 + 31] ^= 1;
        assert!(verify_sp1_range(tampered.into()).is_err());
        offset = next;
    }
    let mut reordered = aligned.clone();
    let first_len = (4 + blocks[0].len()).next_multiple_of(8);
    let second_len = (4 + blocks[1].len()).next_multiple_of(8);
    reordered[start..start + first_len + second_len].rotate_left(first_len);
    assert!(verify_sp1_range(reordered.into()).is_err());

    // Recreate the retired format with inline JSON and only the aligned code/node frames.
    let legacy = sp1_packet(b"ETP9", &request, &aligned[offset..]);
    assert!(verify_sp1_range(legacy.into()).is_err());

    let first = offset;
    assert!(verify_sp1_range(aligned[..first].to_vec().into()).is_err());
    for _ in &request.payload.shared_codes {
        let len = u32::from_le_bytes(aligned[offset..offset + 4].try_into().unwrap());
        aligned[offset + 7] ^= 0x80;
        offset += 4 + len as usize;
    }
    let nodes = offset;
    for node in &request.payload.shared_state_nodes {
        assert_eq!(offset % 8, 0);
        offset += 8 + node.bytes().len().next_multiple_of(8);
    }
    assert_eq!(offset, aligned.len());
    assert_eq!(verify_sp1_range(aligned.clone().into()).unwrap(), expected);
    for word in [first, first + 4] {
        let mut bad = aligned.clone();
        bad[word..word + 4].fill(0xff);
        assert!(verify_sp1_range(bad.into()).is_err());
    }
    aligned[nodes - 1] = 1;
    let error = verify_sp1_range(aligned.into()).unwrap_err();
    assert!(format!("{error:#}").contains("invalid SP1 execution padding"));
}

#[test]
fn sp1_raw_frames_require_exact_counts_and_empty_inline_fields() {
    let request = sp1_request(1);
    let aligned = request.clone().encode_sp1().unwrap();
    let start = 8 + u32::from_le_bytes(aligned[4..8].try_into().unwrap()) as usize;
    for blocks in [true, false] {
        let mut bad = request.clone();
        let mut metadata: Raiko2EtnaRequest = serde_json::from_slice(&aligned[8..start]).unwrap();
        let (frames, inline) = if blocks {
            (
                &mut bad.payload.input.consensus.original_blocks,
                &mut metadata.payload.input.consensus.original_blocks,
            )
        } else {
            (
                &mut bad.payload.data_source.tx_data_from_blob,
                &mut metadata.payload.data_source.tx_data_from_blob,
            )
        };
        inline.push(frames.pop().unwrap());
        assert!(bad.encode_sp1().is_err());
        let bad = sp1_packet(b"EP10", &metadata, &aligned[start..]);
        assert!(Raiko2EtnaRequest::decode_sp1(bad.into()).is_err());
    }
}

#[test]
fn aligned_sp1_frames_fall_back_to_v9_at_the_packet_cap() {
    let mut request = sp1_request(1);
    // Many short programs make alignment overhead exceed the savings on a single blob.
    let payload = &mut request.payload;
    for n in 0..4096u16 {
        let index = payload.shared_codes.len() as u32;
        payload.executions[0].code_indices.push(index);
        let [hi, lo] = n.to_be_bytes();
        payload.shared_codes.push(Bytes::from(vec![0x61, hi, lo]));
    }
    let packet = request.encode().unwrap();
    let aligned = request.clone().encode_sp1().unwrap();
    assert!(aligned.len() > packet.len());
    let encode = |limit| request.clone().encode_sp1_with_limit(limit);
    assert_eq!(encode(aligned.len() - 1).unwrap(), packet);
    assert_eq!(encode(packet.len()).unwrap(), packet);
    assert!(encode(packet.len() - 1).is_err());
}

#[test]
fn compact_packet_has_one_transaction_source_and_rejects_malformed_metadata() {
    let fixture = fixture_in_generation(1, &[], 0);
    let (input, source, _) = owned(&fixture, 0);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    let request = range_request(&fixture, input, source, digest, Address::repeat_byte(0x37));
    let packet = request.encode().unwrap();
    let meta = Raiko2EtnaRequest::metadata(&packet).unwrap();
    let json: serde_json::Value = serde_json::from_slice(meta).unwrap();
    assert_eq!(json["schema"], "raiko2-etna-request-v9");
    let input = &json["payload"]["input"];
    assert_eq!(
        input["consensus"]["original_blocks"][0],
        serde_json::json!(fixture.originals[0])
    );
    let rejects = |bad: Vec<u8>| {
        assert!(Raiko2EtnaRequest::decode(&bad).is_err());
        assert!(Raiko2EtnaRequest::decode_owned(bad.clone()).is_err());
        assert!(crate::etna::verify_sp1_range(bad.into()).is_err());
    };
    for magic in [b"ETN8", b"ETP8"] {
        let mut bad = packet.clone();
        bad[..4].copy_from_slice(magic);
        rejects(bad);
    }
    let frame = |json: &serde_json::Value| {
        let encoded = serde_json::to_vec(json).unwrap();
        let mut framed = b"ETN9".to_vec();
        framed.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
        framed.extend(encoded);
        framed.extend_from_slice(&packet[8 + meta.len()..]);
        framed
    };
    Raiko2EtnaRequest::decode(&frame(&json)).unwrap();
    let nodes = request.payload.shared_state_nodes.len();
    for field in [
        "comet_transactions",
        "execution_transactions",
        "schema",
        "shared_state_nodes",
        "inline node",
        "skipped node",
        "missing index",
        "extra index",
    ] {
        let mut bad = json.clone();
        let witness = &mut bad["payload"]["executions"][0]["witness"];
        match field {
            "schema" => bad["schema"] = serde_json::json!("raiko2-etna-request-v8"),
            "shared_state_nodes" => bad["payload"][field] = serde_json::json!([]),
            "inline node" => witness["state"] = serde_json::json!(["0x80"]),
            "skipped node" => witness["state_indices"][nodes - 1] = nodes.into(),
            "missing index" => {
                witness["state_indices"].as_array_mut().unwrap().pop();
            }
            "extra index" => {
                let indices = witness["state_indices"].as_array_mut().unwrap();
                indices.push(nodes.into());
            }
            _ => {
                let block = &mut bad["payload"]["input"]["range"]["blocks"][0];
                assert!(block.get(field).is_none());
                block[field] = serde_json::json!([]);
            }
        }
        rejects(frame(&bad));
    }
}

#[test]
fn single_block_packet_uses_raw_code_and_nodes_and_rejects_bad_framing() {
    let fixture = fixture_in_generation(1, &[], 0);
    let (input, source, _) = owned(&fixture, 0);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    let request = range_request(&fixture, input, source, digest, Address::repeat_byte(0x37));
    let block = &request.payload.executions[0];
    assert!(block.witness.codes.is_empty());
    assert!(!block.code_indices.is_empty());
    assert!(block.witness.state.is_empty());
    assert!(!block.witness.state_indices.is_empty());
    let packet = request.encode().unwrap();
    assert_eq!(request.encoded_len().unwrap(), packet.len());
    assert_eq!(&packet[..4], b"ETN9");
    let meta = Raiko2EtnaRequest::metadata(&packet).unwrap();
    let mut offset = 8 + meta.len();
    for code in &request.payload.shared_codes {
        assert_eq!(
            &packet[offset..offset + 4],
            &(code.len() as u32).to_le_bytes()
        );
        offset += 4;
        assert_eq!(&packet[offset..offset + code.len()], code.as_ref());
        offset += code.len();
    }
    let nodes = offset;
    for node in &request.payload.shared_state_nodes {
        let node = node.bytes();
        assert_eq!(
            &packet[offset..offset + 8],
            &(node.len() as u64).to_le_bytes()
        );
        offset += 8;
        assert_eq!(&packet[offset..offset + node.len()], node.as_ref());
        offset += node.len().next_multiple_of(8);
    }
    assert_eq!(offset, packet.len());
    let decoded = Raiko2EtnaRequest::decode(&packet).unwrap();
    assert_eq!(decoded.payload.shared_codes, request.payload.shared_codes);
    assert_eq!(
        decoded.payload.shared_state_nodes,
        request.payload.shared_state_nodes
    );
    assert_eq!(
        decoded.payload.executions[0].code_indices,
        block.code_indices
    );
    // Reference-state nodes are unordered. Compare the verified public input.
    let public = crate::etna::verify_sp1_range(packet.clone().into()).unwrap();
    assert_eq!(
        crate::etna::verify_sp1_range(decoded.encode().unwrap().into()).unwrap(),
        public
    );

    for end in [
        0,
        3,
        7,
        8 + meta.len() - 1,
        8 + meta.len(),
        nodes,
        nodes + 7,
        nodes + 8,
        packet.len() - 1,
    ] {
        assert!(Raiko2EtnaRequest::decode(&packet[..end]).is_err());
        assert!(Raiko2EtnaRequest::decode_owned(packet[..end].to_vec()).is_err());
    }
    assert!(Raiko2EtnaRequest::decode(meta).is_err());
    for bytes in [
        0..4,
        4..8,
        8 + meta.len()..12 + meta.len(),
        nodes..nodes + 8,
    ] {
        let mut bad = packet.clone();
        bad[bytes].fill(0xff);
        assert!(Raiko2EtnaRequest::decode(&bad).is_err());
        assert!(Raiko2EtnaRequest::decode_owned(bad).is_err());
    }
    let mut extra = packet;
    extra.extend_from_slice(&[0; 4]);
    assert!(Raiko2EtnaRequest::decode(&extra).is_err());
    assert!(Raiko2EtnaRequest::decode_owned(extra).is_err());
}

#[test]
fn both_backends_retain_large_frames_in_the_input_buffer() {
    use crate::etna::wire::RAIKO2_ETNA_MAX_METADATA_BYTES;
    let fixture = fixture_in_generation(1, &[], 0);
    let (input, source, _) = owned(&fixture, 0);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    let mut request = range_request(&fixture, input, source, digest, Address::repeat_byte(0x37));
    let payload = &mut request.payload;
    const FRAME_SIZE: usize = 24 * 1024;
    let block = &mut payload.executions[0];
    for _ in 0..=RAIKO2_ETNA_MAX_METADATA_BYTES / FRAME_SIZE {
        let index = payload.shared_codes.len() as u32;
        let mut frame = vec![0; FRAME_SIZE];
        frame[1..5].copy_from_slice(&index.to_le_bytes());
        let frame = Bytes::from(frame);
        block.code_indices.push(index);
        payload.shared_codes.push(frame.clone());
        let index = payload.shared_state_nodes.len() as u32;
        block.witness.state_indices.push(index);
        payload
            .shared_state_nodes
            .push(WitnessStateNode::from_bytes(frame));
    }
    let packet = request.encode().unwrap();
    assert!(packet.len() > 2 * RAIKO2_ETNA_MAX_METADATA_BYTES);
    assert_eq!(request.encoded_len().unwrap(), packet.len());

    let input_buffer = packet.as_ptr_range();
    let decoded = Raiko2EtnaRequest::decode_owned(packet).unwrap();
    let (decoded, payload) = (decoded.payload, request.payload);
    assert_eq!(decoded.shared_codes, payload.shared_codes);
    assert_eq!(decoded.shared_state_nodes, payload.shared_state_nodes);
    let nodes = decoded.shared_state_nodes.iter().map(|node| node.bytes());
    for frame in decoded.shared_codes.iter().chain(nodes) {
        assert!(input_buffer.contains(&frame.as_ptr()));
    }
}

#[test]
fn sp1_range_accepts_the_hoodi_devnet() {
    L2_CHAIN_ID.set(167_100);
    let request = sp1_request(3);
    let payload = &request.payload;
    let expected = raiko2_protocol_shasta::libhash::hash_public_input(
        payload.expected_statement_hash,
        167_100,
        payload.verifier_address,
        Address::ZERO,
    );
    let packet = request.encode().unwrap();
    assert_eq!(
        crate::etna::verify_sp1_range(packet.into()).unwrap(),
        expected
    );
}

#[test]
fn sp1_range_binds_verified_statement_to_child_and_rejects_incomplete_context() {
    use crate::etna::verify_sp1_range;
    let fixture = fixture_with_context(3, &[]);
    let (input, data_source, _) = owned(&fixture, 1);
    let digest = input.range.statement.as_statement().try_digest().unwrap();
    let child = Address::repeat_byte(0x37);
    let request = range_request(&fixture, input, data_source, digest, child);
    let run = |r: &Raiko2EtnaRequest| verify_sp1_range(r.encode()?.into());
    // Independently encode Solidity's five ABI words, including the zero signer.
    let mut words = [0u8; 160];
    words[..12].copy_from_slice(b"VERIFY_PROOF");
    words[56..64].copy_from_slice(&167_001u64.to_be_bytes());
    words[76..96].copy_from_slice(child.as_slice());
    words[96..128].copy_from_slice(digest.as_slice());
    assert_eq!(run(&request).unwrap(), alloy_primitives::keccak256(words));

    let mut bad = request.clone();
    bad.schema = "raiko2-etna-request-v5".to_owned();
    assert!(run(&bad).is_err());
    bad = request.clone();
    bad.payload.ancestor_headers.clear();
    assert!(run(&bad).is_err());
    bad = request.clone();
    bad.payload.ancestor_headers[0].state_root = B256::ZERO;
    assert!(run(&bad).is_err());
    bad = request.clone();
    bad.payload.executions[1]
        .witness
        .headers
        .push(WitnessHeader::from_header(
            request.payload.input.range.blocks[0]
                .execution_header
                .clone(),
        ));
    assert!(run(&bad).is_err());
    bad = request.clone();
    bad.payload.verifier_address = Address::ZERO;
    assert!(run(&bad).is_err());
    bad = request.clone();
    bad.payload.expected_statement_hash = B256::repeat_byte(1);
    assert!(run(&bad).is_err());
    bad = request.clone();
    bad.payload.unsettled_limit += 1;
    assert!(run(&bad).is_err());
    bad = request;
    bad.payload.input.consensus.required_commits.remove(0);
    assert!(run(&bad).is_err());
}
