//! Historical Etna fallback keys through the real JSON-RPC adapter.
#![cfg(feature = "etna-host")]

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use alloy_primitives::{Address, B256, Bytes, U64, hex};
use etna_core::{
    fallback::{FALLBACK_KEYS_UPDATED, FallbackKeys},
    key::ConsensusKey,
};
use httpmock::{Method::POST, Mock, MockServer};
use raiko2_provider::etna::{EtnaL1Provider, EtnaL1Source};
use serde_json::{Value, json};

const INBOX: Address = Address::repeat_byte(1);
const BLOCK: B256 = B256::repeat_byte(2);

fn keys(prefix: u8) -> FallbackKeys {
    let mut key = hex!("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798");
    key[0] = prefix;
    FallbackKeys::new(vec![ConsensusKey::from_slice(&key).unwrap()]).unwrap()
}

fn original() -> FallbackKeys {
    keys(2)
}

fn event(number: u64) -> Value {
    json!({
        "address": INBOX, "topics": [FALLBACK_KEYS_UPDATED, original().hash()],
        "data": Bytes::from(original().abi_encode()), "blockNumber": U64::from(number),
    })
}

fn page_request(from: u64, to: u64) -> Value {
    json!({
        "jsonrpc":"2.0", "id":1, "method":"eth_getLogs", "params":[{
            "address":INBOX, "topics":[FALLBACK_KEYS_UPDATED, original().hash()],
            "fromBlock":U64::from(from), "toBlock":U64::from(to),
        }],
    })
}

fn page<'a>(server: &'a MockServer, from: u64, to: u64, logs: &[Value]) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST).json_body(page_request(from, to));
        then.status(200)
            .json_body(json!({"jsonrpc":"2.0","id":1,"result":logs}));
    })
}

fn provider(server: &MockServer, lookback: Option<u64>) -> EtnaL1Provider {
    EtnaL1Provider::new(
        server.base_url().parse().unwrap(),
        Duration::from_secs(5),
        128 * 1024,
        lookback,
    )
    .unwrap()
}

