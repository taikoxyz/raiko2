//! Independent public-API history-provider regressions. All HTTP responses are local fixtures.
#![cfg(feature = "etna-host")]

use std::{io::Read, time::Duration};

use alloy_primitives::B256;
use flate2::read::ZlibDecoder;
use httpmock::{Method::GET, MockServer};
use raiko2_protocol_etna::l1_history::L1HistoryLimits;
use raiko2_provider::etna::history::{
    BeaconHistoryProvider, EtnaHistoryRequest, EtnaHistorySource,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_FIXTURE_BYTES: u64 = 8 * 1024 * 1024;
const DEFAULT_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

fn decode(data: &[u8]) -> Value {
    let mut raw = Vec::new();
    ZlibDecoder::new(data)
        .take(MAX_FIXTURE_BYTES + 1)
        .read_to_end(&mut raw)
        .expect("public zlib fixture");
    assert!(raw.len() as u64 <= MAX_FIXTURE_BYTES);
    serde_json::from_slice(&raw).expect("public beacon response JSON")
}

fn genesis() -> Value {
    decode(include_bytes!(
        "fixtures/etna-history/001-genesis.json.zlib"
    ))
}
fn spec() -> Value {
    decode(include_bytes!("fixtures/etna-history/002-spec.json.zlib"))
}
fn reference() -> Value {
    decode(include_bytes!(
        "fixtures/etna-history/004-reference-header.json.zlib"
    ))
}
fn state() -> Value {
    decode(include_bytes!(
        "fixtures/etna-history/005-reference-state.json.zlib"
    ))
}
fn block() -> Value {
    decode(include_bytes!(
        "fixtures/etna-history/007-beacon-3534.json.zlib"
    ))
}
fn expected() -> Value {
    serde_json::from_str(include_str!("fixtures/etna-history/expected.json")).unwrap()
}
fn request() -> EtnaHistoryRequest {
    request_from_json(include_str!("fixtures/etna-history/request.json"))
}
fn request_from_json(raw: &str) -> EtnaHistoryRequest {
    let v: Value = serde_json::from_str(raw).unwrap();
    EtnaHistoryRequest {
        l1_chain_id: v["l1_chain_id"].as_u64().unwrap(),
        reference_number: v["reference_number"].as_u64().unwrap(),
        reference_hash: v["reference_hash"].as_str().unwrap().parse().unwrap(),
        reference_header: serde_json::from_value(v["reference_header"].clone()).unwrap(),
        anchor_headers: serde_json::from_value(v["anchor_headers"].clone()).unwrap(),
        limits: L1HistoryLimits {
            max_headers: 65,
            max_proof_nodes: 65_536,
        },
    }
}

fn provider(server: &MockServer, limit: usize) -> BeaconHistoryProvider {
    BeaconHistoryProvider::new(
        server.base_url().parse().unwrap(),
        Duration::from_secs(5),
        limit,
    )
    .expect("local trusted test configuration")
}

/// Independently compute the five-field beacon-header root to choose the target endpoint.
fn pair(a: [u8; 32], b: [u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(a)
        .chain_update(b)
        .finalize()
        .into()
}
fn root(v: &Value) -> [u8; 32] {
    v.as_str().unwrap().parse::<B256>().unwrap().into()
}
fn header_root(h: &Value) -> B256 {
    let mut slot = [0; 32];
    slot[..8].copy_from_slice(&h["slot"].as_u64().unwrap().to_le_bytes());
    let mut proposer = [0; 32];
    proposer[..8].copy_from_slice(&h["proposer_index"].as_u64().unwrap().to_le_bytes());
    let left = pair(
        pair(slot, proposer),
        pair(root(&h["parent_root"]), root(&h["state_root"])),
    );
    let right = pair(pair(root(&h["body_root"]), [0; 32]), pair([0; 32], [0; 32]));
    B256::from(pair(left, right))
}

async fn install(server: &MockServer, reference_body: Value, state_body: Value, block_body: Value) {
    let original = reference();
    let reference_path = format!(
        "/eth/v1/beacon/headers/{}",
        original["data"]["root"].as_str().unwrap()
    );
    let state_path = format!(
        "/eth/v2/debug/beacon/states/{}",
        original["data"]["header"]["message"]["state_root"]
            .as_str()
            .unwrap()
    );
    let block_path = format!(
        "/eth/v2/beacon/blocks/{:#x}",
        header_root(&expected()["anchors"][0]["beacon_header"])
    );
    for (path, body) in [
        ("/eth/v1/beacon/genesis".to_owned(), genesis()),
        ("/eth/v1/config/spec".to_owned(), spec()),
        (reference_path, reference_body),
        (state_path, state_body),
        (block_path, block_body),
    ] {
        server
            .mock_async(move |when, then| {
                when.method(GET).path(path);
                then.status(200)
                    .header("Content-Type", "application/json")
                    .json_body(body);
            })
            .await;
    }
}

#[test]
fn public_fixtures_match_recorded_hashes_and_lengths() {
    let manifest: Value =
        serde_json::from_str(include_str!("fixtures/etna-history/manifest.json")).unwrap();
    for entry in manifest["files"].as_array().unwrap() {
        let data: &[u8] = match entry["file"].as_str().unwrap() {
            "001-genesis.json.zlib" => {
                include_bytes!("fixtures/etna-history/001-genesis.json.zlib")
            }
            "002-spec.json.zlib" => include_bytes!("fixtures/etna-history/002-spec.json.zlib"),
            "004-reference-header.json.zlib" => {
                include_bytes!("fixtures/etna-history/004-reference-header.json.zlib")
            }
            "005-reference-state.json.zlib" => {
                include_bytes!("fixtures/etna-history/005-reference-state.json.zlib")
            }
            "007-beacon-3534.json.zlib" => {
                include_bytes!("fixtures/etna-history/007-beacon-3534.json.zlib")
            }
            "009-beacon-3851.json.zlib" => {
                include_bytes!("fixtures/etna-history/009-beacon-3851.json.zlib")
            }
            other => panic!("unexpected fixture {other}"),
        };
        assert_eq!(
            data.len() as u64,
            entry["compressed_bytes"].as_u64().unwrap()
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(data)),
            entry["compressed_sha256"].as_str().unwrap()
        );
        let mut raw = Vec::new();
        ZlibDecoder::new(data)
            .take(MAX_FIXTURE_BYTES + 1)
            .read_to_end(&mut raw)
            .unwrap();
        assert_eq!(
            raw.len() as u64,
            entry["uncompressed_bytes"].as_u64().unwrap()
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(&raw)),
            entry["raw_sha256"].as_str().unwrap()
        );
    }
}

