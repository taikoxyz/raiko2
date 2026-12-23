use super::*;
use crate::{NetworkProvider, Provider, RpcClientConfig, RpcRetryConfig};
use alloy::rlp::{Encodable, encode};
use httpmock::{Method::POST, MockServer};
use serde_json::{Value, json};
use std::time::Duration;

fn fixture() -> (MockServer, NetworkProvider) {
    fixture_with_retry(RpcRetryConfig::default())
}

fn fixture_with_retry(retry: RpcRetryConfig) -> (MockServer, NetworkProvider) {
    let server = MockServer::start();
    let provider = limited_provider(&server, retry, 8 * 1024 * 1024);
    server.mock(|when, then| {
        when.method(POST)
            .path("/witness")
            .body_contains("eth_chainId");
        then.json_body(json!({"jsonrpc":"2.0","id":0,"result":"0x1"}));
    });
    (server, provider)
}

fn limited_provider(
    server: &MockServer,
    retry: RpcRetryConfig,
    max_response_bytes: usize,
) -> NetworkProvider {
    NetworkProvider::new_etna_pair_with_witness_rpc(
        &server.url("/execution"),
        &server.url("/execution"),
        &server.url("/witness"),
        &RpcClientConfig {
            retry,
            ..RpcClientConfig::default()
        },
        max_response_bytes,
    )
    .unwrap()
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
    encoded_manifest_with_state(block, &[Bytes::from_static(b"trie")], hashes)
}

fn encoded_manifest_with_state(block: &Block, state: &[Bytes], hashes: &[B256]) -> String {
    let mut payload = encode(block.header.hash_slow());
    block.header.parent_hash.encode(&mut payload);
    Vec::<Bytes>::new().encode(&mut payload);
    state.to_vec().encode(&mut payload);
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
    let limit = 1024;
    assert!(manifest(&encoded, limit, B256::ZERO, block.header.parent_hash).is_err());
    assert!(manifest(&encoded, limit, hash, B256::repeat_byte(1)).is_err());
    let (_, hashes) = manifest(&encoded, limit, hash, block.header.parent_hash).unwrap();
    assert_eq!(hashes, Vec::<B256>::new());
    let len = STANDARD.decode(&encoded).unwrap().len();
    assert!(list(&encoded, len).is_ok());
    assert!(list(&encoded, len - 1).is_err());
    assert!(list(&STANDARD.encode(vec![0; PAGE_LIMIT + 1]), PAGE_LIMIT).is_err());
}

#[tokio::test]
async fn only_the_configured_response_limit_bounds_a_manifest() {
    let (server, _) = fixture();
    let block = Block::default();
    let state = vec![Bytes::from(vec![7; 24 * 1024 * 1024]); 3];
    let encoded = encoded_manifest_with_state(&block, &state, &[]);
    let size = encoded.len();
    reply(
        &server,
        MANIFEST,
        &json!([block.header.hash_slow()]),
        &json!(encoded),
    );
    for (limit, fits) in [(size, false), (size + 1024, true)] {
        let provider = limited_provider(&server, RpcRetryConfig::default(), limit);
        let mut reader = provider.etna_witness_reader().unwrap();
        let batch = reader.try_batch(std::slice::from_ref(&block), 0).await;
        assert_eq!(batch.is_ok(), fits, "{:?}", batch.err());
    }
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

#[tokio::test]
async fn retries_only_the_busy_request() {
    let block = Block::default();
    let hash = block.header.hash_slow();
    let codes = [Bytes::from_static(b"one"), Bytes::from_static(b"two")];
    let hashes = codes.each_ref().map(keccak256);
    let requests = [
        (
            MANIFEST,
            json!([hash]),
            json!(encoded_manifest(&block, &hashes)),
        ),
        (CODES, json!([hash, hashes]), page(&codes[..1])),
        (CODES, json!([hash, hashes[1..]]), page(&codes[1..])),
    ];
    for status in [429, 503] {
        for (method, params, _) in &requests {
            let (server, provider) = fixture_with_retry(RpcRetryConfig {
                max_attempts: 100,
                initial_backoff_ms: 20,
                ..RpcRetryConfig::default()
            });
            // The first registered match wins, so this hides the reply until it is deleted.
            let busy = server.mock(|when, then| {
                when.path("/witness")
                    .json_body(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}));
                then.status(status);
            });
            let replies = requests
                .each_ref()
                .map(|(method, params, result)| reply(&server, method, params, result));
            let mut reader = provider.etna_witness_reader().unwrap();
            let recover = async {
                while busy.hits_async().await == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                busy.delete_async().await;
            };
            let (batch, ()) =
                tokio::join!(reader.try_batch(std::slice::from_ref(&block), 6), recover);
            assert_eq!(batch.unwrap().unwrap().witnesses[0].codes, codes);
            for reply in replies {
                reply.assert_hits(1);
            }
        }
    }
}