#[tokio::test]
async fn finds_older_list_across_bounded_pages_after_rotation_or_pruning() {
    let replacement = keys(3);
    for response in [
        json!({"jsonrpc":"2.0","id":1,"result":Bytes::from(replacement.abi_encode())}),
        json!({"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"state pruned"}}),
    ] {
        let server = MockServer::start_async().await;
        let getter = server.mock(|when, then| {
            when.method(POST)
                .json_body_partial(r#"{"method":"eth_call"}"#);
            then.status(200).json_body(response);
        });
        let recent = page(&server, 10_001, 20_000, &[]);
        let older = page(&server, 1, 10_000, &[]);
        let first = page(&server, 0, 0, &[event(0)]);
        let found = provider(&server, None)
            .fallback_keys(INBOX, original().hash(), BLOCK, 20_000)
            .await
            .unwrap();
        assert_eq!(found, original());
        getter.assert();
        recent.assert();
        older.assert();
        first.assert();
    }
}

#[tokio::test]
async fn retries_only_the_busy_log_page() {
    static FIRST_ATTEMPT: AtomicBool = AtomicBool::new(true);
    let server = MockServer::start_async().await;
    let getter = server.mock(|when, then| {
        when.method(POST)
            .json_body_partial(r#"{"method":"eth_call"}"#);
        then.status(503);
    });
    let recent = page(&server, 10_001, 20_000, &[]);
    let busy = server.mock(|when, then| {
        when.method(POST)
            .json_body(page_request(1, 10_000))
            .matches(|_| FIRST_ATTEMPT.swap(false, Ordering::Relaxed));
        then.status(503);
    });
    let older = page(&server, 1, 10_000, &[event(5_000)]);
    let found = provider(&server, None)
        .fallback_keys(INBOX, original().hash(), BLOCK, 20_000)
        .await
        .unwrap();
    assert_eq!(found, original());
    getter.assert();
    recent.assert();
    busy.assert();
    older.assert();
}

#[tokio::test]
async fn does_not_retry_a_rejected_log_page() {
    let server = MockServer::start_async().await;
    let rejected = server.mock(|when, then| {
        when.method(POST).json_body(page_request(0, 9_999));
        then.status(400);
    });
    let result = provider(&server, None)
        .fallback_keys(INBOX, original().hash(), BLOCK, 9_999)
        .await;
    assert!(result.unwrap_err().to_string().contains("HTTP status 400"));
    rejected.assert();
}

#[tokio::test]
async fn respects_disabled_and_explicit_total_log_lookback() {
    for lookback in [0, 10_001] {
        let server = MockServer::start_async().await;
        let recent = page(&server, 10_001, 20_000, &[]);
        let oldest = page(&server, 10_000, 10_000, &[]);
        let outside = page(&server, 0, 9_999, &[event(9_999)]);
        let unexpected = server.mock(|when, then| {
            when.method(POST)
                .json_body_partial(r#"{"method":"eth_getLogs"}"#);
            then.status(500);
        });
        let result = provider(&server, Some(lookback))
            .fallback_keys(INBOX, original().hash(), BLOCK, 20_000)
            .await;
        assert!(result.is_err());
        recent.assert_hits(usize::from(lookback > 0));
        oldest.assert_hits(usize::from(lookback > 0));
        outside.assert_hits(0);
        unexpected.assert_hits(0);
    }
}

#[tokio::test]
async fn refuses_logs_outside_the_queried_page_and_mismatched_preimages() {
    let mut wrong_data = event(10_001);
    wrong_data["data"] = json!(Bytes::from(keys(3).abi_encode()));
    let mut removed = event(10_001);
    removed["removed"] = json!(true);
    let mut wrong_topic = event(10_001);
    wrong_topic["topics"][1] = json!(keys(3).hash());
    let mut wrong_address = event(10_001);
    wrong_address["address"] = json!(Address::ZERO);
    for log in [
        event(10_000),
        wrong_data,
        removed,
        wrong_topic,
        wrong_address,
    ] {
        let server = MockServer::start_async().await;
        let returned = page(&server, 10_001, 20_000, &[log]);
        assert!(
            provider(&server, Some(10_000))
                .fallback_keys(INBOX, original().hash(), BLOCK, 20_000)
                .await
                .is_err()
        );
        returned.assert();
    }
}

#[tokio::test]
async fn explicit_reference_window_can_still_find_a_republished_list() {
    let server = MockServer::start_async().await;
    let recent = page(&server, 19_901, 20_000, &[event(19_910)]);
    let found = provider(&server, Some(100))
        .fallback_keys_at_reference(INBOX, original().hash(), BLOCK, 20_000)
        .await
        .unwrap();
    assert_eq!(found, Some(original()));
    recent.assert();
}

#[tokio::test]
async fn generation_probe_defers_logs_until_the_origin_read() {
    let server = MockServer::start_async().await;
    let _getter = server.mock(|when, then| {
        when.method(POST)
            .json_body_partial(r#"{"method":"eth_call"}"#);
        then.status(200).json_body(json!({
            "jsonrpc":"2.0","id":1,"result":Bytes::from(keys(3).abi_encode()),
        }));
    });
    let recent = page(&server, 10_001, 20_000, &[event(12_345)]);
    let first = page(&server, 0, 9_999, &[event(100)]);
    let provider = provider(&server, None);
    assert!(
        provider
            .fallback_keys_at_reference(INBOX, original().hash(), BLOCK, 20_000)
            .await
            .unwrap()
            .is_none()
    );
    recent.assert_hits(0);
    let found = provider
        .fallback_keys(INBOX, original().hash(), B256::repeat_byte(3), 9_999)
        .await
        .unwrap();
    assert_eq!(found, original());
    first.assert();
}