#[tokio::test]
async fn actual_public_state_builds_exact_independent_witness() {
    let server = MockServer::start_async().await;
    install(&server, reference(), state(), block()).await;
    let result = provider(&server, DEFAULT_RESPONSE_BYTES)
        .anchored_blocks(&request())
        .await
        .unwrap();
    let actual = serde_json::to_value(result).unwrap();
    assert_eq!(
        actual,
        expected(),
        "independently fixed roots, helpers and payload branches"
    );
    assert_eq!(
        actual["beacon"]["state_helpers"].as_array().unwrap().len(),
        21
    );
    assert_eq!(
        actual["anchors"][0]["payload_siblings"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
}

#[tokio::test]
async fn recent_anchor_and_direct_q_share_only_the_required_beacon_opening() {
    let server = MockServer::start_async().await;
    install(&server, reference(), state(), block()).await;
    let mut req = request();
    req.anchor_headers.push(req.reference_header.clone());
    let result = provider(&server, DEFAULT_RESPONSE_BYTES)
        .anchored_blocks(&req)
        .await
        .unwrap();
    let mut wanted = expected();
    wanted["anchors"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "raw_header": req.reference_header,
            "beacon_header": null,
            "payload_siblings": []
        }));
    assert_eq!(serde_json::to_value(result).unwrap(), wanted);
}

#[tokio::test]
async fn two_actual_pre_q_anchors_include_the_reference_beacon_slot() {
    let server = MockServer::start_async().await;
    install(&server, reference(), state(), block()).await;
    let path = format!(
        "/eth/v2/beacon/blocks/{}",
        reference()["data"]["root"].as_str().unwrap()
    );
    let full_reference_block = decode(include_bytes!(
        "fixtures/etna-history/009-beacon-3851.json.zlib"
    ));
    let reference_block = server
        .mock_async(move |when, then| {
            when.method(GET).path(path);
            then.status(200)
                .header("Content-Type", "application/json")
                .json_body(full_reference_block);
        })
        .await;
    let req = request_from_json(include_str!("fixtures/etna-history/request-two-preq.json"));
    let result = provider(&server, DEFAULT_RESPONSE_BYTES)
        .anchored_blocks(&req)
        .await
        .unwrap();
    let wanted: Value =
        serde_json::from_str(include_str!("fixtures/etna-history/expected-two-preq.json")).unwrap();
    assert_eq!(serde_json::to_value(result).unwrap(), wanted);
    assert_eq!(
        wanted["anchors"][1]["beacon_header"],
        wanted["beacon"]["reference"]
    );
    assert_eq!(
        wanted["beacon"]["state_helpers"].as_array().unwrap().len(),
        21
    );
    reference_block.assert_hits_async(1).await;
}

#[tokio::test]
async fn direct_q_opens_without_any_network_access() {
    let server = MockServer::start_async().await;
    let any = server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500);
        })
        .await;
    let mut req = request();
    req.anchor_headers = vec![req.reference_header.clone()];
    let result = provider(&server, DEFAULT_RESPONSE_BYTES)
        .anchored_blocks(&req)
        .await
        .unwrap();
    assert_eq!(result.anchors.len(), 1);
    assert_eq!(result.anchors[0].raw_header, req.reference_header);
    assert!(result.anchors[0].beacon_header.is_none());
    assert!(result.anchors[0].payload_siblings.is_empty());
    assert!(result.beacon.is_none());
    any.assert_hits_async(0).await;
}