#[tokio::test]
async fn bounds_retries_and_never_repeats_other_http_failures() {
    for (status, attempts) in [(429, 3), (503, 3), (500, 1)] {
        let (server, provider) = fixture_with_retry(RpcRetryConfig {
            max_attempts: 2,
            initial_backoff_ms: 1,
            ..RpcRetryConfig::default()
        });
        let failing = server.mock(|when, then| {
            when.path("/witness").body_contains(MANIFEST);
            then.status(status);
        });
        let mut reader = provider.etna_witness_reader().unwrap();
        assert!(reader.try_batch(&[Block::default()], 0).await.is_err());
        failing.assert_hits(attempts);
    }
}

/// The fixture supplies a complete single-block state. Replay its code and node
/// frames through bounded V1 RPCs, then rebuild the signed packet from the result
/// and the original metadata.
#[tokio::test]
#[ignore = "set ETNA_V9_PACKET to a large single-block ETN9 fixture"]
async fn signed_packet_over_loopback() -> anyhow::Result<()> {
    use std::{fs, io::Write};

    let original = Bytes::from(fs::read(std::env::var("ETNA_V9_PACKET")?)?);
    assert_eq!(&original[..4], b"ETN9");
    let start = 8 + u32::from_le_bytes(original[4..8].try_into()?) as usize;
    let metadata: Value = serde_json::from_slice(&original[8..start])?;
    let payload = &metadata["payload"];
    assert_eq!(payload["executions"].as_array().unwrap().len(), 1);
    let header: alloy::consensus::Header =
        serde_json::from_value(payload["input"]["range"]["blocks"][0]["execution_header"].clone())?;
    let block = Block {
        header,
        ..Default::default()
    };
    let execution = &payload["executions"][0];
    let code_indices: Vec<usize> = serde_json::from_value(execution["code_indices"].clone())?;
    let mut codes = Vec::new();
    let mut pos = start;
    // As in the packet decoder, only the first use of an index adds a code frame.
    for &index in &code_indices {
        anyhow::ensure!(index <= codes.len(), "code index out of bounds");
        if index == codes.len() {
            let size = u32::from_le_bytes(original[pos..pos + 4].try_into()?) as usize;
            pos += 4;
            codes.push(Bytes(original.0.slice(pos..pos + size)));
            pos += size;
        }
    }
    let mut state = Vec::new();
    while pos < original.len() {
        let size = usize::try_from(u64::from_le_bytes(original[pos..pos + 8].try_into()?))?;
        pos += 8;
        state.push(Bytes(original.0.slice(pos..pos + size)));
        pos += size.next_multiple_of(8);
    }
    anyhow::ensure!(
        state.is_sorted_by_key(keccak256),
        "fixture nodes are not in hash order"
    );
    // The node may return trie nodes in any order. The reader must restore hash order.
    state.reverse();
    let hashes = codes.iter().map(keccak256).collect::<Vec<_>>();
    let block_codes: Vec<_> = code_indices.iter().map(|&i| codes[i].clone()).collect();
    let block_hashes: Vec<_> = code_indices.iter().map(|&i| hashes[i]).collect();
    let (server, _) = fixture();
    let network = limited_provider(&server, RpcRetryConfig::default(), 160 * 1024 * 1024);
    let hash = block.header.hash_slow();
    reply(
        &server,
        MANIFEST,
        &json!([hash]),
        &json!(encoded_manifest_with_state(&block, &state, &block_hashes)),
    );
    let pages = mock_pages(&server, &block, &hashes, &codes);
    let mut reader = network.etna_witness_reader().unwrap();
    let limit = 512 * 1024 * 1024;
    let batch = reader
        .try_batch(std::slice::from_ref(&block), limit)
        .await?
        .unwrap();
    let bytes = codes.iter().map(|b| b.len()).sum::<usize>();
    anyhow::ensure!(batch.new_code_bytes == bytes, "unique code charge differs");
    let result = batch.witnesses.into_iter().next().unwrap();
    let cached = reader.try_batch(&[block], 0).await?.unwrap();
    anyhow::ensure!(
        cached.new_code_bytes == 0 && cached.witnesses[0].codes == block_codes,
        "range cache mismatch"
    );
    anyhow::ensure!(result.codes == block_codes, "code contents or order differ");
    let mut rebuilt = original[..start].to_vec();
    let mut frames = 0;
    for (index, code) in code_indices.into_iter().zip(result.codes) {
        if index == frames {
            rebuilt.extend(u32::try_from(code.len())?.to_le_bytes());
            rebuilt.extend(code);
            frames += 1;
        }
    }
    for node in &result.state {
        let node = node.bytes();
        rebuilt.extend((node.len() as u64).to_le_bytes());
        rebuilt.extend(node);
        rebuilt.extend(&[0; 7][..node.len().next_multiple_of(8) - node.len()]);
    }
    anyhow::ensure!(
        rebuilt == original.as_ref(),
        "reconstructed ETN9 packet differs"
    );
    if let Some(path) = std::env::var_os("ETNA_V9_OUTPUT") {
        fs::File::create_new(path)?.write_all(&rebuilt)?;
    }
    println!(
        "verified {} bytes, {} unique code bytes over {} pages",
        original.len(),
        bytes,
        pages
    );
    Ok(())
}

