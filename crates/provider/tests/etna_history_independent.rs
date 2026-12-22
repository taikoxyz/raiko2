//! Offline acquisition through the public execution RPC adapter and native verifier.
#![cfg(feature = "etna-host")]

use std::{sync::Arc, time::Duration};

use alloy::{consensus::Header, rlp::encode};
use alloy_primitives::{Address, B256, Bytes, U64, U256, keccak256};
use etna_core::{fallback::FallbackKeys, l1_header::L1HeaderView};
use httpmock::{Method::POST, Mock, MockServer};
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult};
use raiko2_protocol_etna::{
    input::AnchoredL1Blocks,
    l1_history::{
        HISTORY_ADDRESS, HISTORY_CODE_HASH, HISTORY_WINDOW, HistoryProof, L1HistoryLimits,
    },
};
use raiko2_provider::etna::{
    EtnaL1Provider, EtnaL1Source,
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

fn reply<'a>(server: &'a MockServer, method: &str, params: &Value, mut body: Value) -> Mock<'a> {
    body["jsonrpc"] = json!("2.0");
    body["id"] = json!(1);
    server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
        }));
        then.status(200).json_body(body);
    })
}

fn method_not_found() -> Value {
    json!({"error": {"code": -32601, "message": "method unavailable", "data": {}}})
}

#[tokio::test]
async fn long_parent_walk_follows_the_pinned_fork_and_charges_each_header_once() {
    let server = MockServer::start_async().await;
    let source = provider(&server);
    let mut chain = vec![raw(0, B256::ZERO)];
    let mut selections = Vec::new();
    for number in 1..=5 {
        let mut header = Header {
            number,
            parent_hash: keccak256(chain.last().unwrap()),
            ..Header::default()
        };
        chain.push(encode(&header));
        // A reorg and a missing height must both preserve hash-pinned access.
        if number == 3 {
            header.timestamp = 42;
        }
        let hash = keccak256(encode(&header));
        let mut block = json!(header);
        block["hash"] = json!(hash);
        if number == 2 {
            block = Value::Null;
        }
        selections.push(reply(
            &server,
            "eth_getBlockByNumber",
            &json!([U64::from(number), false]),
            json!({"result":block}),
        ));
        if number == 4 {
            reply(
                &server,
                "debug_getRawHeader",
                &json!([hash]),
                method_not_found(),
            );
        } else if number != 2 {
            header_mock(&server, &encode(&header));
        }
    }
    let q = raw(6, keccak256(&chain[5]));
    let mut req = request(&q, vec![chain[0].clone()]);
    req.limits.max_headers = chain.len() + 1;
    let probe = proof_mock(
        &server,
        &q,
        &chain[0],
        mainnet().anchors[0].proof.as_ref().unwrap(),
        B256::ZERO,
    );
    let missing = header_mock(&server, &chain[2]);
    let reorg = header_mock(&server, &chain[3]);
    let mut charged = Vec::new();
    let result = collect_history(&source, &req, |bytes| {
        charged.push(bytes);
        Ok(())
    })
    .await
    .unwrap();
    let expected = chain[1..].iter().rev();
    let hops = &result.anchors[0].intermediates;
    assert!(hops.iter().all(|hop| hop.proof.is_none()));
    assert!(
        hops.iter()
            .map(|hop| hop.raw_header.as_ref())
            .eq(expected.clone().map(Vec::as_slice))
    );
    assert!(charged.into_iter().eq(expected.map(Vec::len)));
    for selection in selections {
        selection.assert();
    }
    probe.assert();
    missing.assert();
    reorg.assert();

    req.anchor_headers[0] = raw(0, B256::repeat_byte(1));
    let error = collect_history(&source, &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("anchor hash mismatch"),
        "{error}"
    );
}

#[tokio::test]
async fn matching_parent_candidate_propagates_debug_errors_without_retry() {
    let server = MockServer::start_async().await;
    let header = Header {
        number: 4,
        ..Header::default()
    };
    let hash = keccak256(encode(&header));
    let mut block = json!(header);
    block["hash"] = json!(hash);
    let q = raw(5, hash);
    let anchor = raw(0, B256::ZERO);
    reply(
        &server,
        "eth_getProof",
        &history_params(&q, &anchor),
        method_not_found(),
    );
    let selected = reply(
        &server,
        "eth_getBlockByNumber",
        &json!(["0x4", false]),
        json!({"result":block}),
    );
    let debug = reply(
        &server,
        "debug_getRawHeader",
        &json!([hash]),
        json!({"error":{"code":-32000,"message":"header unavailable"}}),
    );
    let mut req = request(&q, vec![anchor]);
    req.limits.max_headers = 6;
    let error = collect_history(&provider(&server), &req, |_| Ok(()))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("-32000"), "{error}");
    selected.assert();
    debug.assert_hits(1);
}

