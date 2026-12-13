//! Offline acquisition through the public execution RPC adapter and native verifier.
#![cfg(feature = "etna-host")]

use std::time::Duration;

use alloy::{consensus::Header, rlp::encode};
use alloy_primitives::{B256, Bytes, U64, U256, keccak256};
use etna_core::l1_header::L1HeaderView;
use httpmock::{Method::POST, Mock, MockServer};
use raiko2_primitives::RaikoError;
use raiko2_protocol_etna::{
    input::AnchoredL1Blocks,
    l1_history::{
        HISTORY_ADDRESS, HISTORY_CODE_HASH, HISTORY_WINDOW, HistoryProof, L1HistoryLimits,
    },
};
use raiko2_provider::etna::{
    EtnaL1Provider,
    history::{EtnaHistoryRequest, collect_history},
};
use serde_json::{Value, json};

fn provider(server: &MockServer) -> EtnaL1Provider {
    EtnaL1Provider::new(
        server.base_url().parse().unwrap(),
        Duration::from_secs(5),
        128 * 1024,
        0,
    )
    .unwrap()
}

fn request(reference: &[u8], anchors: Vec<Vec<u8>>) -> EtnaHistoryRequest {
    let q = L1HeaderView::from_raw(reference).unwrap();
    EtnaHistoryRequest {
        l1_chain_id: 1,
        reference_number: q.number(),
        reference_hash: q.hash(),
        reference_header: reference.to_vec(),
        anchor_headers: anchors,
        limits: L1HistoryLimits {
            max_headers: 3,
            max_proof_nodes: 256,
        },
    }
}

fn history_params(source: &[u8], target: &[u8]) -> Value {
    let number = L1HeaderView::from_raw(target).unwrap().number();
    let key = B256::from(U256::from(number % HISTORY_WINDOW));
    json!([HISTORY_ADDRESS, [key], {"blockHash": keccak256(source), "requireCanonical": true}])
}

fn proof_mock<'a>(
    server: &'a MockServer,
    source: &[u8],
    target: &[u8],
    proof: &HistoryProof,
    code_hash: B256,
) -> Mock<'a> {
    let params = history_params(source, target);
    server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": "eth_getProof", "params": params,
        }));
        then.status(200).json_body(json!({
            "jsonrpc": "2.0", "id": 1, "result": {
                "address": HISTORY_ADDRESS, "balance": proof.balance, "nonce": U64::from(proof.nonce),
                "codeHash": code_hash, "storageHash": proof.storage_root, "accountProof": proof.account_proof,
                "storageProof": [{
                    "key": params[1][0], "value": U256::from_be_bytes(keccak256(target).0),
                    "proof": proof.storage_proof,
                }],
            }
        }));
    })
}

fn header_mock<'a>(server: &'a MockServer, raw: &[u8]) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": "debug_getRawHeader", "params": [keccak256(raw)],
        }));
        then.status(200).json_body(json!({
            "jsonrpc": "2.0", "id": 1, "result": Bytes::copy_from_slice(raw),
        }));
    })
}

fn mainnet() -> AnchoredL1Blocks {
    serde_json::from_str(include_str!(
        "../../protocol-etna/tests/fixtures/l1-history/mainnet-el.json"
    ))
    .unwrap()
}