fn mock_pages(server: &MockServer, block: &Block, hashes: &[B256], codes: &[Bytes]) -> u64 {
    let mut pages = 0;
    let mut offset = 0;
    while offset < codes.len() {
        let end = codes.len().min(offset + PAGE_HASHES);
        let mut size = 0;
        let count = codes[offset..end]
            .iter()
            .take_while(|code| {
                size += code.length();
                Header {
                    list: true,
                    payload_length: size,
                }
                .length_with_payload()
                    <= PAGE_LIMIT
            })
            .count();
        assert!(count > 0);
        reply(
            server,
            CODES,
            &json!([block.header.hash_slow(), &hashes[offset..end]]),
            &page(&codes[offset..offset + count]),
        );
        pages += 1;
        offset += count;
    }
    pages
}

#[tokio::test]
async fn paged_and_ordinary_reads_share_one_slot_until_the_body_finishes() {
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        time::timeout,
    };
    for shared in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let execution = if shared {
            url.clone()
        } else {
            format!("{url}/execution")
        };
        let provider = NetworkProvider::new_etna_pair_with_witness_rpc(
            &execution,
            &execution,
            &url,
            &RpcClientConfig {
                concurrency_limit: 1,
                retry: RpcRetryConfig {
                    max_attempts: 0,
                    ..Default::default()
                },
                ..Default::default()
            },
            8192,
        )
        .unwrap();
        let mut first = provider.etna_witness_reader().unwrap();
        let mut second = provider.etna_witness_reader().unwrap();
        let l2 = first.l2;
        let ordinary = if shared {
            &l2.client
        } else {
            &l2.witness_client
        };
        let blocks = [Block::default()];
        let code = Bytes::from_static(b"code");
        let manifest = encoded_manifest(&blocks[0], &[keccak256(&code)]);
        let server = async {
            // Two complete readers each fetch a manifest, chain ID and code page.
            // The seventh request competes with them via the ordinary Alloy client.
            for _ in 0..7 {
                let (socket, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(socket);
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert!(stream.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = Some(n.trim().parse::<usize>().unwrap());
                    }
                }
                let mut body = vec![0; length.unwrap()];
                stream.read_exact(&mut body).await.unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    MANIFEST => json!(manifest),
                    CODES => page(std::slice::from_ref(&code)),
                    "eth_chainId" => json!("0x1"),
                    method => panic!("unexpected {method}"),
                };
                let body = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
                let headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(headers.as_bytes()).await.unwrap();
                assert!(
                    timeout(Duration::from_millis(35), listener.accept())
                        .await
                        .is_err(),
                    "another request started before the bounded body read finished"
                );
                stream.write_all(body.as_bytes()).await.unwrap();
            }
        };
        let reads = async {
            let (one, two, chain) = tokio::join!(
                first.try_batch(&blocks, 4),
                second.try_batch(&blocks, 4),
                ordinary.request::<_, String>("eth_chainId", ())
            );
            assert_eq!(chain.unwrap(), "0x1");
            for result in [one, two] {
                assert_eq!(result.unwrap().unwrap().witnesses[0].codes, [code.clone()]);
            }
        };
        timeout(Duration::from_secs(10), async {
            tokio::join!(server, reads);
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn only_verified_pages_reach_the_callers_budget() {
    let (server, provider) = fixture();
    let blocks = [Block::default()];
    let hash = blocks[0].header.hash_slow();
    let codes = [Bytes::from_static(b"ok"), Bytes::from_static(b"code")];
    let hashes = codes.each_ref().map(keccak256);
    reply(
        &server,
        MANIFEST,
        &json!([hash]),
        &json!(encoded_manifest(&blocks[0], &hashes)),
    );
    let mut reader = provider.etna_witness_reader().unwrap();
    let mut bad = reply(
        &server,
        CODES,
        &json!([hash, hashes]),
        &page(&[codes[0].clone(), Bytes::from_static(b"bad")]),
    );
    let error = reader
        .try_batch_charging(&blocks, |_| panic!("charged a malformed page"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("hash mismatch"));
    bad.delete();
    let good = reply(&server, CODES, &json!([hash, hashes]), &page(&codes));
    let error = reader
        .try_batch_charging(&blocks, |bytes| {
            assert_eq!(bytes, 6);
            Err(RaikoError::Preflight("range budget".to_owned()))
        })
        .await
        .unwrap_err();
    assert!(matches!(error,RaikoError::Preflight(s) if s=="range budget"));
    let batch = reader.try_batch(&blocks, 6).await.unwrap().unwrap();
    assert_eq!(batch.new_code_bytes, 6);
    good.assert_hits(2);
}