#[tokio::test]
async fn parent_prefetch_is_bounded_drained_before_fallback_and_cancellable() {
    const Q: u64 = 20;
    struct Pending {
        in_flight: Arc<()>,
        first_missing: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl EtnaL1Source for Pending {
        async fn parent_candidate(&self, number: u64) -> Option<(B256, RaikoResult<Bytes>)> {
            let _in_flight = self.in_flight.clone();
            if number == Q - 1 {
                self.first_missing.notified().await;
                return None;
            }
            std::future::pending().await
        }

        async fn raw_header(&self, _: u64) -> RaikoResult<Vec<u8>> {
            panic!("hash-pinned fallback started while other RPCs were still pending")
        }

        async fn account_witness(
            &self,
            _: Address,
            _: &[B256],
            _: B256,
        ) -> RaikoResult<ExecutionWitness> {
            unreachable!()
        }

        async fn fallback_keys(
            &self,
            _: Address,
            _: B256,
            _: B256,
            _: u64,
        ) -> RaikoResult<FallbackKeys> {
            unreachable!()
        }
    }

    let source = Pending {
        in_flight: Arc::new(()),
        first_missing: tokio::sync::Notify::new(),
    };
    let mut req = request(&raw(Q, B256::ZERO), vec![raw(1, B256::ZERO)]);
    req.limits.max_headers = 20;
    {
        let mut walk = std::pin::pin!(collect_history(&source, &req, |_| Ok(())));
        assert!(futures::poll!(&mut walk).is_pending());
        assert_eq!(Arc::strong_count(&source.in_flight), 1 + 4);

        // A pinned read here would stop polling the other three requests
        // and could let their deadlines expire before consuming ready responses.
        source.first_missing.notify_one();
        assert!(futures::poll!(&mut walk).is_pending());
        assert_eq!(Arc::strong_count(&source.in_flight), 1 + 3);
    }
    assert_eq!(Arc::strong_count(&source.in_flight), 1);
}

#[tokio::test]
async fn reuses_selected_json_for_genesis_and_amsterdam_when_debug_is_unavailable() {
    let server = MockServer::start_async().await;
    let source = provider(&server);
    for header in [
        Header::default(),
        Header {
            number: 42,
            base_fee_per_gas: Some(1),
            withdrawals_root: Some(B256::ZERO),
            blob_gas_used: Some(0),
            excess_blob_gas: Some(0),
            parent_beacon_block_root: Some(B256::ZERO),
            requests_hash: Some(B256::ZERO),
            block_access_list_hash: Some(B256::repeat_byte(3)),
            slot_number: Some(123),
            ..Header::default()
        },
    ] {
        let expected = encode(&header);
        let hash = keccak256(&expected);
        let mut block = json!(header);
        block["hash"] = json!(hash);
        block["transactions"] = json!([]);
        block["withdrawals"] = json!([]);
        block["size"] = json!("0x400");
        block["uncles"] = json!([]);
        block["totalDifficulty"] = json!("0x0");
        let selected = reply(
            &server,
            "eth_getBlockByNumber",
            &json!([U64::from(header.number), false]),
            json!({"result": block}),
        );
        let debug = reply(
            &server,
            "debug_getRawHeader",
            &json!([hash]),
            method_not_found(),
        );
        assert_eq!(source.raw_header(header.number).await.unwrap(), expected);
        selected.assert();
        debug.assert();
    }
}

#[tokio::test]
async fn intermediate_json_must_match_reported_hash_rlp_hash_and_height() {
    let server = MockServer::start_async().await;
    let source = provider(&server);
    let header = Header {
        number: 9,
        ..Header::default()
    };
    let expected = encode(&header);
    let hash = keccak256(&expected);
    let mut block = json!(header);
    block["hash"] = json!(hash);
    let _debug = reply(
        &server,
        "debug_getRawHeader",
        &json!([hash]),
        method_not_found(),
    );
    let fallback = |value| {
        reply(
            &server,
            "eth_getBlockByHash",
            &json!([hash, false]),
            json!({"result":value}),
        )
    };
    let mut valid = fallback(block.clone());
    assert_eq!(
        source.linked_header(9, hash).await.unwrap().as_ref(),
        expected
    );
    assert!(source.linked_header(10, hash).await.is_err());
    valid.assert_hits(2);
    valid.delete();
    for (field, value) in [
        ("hash", json!(B256::ZERO)),
        ("timestamp", json!("0x42")),
        ("futureHeaderField", json!(true)),
    ] {
        let mut changed = block.clone();
        changed[field] = value;
        let mut invalid = fallback(changed);
        assert!(source.linked_header(9, hash).await.is_err(), "{field}");
        invalid.assert();
        invalid.delete();
    }
}

#[tokio::test]
async fn malformed_or_ambiguous_debug_replies_never_fall_back() {
    let server = MockServer::start_async().await;
    let source = provider(&server);
    let header = Header {
        number: 1,
        ..Header::default()
    };
    let hash = keccak256(encode(&header));
    let mut block = json!(header);
    block["hash"] = json!(hash);
    let fallback = reply(
        &server,
        "eth_getBlockByHash",
        &json!([hash, false]),
        json!({"result":block}),
    );
    let missing = method_not_found();
    for response in [
        json!({"error":{"code":-32000,"message":"private RPC detail"}}),
        json!({"error":{"code":-32601}}),
        json!({"error":[-32601,"unavailable"]}),
        json!({"error":missing["error"],"result":"0x"}),
        json!({"error":missing["error"],"result":null}),
        json!({"result":"0x1234"}),
        json!({"result":Bytes::from(raw(1,B256::repeat_byte(1)))}),
        json!({}),
    ] {
        let mut debug = reply(&server, "debug_getRawHeader", &json!([hash]), response);
        let error = source.linked_header(1, hash).await.unwrap_err();
        assert!(!error.to_string().contains("private RPC detail"));
        debug.assert();
        debug.delete();
    }
    fallback.assert_hits(0);
}

#[tokio::test]
async fn positional_debug_response_cannot_supply_a_valid_header() {
    let server = MockServer::start_async().await;
    let expected = Bytes::from(raw(1, B256::ZERO));
    let hash = keccak256(&expected);
    let debug = server.mock(|when, then| {
        when.method(POST).path("/").json_body(json!({
            "jsonrpc": "2.0", "id": 1, "method": "debug_getRawHeader", "params": [hash],
        }));
        then.status(200).json_body(json!(["2.0", 1, expected]));
    });
    assert!(provider(&server).linked_header(1, hash).await.is_err());
    debug.assert();
}

#[tokio::test]
async fn only_explicit_history_misses_make_a_header_optional() {
    let server = MockServer::start_async().await;
    let source = provider(&server);
    let block = |body| {
        reply(
            &server,
            "eth_getBlockByNumber",
            &json!(["0x5", false]),
            body,
        )
    };
    for body in [
        json!({"result":null}),
        json!({"error":{"code":4444,"message":"pruned history unavailable"}}),
        json!({"error":{"code":-32001,"message":"block not found"}}),
    ] {
        let mut response = block(body);
        assert_eq!(source.raw_header_if_available(5).await.unwrap(), None);
        assert!(source.raw_header(5).await.is_err());
        response.assert_hits(2);
        response.delete();
    }
    for body in [
        json!({}),
        json!({"error":{"code":-32000,"message":"provider unavailable"}}),
        json!({"error":{"code":4444}}),
        json!({"result":null,"error":{"code":4444,"message":"ambiguous"}}),
        json!({"result":{"number":"0x6","hash":B256::ZERO}}),
        json!({"result":["0x5",B256::ZERO]}),
    ] {
        let mut response = block(body.clone());
        assert!(source.raw_header_if_available(5).await.is_err(), "{body}");
        response.assert();
        response.delete();
    }
    let selected = block(json!({"result":{"number":"0x5","hash":B256::ZERO}}));
    let debug = reply(
        &server,
        "debug_getRawHeader",
        &json!([B256::ZERO]),
        json!({"error":{"code":4444,"message":"debug history unavailable"}}),
    );
    assert!(source.raw_header_if_available(5).await.is_err());
    selected.assert();
    debug.assert();
}

#[tokio::test]
async fn raw_header_still_accepts_a_block_outside_the_json_schema() {
    let server = MockServer::start_async().await;
    let expected = raw(5, B256::ZERO);
    let selected = reply(
        &server,
        "eth_getBlockByNumber",
        &json!(["0x5", false]),
        json!({"result":{"hash":keccak256(&expected),"number":"0x5","futureHeaderField":true}}),
    );
    let debug = header_mock(&server, &expected);
    assert_eq!(provider(&server).raw_header(5).await.unwrap(), expected);
    selected.assert();
    debug.assert();
}
