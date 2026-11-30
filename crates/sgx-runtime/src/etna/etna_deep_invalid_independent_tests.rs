//! Non-ignored signer-order regression using a real Q identity and missing Q-state proof.
use super::*;
use crate::etna::independent_tests::{NoSignProvider, request};
use alloy_primitives::U256;
use std::sync::atomic::Ordering;

fn request_with_missing_reference_state() -> Raiko2EtnaRequest {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../protocol-etna/tests/fixtures/l1-history/devnet-live.json"
    ))
    .unwrap();
    let mut request = request();
    let mut execution = reth_ethereum_primitives::Block::default().header;
    execution.number = 1;
    execution.timestamp = 1_800_000_000;
    // The block is structurally decodable. Missing state must reject before consensus/EVM work.
    let hash = "11".repeat(32);
    request.payload.input.range.blocks.push(
        serde_json::from_value(serde_json::json!({
            "comet_header": {
                "version": {"block": "11", "app": "0"},
                "chain_id": "sample-chain", "height": "1", "time": "2026-11-30T00:00:00Z",
                "last_block_id": null, "last_commit_hash": "", "data_hash": "",
                "validators_hash": hash, "next_validators_hash": hash, "consensus_hash": hash,
                "app_hash": "", "last_results_hash": "", "evidence_hash": "",
                "proposer_address": "11".repeat(20)
            },
            "comet_transactions": [], "execution_header": execution, "execution_transactions": []
        }))
        .unwrap(),
    );
    request.payload.input.range.post_block_cursors = vec![0];
    request.payload.input.range.l1_history.reference_header =
        serde_json::from_value(fixture["input"]["reference_header"].clone()).unwrap();
    let statement = &mut request.payload.input.range.statement;
    statement.l1_reference_block_hash =
        fixture["reference_hash"].as_str().unwrap().parse().unwrap();
    statement.input.l1_reference_block_number =
        U256::from(fixture["reference_number"].as_u64().unwrap());
    assert!(
        request
            .payload
            .input
            .consensus
            .reference_state
            .state
            .is_empty()
    );
    request
}

#[test]
fn deep_missing_reference_state_never_reaches_signer_or_quote() {
    let request = request_with_missing_reference_state();
    let provider = NoSignProvider::default();
    let failure = prove_etna_request(&provider, 7, 100, &request).unwrap_err();
    assert_eq!(failure.code, "INVALID_REQUEST");
    assert!(
        failure.message.starts_with("invalid Etna range:"),
        "{failure:?}"
    );
    let message = failure.message.to_ascii_lowercase();
    assert!(
        message.contains("witness") || message.contains("state trie"),
        "{failure:?}"
    );
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}
