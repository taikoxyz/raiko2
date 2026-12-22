//! Owned input preservation, caller-budget and authority-field regressions.

use alloy_primitives::{Address, B256, U256};
use raiko2_protocol_etna::{
    input::{AnchorHeaderInput, AnchoredL1Blocks, LandStatementInput, RangeInput},
    l1_history::{HistoryHop, HistoryProof, L1HistoryError, L1HistoryLimits},
    statement::LandInput,
};

fn statement() -> LandStatementInput {
    LandStatementInput {
        l1_chain_id: U256::from(1),
        l2_chain_id: U256::from(2),
        inbox: Address::repeat_byte(3),
        generation: U256::from(5),
        parent_hash: B256::repeat_byte(6),
        parent_comet_hash: B256::repeat_byte(7),
        config_hash: B256::repeat_byte(8),
        input: LandInput {
            parent_height: U256::from(9),
            last_height: U256::from(11),
            last_block_hash: B256::repeat_byte(10),
            last_comet_hash: B256::repeat_byte(11),
            last_state_root: B256::repeat_byte(12),
            l1_reference_block_number: U256::from(13),
        },
        l1_reference_block_hash: B256::repeat_byte(16),
        blob_hashes: vec![B256::repeat_byte(17)],
        cut_leaves: vec![B256::repeat_byte(19)],
    }
}

fn history() -> AnchoredL1Blocks {
    let proof = HistoryProof {
        nonce: 1,
        balance: U256::from(2),
        storage_root: B256::repeat_byte(3),
        account_proof: vec![vec![4, 5].into()],
        storage_proof: vec![vec![6].into()],
    };
    AnchoredL1Blocks {
        reference_header: vec![0, 128, 255],
        anchors: vec![AnchorHeaderInput {
            raw_header: vec![255, 0, 1],
            intermediates: vec![HistoryHop {
                raw_header: vec![3, 2, 1].into(),
                proof: Some(proof.clone()),
            }],
            proof: Some(proof),
        }],
    }
}

#[test]
fn owned_statement_roundtrip_preserves_complete_preimage() {
    let original = statement();
    let decoded: LandStatementInput =
        serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(
        decoded.as_statement().preimage(),
        original.as_statement().preimage()
    );
    assert_eq!(
        decoded.as_statement().try_digest(),
        original.as_statement().try_digest()
    );
    let mut encoded = serde_json::to_value(original).unwrap();
    encoded["input"]["host_verified"] = true.into();
    assert!(serde_json::from_value::<LandStatementInput>(encoded).is_err());
}

#[test]
fn current_statement_rejects_superseded_registry_and_snapshot_fields() {
    for field in ["registry", "committee_config_hash"] {
        let mut encoded = serde_json::to_value(statement()).unwrap();
        encoded[field] = if field == "registry" {
            serde_json::to_value(Address::ZERO).unwrap()
        } else {
            serde_json::to_value(B256::ZERO).unwrap()
        };
        assert!(
            serde_json::from_value::<LandStatementInput>(encoded).is_err(),
            "{field}"
        );
    }
    let mut encoded = serde_json::to_value(statement()).unwrap();
    encoded["input"]["active_committee_snapshot"] = serde_json::json!("0x0");
    assert!(serde_json::from_value::<LandStatementInput>(encoded).is_err());
}

#[test]
fn owned_execution_history_preserves_each_opening_and_parent_link() {
    let mut parents = history();
    parents.anchors[0].intermediates[0].proof = None;
    parents.anchors[0].proof = None;
    for original in [history(), parents] {
        let bytes = serde_json::to_vec(&original).unwrap();
        let decoded: AnchoredL1Blocks = serde_json::from_slice(&bytes).unwrap();
        let owned = decoded
            .with_proof(
                L1HistoryLimits {
                    max_headers: 3,
                    max_proof_nodes: 4,
                },
                |proof| AnchoredL1Blocks::from(proof),
            )
            .unwrap();
        assert_eq!(serde_json::to_vec(&owned).unwrap(), bytes);
    }
}

#[test]
fn json_cannot_supply_limits_or_extra_carrier_fields() {
    for field in [
        "beacon",
        "limits",
        "max_headers",
        "max_proof_nodes",
        "host_verified",
    ] {
        let mut encoded = serde_json::to_value(history()).unwrap();
        encoded[field] =
            serde_json::json!({ "max_headers": 1_000_000, "max_proof_nodes": 1_000_000 });
        assert!(
            serde_json::from_value::<AnchoredL1Blocks>(encoded).is_err(),
            "{field}"
        );
    }
    for path in ["anchor", "hop", "proof", "hop_proof"] {
        let mut encoded = serde_json::to_value(history()).unwrap();
        let target = match path {
            "anchor" => &mut encoded["anchors"][0],
            "hop" => &mut encoded["anchors"][0]["intermediates"][0],
            "proof" => &mut encoded["anchors"][0]["proof"],
            "hop_proof" => &mut encoded["anchors"][0]["intermediates"][0]["proof"],
            _ => unreachable!(),
        };
        target["unexpected"] = true.into();
        assert!(
            serde_json::from_value::<AnchoredL1Blocks>(encoded).is_err(),
            "{path}"
        );
    }
    let mut encoded = serde_json::to_value(history()).unwrap();
    encoded["reference_header"][0] = 256.into();
    assert!(serde_json::from_value::<AnchoredL1Blocks>(encoded).is_err());
}

#[test]
fn trusted_limits_reject_before_borrowed_view_callback() {
    for limits in [
        L1HistoryLimits {
            max_headers: 2,
            max_proof_nodes: 4,
        },
        L1HistoryLimits {
            max_headers: 3,
            max_proof_nodes: 3,
        },
    ] {
        let decoded: AnchoredL1Blocks =
            serde_json::from_slice(&serde_json::to_vec(&history()).unwrap()).unwrap();
        assert!(matches!(
            decoded.with_proof(limits, |_| panic!("over-budget callback")),
            Err(L1HistoryError::Budget)
        ));
    }
}

#[test]
fn rejects_legacy_inclusion_fields_even_when_empty_or_zero() {
    let range: RangeInput = RangeInput {
        blocks: vec![],
        statement: statement(),
        parent_execution_header: alloy_consensus::Header::default(),
        l1_history: history(),
    };
    let current = serde_json::to_value(range).unwrap();
    assert!(serde_json::from_value::<RangeInput>(current.clone()).is_ok());
    let mut legacy = current.clone();
    legacy["post_block_cursors"] = serde_json::json!([]);
    assert!(serde_json::from_value::<RangeInput>(legacy).is_err());
    let mut legacy = current.clone();
    legacy["statement"]["forced_inclusion_head_before"] = serde_json::json!("0x0");
    assert!(serde_json::from_value::<RangeInput>(legacy).is_err());
    let mut legacy = current;
    legacy["statement"]["input"]["forced_inclusion_head"] = serde_json::json!("0x0");
    assert!(serde_json::from_value::<RangeInput>(legacy).is_err());
}
