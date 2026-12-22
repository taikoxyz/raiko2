use super::*;
use crate::{NetworkProvider, Provider, RpcClientConfig};
use alloy::rlp::{Encodable, encode};
use httpmock::{Method::POST, MockServer};
use serde_json::{Value, json};

fn fixture() -> (MockServer, NetworkProvider) {
    let server = MockServer::start();
    let provider = NetworkProvider::new_etna_pair_with_witness_rpc(
        &server.url("/execution"),
        &server.url("/execution"),
        &server.url("/witness"),
        &RpcClientConfig::default(),
        8 * 1024 * 1024,
    )
    .unwrap();
    server.mock(|when, then| {
        when.method(POST)
            .path("/witness")
            .body_contains("eth_chainId");
        then.json_body(json!({"jsonrpc":"2.0","id":0,"result":"0x1"}));
    });
    (server, provider)
}

fn reply<'a>(
    server: &'a MockServer,
    method: &str,
    params: &Value,
    result: &Value,
) -> httpmock::Mock<'a> {
    server.mock(|when, then| {
        when.method(POST).path("/witness").json_body(json!({
            "jsonrpc":"2.0","id":1,"method":method,"params":params
        }));
        then.json_body(json!({"jsonrpc":"2.0","id":1,"result":result}));
    })
}

fn encoded_manifest(block: &Block, hashes: &[B256]) -> String {
    let mut payload = encode(block.header.hash_slow());
    block.header.parent_hash.encode(&mut payload);
    Vec::<Bytes>::new().encode(&mut payload);
    vec![Bytes::from_static(b"trie")].encode(&mut payload);
    vec![Bytes::from_static(b"key")].encode(&mut payload);
    hashes.to_vec().encode(&mut payload);
    let mut raw = Vec::new();
    Header {
        list: true,
        payload_length: payload.len(),
    }
    .encode(&mut raw);
    raw.extend(payload);
    STANDARD.encode(raw)
}

fn page(codes: &[Bytes]) -> Value {
    json!(STANDARD.encode(encode(codes.to_vec())))
}

#[tokio::test]
async fn advances_by_returned_count_preserves_order_and_shares_across_batches() {
    let (server, provider) = fixture();
    let block = Block::default();
    let hash = block.header.hash_slow();
    let mut next = Block::default();
    next.header.parent_hash = hash;
    next.header.number = 1;
    let codes: Vec<_> = (0..257_u32)
        .map(|n| Bytes::from(n.to_be_bytes().to_vec()))
        .collect();
    let hashes: Vec<_> = codes.iter().map(keccak256).collect();
    reply(
        &server,
        MANIFEST,
        &json!([hash]),
        &json!(encoded_manifest(&block, &hashes)),
    );
    let first = reply(
        &server,
        CODES,
        &json!([hash, &hashes[..256]]),
        &page(&codes[..1]),
    );
    let rest = reply(
        &server,
        CODES,
        &json!([hash, &hashes[1..]]),
        &page(&codes[1..]),
    );
    let repeated = [hashes[256], hashes[7], hashes[7]];
    reply(
        &server,
        MANIFEST,
        &json!([next.header.hash_slow()]),
        &json!(encoded_manifest(&next, &repeated)),
    );
    let mut reader = provider.etna_witness_reader().unwrap();
    let batch = reader.try_batch(&[block], 257 * 4).await.unwrap().unwrap();
    assert_eq!(batch.new_code_bytes, 257 * 4);
    assert_eq!(batch.witnesses[0].codes, codes);
    assert_eq!(batch.witnesses[0].keys, [Bytes::from_static(b"key")]);
    assert_eq!(batch.witnesses[0].state[0].bytes().as_ref(), b"trie");
    let cached = reader.try_batch(&[next], 0).await.unwrap().unwrap();
    assert_eq!(cached.new_code_bytes, 0);
    assert_eq!(
        cached.witnesses[0].codes,
        [codes[256].clone(), codes[7].clone(), codes[7].clone()]
    );
    first.assert_hits(1);
    rest.assert_hits(1);
}

#[tokio::test]
async fn rejects_non_progress_long_mismatched_malformed_and_over_budget_pages() {
    let block = Block::default();
    let hash = block.header.hash_slow();
    let code = Bytes::from_static(b"code");
    let hashes = [keccak256(&code)];
    let (server, provider) = fixture();
    reply(
        &server,
        MANIFEST,
        &json!([hash]),
        &json!(encoded_manifest(&block, &hashes)),
    );
    for (value, limit) in [
        (page(&[]), 4),
        (page(&[code.clone(), code.clone()]), 8),
        (page(&[Bytes::from_static(b"bad")]), 4),
        (page(&[Bytes::new()]), 4),
        (json!("not base64"), 4),
        (json!(STANDARD.encode([0xc0, 0x80])), 4),
        (page(std::slice::from_ref(&code)), 3),
    ] {
        let mut mock = reply(&server, CODES, &json!([hash, hashes]), &value);
        let mut reader = provider.etna_witness_reader().unwrap();
        assert!(
            reader
                .try_batch(std::slice::from_ref(&block), limit)
                .await
                .is_err()
        );
        mock.assert_hits(1);
        mock.delete();
    }
}

#[tokio::test]
async fn missing_page_method_after_a_valid_manifest_is_an_error() {
    let (server, provider) = fixture();
    let block = Block::default();
    reply(
        &server,
        MANIFEST,
        &json!([block.header.hash_slow()]),
        &json!(encoded_manifest(&block, &[B256::ZERO])),
    );
    let missing = server.mock(|when, then| {
        when.path("/witness").body_contains(CODES);
        then.json_body(json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"missing"}}));
    });
    let mut reader = provider.etna_witness_reader().unwrap();
    assert!(reader.try_batch(&[block], 100).await.is_err());
    missing.assert_hits(1);
}

#[test]
fn checks_both_hashes_and_exact_binary_limits() {
    let block = Block::default();
    let hash = block.header.hash_slow();
    let encoded = encoded_manifest(&block, &[]);
    assert!(manifest(&encoded, B256::ZERO, block.header.parent_hash).is_err());
    assert!(manifest(&encoded, hash, B256::repeat_byte(1)).is_err());
    let (_, hashes) = manifest(&encoded, hash, block.header.parent_hash).unwrap();
    assert_eq!(hashes, Vec::<B256>::new());
    let len = STANDARD.decode(&encoded).unwrap().len();
    assert!(list(&encoded, len).is_ok());
    assert!(list(&encoded, len - 1).is_err());
    assert!(list(&STANDARD.encode(vec![0; PAGE_LIMIT + 1]), PAGE_LIMIT).is_err());
}

#[tokio::test]
async fn empty_manifest_needs_no_code_request_and_pins_the_range_to_v1() {
    let (server, provider) = fixture();
    let block = Block::default();
    let mut first = reply(
        &server,
        MANIFEST,
        &json!([block.header.hash_slow()]),
        &json!(encoded_manifest(&block, &[])),
    );
    let mut reader = provider.etna_witness_reader().unwrap();
    let batch = reader
        .try_batch(std::slice::from_ref(&block), 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(batch.witnesses[0].codes, Vec::<Bytes>::new());
    first.delete();
    let missing = server.mock(|when, then| {
        when.path("/witness").body_contains(MANIFEST);
        then.json_body(json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"missing"}}));
    });
    assert!(reader.try_batch(&[block], 0).await.is_err());
    missing.assert_hits(1);
}