#[tokio::test]
async fn reproduces_two_mainnet_windows_with_hash_pinned_reads() {
    let server = MockServer::start_async().await;
    let expected = mainnet();
    let q = &expected.reference_header;
    let anchor = &expected.anchors[0];
    let mid = &anchor.intermediates[0];
    let first = proof_mock(
        &server,
        q,
        &mid.raw_header,
        mid.proof.as_ref().unwrap(),
        HISTORY_CODE_HASH,
    );
    let second = proof_mock(
        &server,
        &mid.raw_header,
        &anchor.raw_header,
        anchor.proof.as_ref().unwrap(),
        HISTORY_CODE_HASH,
    );
    let header = header_mock(&server, &mid.raw_header);
    let request = request(q, vec![anchor.raw_header.clone()]);
    let mut charged = 0;
    let actual = collect_history(&provider(&server), &request, |bytes| {
        charged += bytes;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(json!(actual), json!(expected));
    assert!(charged > mid.raw_header.len());
    first.assert();
    second.assert();
    header.assert();
}

#[tokio::test]
async fn rejects_invalid_opening_and_stops_on_node_budget_before_header_read() {
    let server = MockServer::start_async().await;
    let data = mainnet();
    let anchor = &data.anchors[0];
    let mid = &anchor.intermediates[0];
    let mut bad = mid.proof.clone().unwrap();
    bad.balance += U256::from(1);
    let first = proof_mock(
        &server,
        &data.reference_header,
        &mid.raw_header,
        &bad,
        HISTORY_CODE_HASH,
    );
    let header = header_mock(&server, &mid.raw_header);
    let mut req = request(&data.reference_header, vec![mid.raw_header.to_vec()]);
    let err = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("invalid EIP-2935"), "{err}");
    req.anchor_headers = vec![anchor.raw_header.clone()];
    req.limits.max_proof_nodes = 1;
    let err = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("budget"), "{err}");
    req.limits.max_proof_nodes = 256;
    let err = collect_history(&provider(&server), &req, |_| {
        Err(RaikoError::Preflight("aggregate byte budget".to_owned()))
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("aggregate byte budget"), "{err}");
    first.assert_hits(3);
    header.assert_hits(0);
}

fn raw(number: u64, parent_hash: B256) -> Vec<u8> {
    encode(Header {
        number,
        parent_hash,
        ..Header::default()
    })
}

#[tokio::test]
async fn nonstandard_runtime_uses_only_parent_links_shared_between_anchors() {
    let server = MockServer::start_async().await;
    let oldest = raw(5, B256::ZERO);
    let anchor = raw(6, keccak256(&oldest));
    let height_seven = raw(7, keccak256(&anchor));
    let height_eight = raw(8, keccak256(&height_seven));
    let q = raw(9, keccak256(&height_eight));
    let data = mainnet();
    let probe = proof_mock(
        &server,
        &q,
        &anchor,
        data.anchors[0].proof.as_ref().unwrap(),
        B256::ZERO,
    );
    let mid_c = header_mock(&server, &height_seven);
    let mid_d = header_mock(&server, &height_eight);
    let mut req = request(&q, vec![oldest, anchor, q.clone()]);
    req.limits.max_headers = 6;
    let actual = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap();
    let [first, second, last] = actual.anchors.as_slice() else {
        panic!("anchor count changed")
    };
    assert!(actual.anchors.iter().all(|anchor| anchor.proof.is_none()));
    assert!(first.intermediates.is_empty() && last.intermediates.is_empty());
    assert_eq!(second.intermediates.len(), 2);
    assert!(second.intermediates.iter().all(|hop| hop.proof.is_none()));
    probe.assert();
    mid_c.assert();
    mid_d.assert();
}

#[tokio::test]
async fn unavailable_proofs_fail_before_an_over_budget_parent_walk() {
    let server = MockServer::start_async().await;
    let data = mainnet();
    let anchor = &data.anchors[0];
    let mid = &anchor.intermediates[0];
    let probe = server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": "eth_getProof",
            "params": history_params(&data.reference_header, &mid.raw_header),
        }));
        then.status(200).json_body(json!({
            "jsonrpc": "2.0", "id": 1, "error": {"code": -32602, "message": "hash pin unavailable"},
        }));
    });
    let req = request(&data.reference_header, vec![anchor.raw_header.clone()]);
    let err = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("budget"), "{err}");
    probe.assert();
}

#[tokio::test]
async fn malformed_proof_does_not_downgrade_to_available_parent_headers() {
    let server = MockServer::start_async().await;
    let anchor = raw(1, B256::ZERO);
    let parent = raw(2, keccak256(&anchor));
    let q = raw(3, keccak256(&parent));
    let header = header_mock(&server, &parent);
    let probe = server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": "eth_getProof",
            "params": history_params(&q, &anchor),
        }));
        then.status(200).json_body(json!({
            "jsonrpc": "2.0", "id": 1, "result": {"address": HISTORY_ADDRESS},
        }));
    });
    let req = request(&q, vec![anchor]);
    let err = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("invalid response JSON"), "{err}");
    probe.assert();
    header.assert_hits(0);
}

#[tokio::test]
async fn empty_rpc_envelope_cannot_trigger_a_parent_walk() {
    let server = MockServer::start_async().await;
    let anchor = raw(1, B256::ZERO);
    let parent = raw(2, keccak256(&anchor));
    let q = raw(3, keccak256(&parent));
    let header = header_mock(&server, &parent);
    let probe = server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": "eth_getProof",
            "params": history_params(&q, &anchor),
        }));
        then.status(200).json_body(json!({"jsonrpc":"2.0","id":1}));
    });
    let req = request(&q, vec![anchor]);
    let err = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("JSON-RPC response"), "{err}");
    probe.assert();
    header.assert_hits(0);
}
