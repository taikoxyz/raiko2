//! Complete retained-context PoC controls use real EVM execution, MPT roots and native QCs.
use super::*;
use crate::etna::{etna_devnet_config, verify_range_input_acceptance, EtnaAcceptancePolicy};

fn fixture_with_context(count: usize, overrides: &[(U256, U256)]) -> Fixture {
    Fixture::with_fixture_parameters(
        count,
        Candidate::Valid,
        U256::from(1),
        false,
        overrides,
        U256::from(0x0701),
        Some(4),
    )
}
fn policy(input: &ConsensusRangeInput<ExecutionWitness>) -> EtnaAcceptancePolicy {
    EtnaAcceptancePolicy::devnet(
        input.range.statement.l1_chain_id,
        input.range.statement.inbox,
        STAKING,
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
    let resources = fixture.execution.witnesses[start..]
        .iter()
        .map(|witness| EtnaBlockExecutionWitness {
            witness,
            ancestor_headers: &witness.headers,
        })
        .collect::<Vec<_>>();
    let config = etna_devnet_config(167_001, input.range.blocks[0].execution_header.timestamp)?;
    verify_range_input_acceptance(input, source, &resources, &[], &config, policy)
}

#[test]
fn native_acceptance_verifies_genuine_ranges_and_exports_sgx_request() {
    for (count, start) in [(1, 0), (2, 0), (3, 0), (4, 2), (100, 0)] {
        let fixture = fixture_with_context(count, &[]);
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

fn export_request(
    fixture: &Fixture,
    input: &ConsensusRangeInput<ExecutionWitness>,
    source: &InputDataSource,
    digest: B256,
    output_env: &str,
) {
    if let Some(path) = std::env::var_os(output_env) {
        let executions = fixture.execution.witnesses.iter().map(|witness| serde_json::json!({"witness": witness, "ancestor_headers": witness.headers})).collect::<Vec<_>>();
        let request = serde_json::json!({
            "schema": "raiko2-etna-request-v1",
            "payload": {
                "input": input, "data_source": source, "executions": executions,
                "shared_state_nodes": [], "staking": STAKING,
                "unsettled_limit": parameters().max_uncheckpointed,
                "verifier_address": Address::with_last_byte(0x99),
                "expected_statement_hash": digest,
            }
        });
        let bytes = serde_json::to_vec(&request).unwrap();
        assert!(
            bytes.len() < 64 * 1024 * 1024,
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
        (U256::from(270), U256::from(2), "checkpoint"),
        (U256::from(293), U256::from(1) << 48, "ruleset"),
        (
            U256::from(293),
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

/// A later slot-282 write must not change the timing fixed by this generation's origin.
#[test]
fn native_acceptance_uses_immutable_origin_timing_instead_of_q_slot_282() {
    let timing_slot = U256::from_be_bytes(origin_slots(2)[0].0) + U256::from(4);
    for mutable in [
        U256::ZERO,
        U256::MAX,
        U256::from(1151) << 48,
        U256::from(3600) | (U256::from(7200) << 48),
    ] {
        let fixture = fixture_with_context(
            2,
            &[
                (timing_slot, U256::from(1) | (U256::from(1152) << 48)),
                (U256::from(282), mutable),
            ],
        );
        let (input, source, _) = owned(&fixture, 0);
        let result = verify_acceptance(&fixture, 0, &input, &source, &policy(&input));
        assert!(
            result.is_ok(),
            "mutable slot 282 must be irrelevant: {result:#?}"
        );
    }
}

/// Valid mutable settings must not impose a stricter limit than the fixed generation policy.
#[test]
fn native_acceptance_enforces_the_immutable_generation_age_at_its_boundary() {
    let timing_slot = U256::from_be_bytes(origin_slots(2)[0].0) + U256::from(4);
    for age in [1152u64, 1153, 7200, 7201] {
        let fixture = Fixture::with_fixture_parameters(
            2,
            Candidate::Valid,
            U256::from(1),
            false,
            &[(timing_slot, U256::from(3600) | (U256::from(7200) << 48))],
            U256::from(0x0701),
            Some(age),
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

/// Valid mutable settings cannot repair a malformed immutable generation timing word.
#[test]
fn native_acceptance_rejects_invalid_origin_timing_even_if_slot_282_is_valid() {
    let timing_slot = U256::from_be_bytes(origin_slots(2)[0].0) + U256::from(4);
    for invalid in [
        U256::ZERO,
        U256::from(1152) << 48, // A zero FI delay is invalid independently of anchor age.
        U256::from(1) | (U256::from(1151) << 48),
        U256::from(1) << 96,
    ] {
        let fixture = fixture_with_context(2, &[(timing_slot, invalid)]);
        let (input, source, _) = owned(&fixture, 0);
        assert!(verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).is_err());
    }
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
fn native_acceptance_rejects_pending_and_noncanonical_authenticated_fi_queues() {
    for word in [U256::from(5) << 48, U256::from(1), U256::ONE << 96] {
        for (count, start) in [(1, 0), (2, 1)] {
            let fixture = fixture_with_context(count, &[(U256::from(281), word)]);
            let (input, source, _) = owned(&fixture, start);
            let error =
                verify_acceptance(&fixture, start, &input, &source, &policy(&input)).unwrap_err();
            assert!(
                format!("{error:#}").contains("forced inclusion"),
                "{word}, start={start}: {error:#}"
            );
        }
    }
}

#[test]
fn native_acceptance_preserves_historical_nonzero_constant_fi_cursor() {
    for cursor in [7, etna_core::params::UINT48_MAX] {
        let packed = U256::from(3) | (U256::from(cursor) << 48);
        let fixture = fixture_with_context(1, &[(U256::from(281), packed)]);
        let (mut input, source, _) = owned(&fixture, 0);
        input.range.statement.forced_inclusion_head_before = U256::from(cursor);
        input.range.statement.input.forced_inclusion_head = U256::from(cursor);
        input.range.post_block_cursors.fill(cursor);
        let digest = verify_acceptance(&fixture, 0, &input, &source, &policy(&input)).unwrap();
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