#[tokio::test]
async fn invalid_job_identity_and_budgets_reject_before_io() {
    let server = MockServer::start_async().await;
    let any = server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500);
        })
        .await;
    let mut cases = Vec::new();
    let mut r = request();
    r.reference_hash = B256::ZERO;
    cases.push(r);
    let mut r = request();
    r.reference_number += 1;
    cases.push(r);
    let mut r = request();
    r.anchor_headers.clear();
    cases.push(r);
    let mut r = request();
    r.anchor_headers.push(r.anchor_headers[0].clone());
    cases.push(r);
    let mut r = request();
    r.anchor_headers.insert(0, r.reference_header.clone());
    cases.push(r);
    let mut r = request();
    r.limits.max_headers = 1;
    cases.push(r);
    let mut r = request();
    r.anchor_headers[0] = vec![0; 4097];
    cases.push(r);
    for r in cases {
        assert!(
            provider(&server, DEFAULT_RESPONSE_BYTES)
                .anchored_blocks(&r)
                .await
                .is_err()
        );
    }
    any.assert_hits_async(0).await;
}

#[tokio::test]
async fn wrong_reference_header_body_rejects() {
    let server = MockServer::start_async().await;
    let mut r = reference();
    r["data"]["header"]["message"]["parent_root"] = Value::String(format!("{:#x}", B256::ZERO));
    install(&server, r, state(), block()).await;
    assert!(
        provider(&server, DEFAULT_RESPONSE_BYTES)
            .anchored_blocks(&request())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn state_identity_fork_and_unknown_fields_reject() {
    for case in ["slot", "genesis_time", "fork", "unknown"] {
        let server = MockServer::start_async().await;
        let mut s = state();
        match case {
            "slot" => s["data"]["slot"] = Value::String("1".into()),
            "genesis_time" => s["data"]["genesis_time"] = Value::String("1794749112".into()),
            "fork" => s["data"]["fork"]["current_version"] = Value::String("0x20000094".into()),
            "unknown" => s["data"]["unreviewed_field"] = Value::from(1),
            _ => unreachable!(),
        }
        install(&server, reference(), s, block()).await;
        assert!(
            provider(&server, DEFAULT_RESPONSE_BYTES)
                .anchored_blocks(&request())
                .await
                .is_err(),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn malformed_state_uint_list_and_boolean_reject() {
    for case in ["uint_overflow", "short_vector", "boolean"] {
        let server = MockServer::start_async().await;
        let mut s = state();
        match case {
            "uint_overflow" => {
                s["data"]["deposit_balance_to_consume"] =
                    Value::String("18446744073709551616".into())
            }
            "short_vector" => {
                s["data"]["block_roots"].as_array_mut().unwrap().pop();
            }
            "boolean" => s["data"]["validators"][0]["slashed"] = Value::String("false".into()),
            _ => unreachable!(),
        }
        install(&server, reference(), s, block()).await;
        assert!(
            provider(&server, DEFAULT_RESPONSE_BYTES)
                .anchored_blocks(&request())
                .await
                .is_err(),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn wrong_target_block_slot_or_payload_rejects() {
    for case in ["slot", "payload", "version"] {
        let server = MockServer::start_async().await;
        let mut b = block();
        match case {
            "slot" => b["data"]["message"]["slot"] = Value::String("1".into()),
            "payload" => {
                b["data"]["message"]["body"]["execution_payload"]["block_hash"] =
                    Value::String(format!("{:#x}", B256::ZERO))
            }
            "version" => b["version"] = Value::String("gloas".into()),
            _ => unreachable!(),
        }
        install(&server, reference(), state(), b).await;
        assert!(
            provider(&server, DEFAULT_RESPONSE_BYTES)
                .anchored_blocks(&request())
                .await
                .is_err(),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn http_failures_and_response_size_fail_closed() {
    let absent = MockServer::start_async().await;
    assert!(
        provider(&absent, DEFAULT_RESPONSE_BYTES)
            .anchored_blocks(&request())
            .await
            .is_err()
    );
    let server = MockServer::start_async().await;
    install(&server, reference(), state(), block()).await;
    assert!(
        provider(&server, 4096)
            .anchored_blocks(&request())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn insufficient_final_proof_node_budget_rejects() {
    let server = MockServer::start_async().await;
    install(&server, reference(), state(), block()).await;
    let mut r = request();
    r.limits.max_proof_nodes = 29;
    assert!(
        provider(&server, DEFAULT_RESPONSE_BYTES)
            .anchored_blocks(&r)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn public_transport_timeout_is_bounded() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.any_request();
            then.status(200)
                .delay(Duration::from_millis(100))
                .json_body(genesis());
        })
        .await;
    let provider = BeaconHistoryProvider::new(
        server.base_url().parse().unwrap(),
        Duration::from_millis(20),
        DEFAULT_RESPONSE_BYTES,
    )
    .unwrap();
    assert!(provider.anchored_blocks(&request()).await.is_err());
}
