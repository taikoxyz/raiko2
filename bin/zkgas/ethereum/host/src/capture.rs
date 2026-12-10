//! Acquire an original signed Ethereum payload and its authenticated witness.
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use alloy_eips::BlockNumberOrTag;
use alloy_json_rpc::RequestPacket;
use alloy_primitives::B256;
use alloy_provider::{Provider, ProviderBuilder};
use alloy_rpc_client::RpcClient;
use alloy_transport::{TransportError, TransportErrorKind, TransportFut};
use alloy_transport_http::reqwest;
use anyhow::{Context, Result, anyhow, ensure};
use bincode::Options;
use clap::Parser;
use ethereum_workload_core::{
    EthereumBlockResult, MAX_INPUT_BYTES, StatelessInput, decode_input, validate_ethereum_block,
};
use raiko2_primitives::SupportedChainSpecs;
use raiko2_provider::on_the_spot_witness::execution_witness;
use reth_ethereum_primitives::Block;
use reth_evm_ethereum::EthEvmConfig;
use serde_json::{Value, json};
use url::Url;

use crate::{
    capture_diagnostic::{MAX_DIAGNOSTIC_BYTES, Recorder, Session},
    report::{envelope, public_hex, publish},
};

#[derive(Parser)]
#[command(about = "Capture an Ethereum Mainnet payload and its authenticated execution witness")]
pub struct CaptureArgs {
    #[arg(long)]
    block_number: u64,
    #[arg(long)]
    expected_block_hash: B256,
    #[arg(long, default_value = "ETH_RPC_URL")]
    rpc_url_env: String,
    #[arg(long)]
    output_bincode: PathBuf,
    #[arg(long)]
    report: PathBuf,
    /// Optional fixed-stage/error sidecar; no endpoint or provider error transcript.
    #[arg(long)]
    diagnostic_out: Option<PathBuf>,
    #[arg(long, default_value_t = 1800, value_parser = clap::value_parser!(u64).range(1..))]
    timeout_secs: u64,
}

fn destination(path: &Path) -> Result<PathBuf> {
    zkgas::validate_new_file_destination(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(parent
        .canonicalize()?
        .join(path.file_name().context("missing output filename")?))
}

// The witness API supplies BlockId::hash(), which Alloy 2.5 serializes as a bare
// hex string. State queries in this capture always refer to the canonical chain.
// Use the explicit EIP-1898 block parameter on the wire without changing the hash.
fn explicit_canonical_state_hash(request: &mut Value) {
    let index = match request["method"].as_str() {
        Some("eth_getProof" | "eth_getStorageAt") => 2,
        Some("eth_getBalance" | "eth_getCode" | "eth_getTransactionCount") => 1,
        _ => return,
    };
    let Some(param) = request
        .get_mut("params")
        .and_then(|params| params.get_mut(index))
    else {
        return;
    };
    if let Some(hash) = param.as_str().and_then(|text| text.parse::<B256>().ok()) {
        *param = json!({"blockHash":hash,"requireCanonical":true});
    }
}

// Alloy's default HTTP transport buffers arbitrary response bodies. Bound every RPC call,
// including proof/storage requests made internally by the existing witness builder.
fn bounded_client(url: Url, timeout: Duration, max_response_bytes: usize) -> Result<RpcClient> {
    let http = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let service = tower::service_fn(move |request: RequestPacket| -> TransportFut<'static> {
        let http = http.clone();
        let url = url.clone();
        Box::pin(async move {
            let mut wire = serde_json::to_value(&request)
                .map_err(|_| TransportErrorKind::custom_str("could not serialize RPC request"))?;
            match &mut wire {
                Value::Array(batch) => batch.iter_mut().for_each(explicit_canonical_state_hash),
                single => explicit_canonical_state_hash(single),
            }
            let mut response = http
                .post(url)
                .headers(request.headers())
                .json(&wire)
                .send()
                .await
                .map_err(|_| TransportErrorKind::custom_str("RPC transport failed"))?;
            if !response.status().is_success() {
                return Err(TransportErrorKind::http_error(
                    response.status().as_u16(),
                    String::new(),
                ));
            }
            let too_large = || TransportErrorKind::custom_str("RPC response byte limit exceeded");
            if response
                .content_length()
                .is_some_and(|len| len > max_response_bytes as u64)
            {
                return Err(too_large());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| TransportErrorKind::custom_str("RPC body read failed"))?
            {
                if chunk.len() > max_response_bytes - body.len() {
                    return Err(too_large());
                }
                body.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&body)
                .map_err(|_| TransportErrorKind::custom_str("invalid RPC response"))
        })
    });
    Ok(RpcClient::builder().transport(service, false))
}

fn rpc_failure(method: &str, error: &TransportError) -> anyhow::Error {
    if let Some(response) = error.as_error_resp() {
        return anyhow!("{method} failed (JSON-RPC code {})", response.code);
    }
    if let TransportError::Transport(kind) = error {
        if let Some(http) = kind.as_http_error() {
            return anyhow!("{method} failed (HTTP {})", http.status);
        }
        if matches!(kind, TransportErrorKind::Custom(reason) if reason.to_string() == "RPC response byte limit exceeded")
        {
            return anyhow!("{method} failed (RPC response byte limit exceeded)");
        }
    }
    anyhow!("{method} failed")
}

async fn verify_height<P: Provider>(provider: &P, number: u64, hash: B256) -> Result<()> {
    let block = provider
        .get_block_by_number(number.into())
        .await
        .map_err(|error| rpc_failure("eth_getBlockByNumber", &error))?
        .context("canonical height unavailable")?;
    ensure!(
        block.header.number == number
            && block.header.hash == hash
            && block.header.inner.hash_slow() == hash,
        "canonical height differs from pinned identity"
    );
    Ok(())
}

fn witness_error(error: anyhow::Error) -> anyhow::Error {
    // Never display arbitrary provider messages (they may echo endpoint credentials).
    let message = format!("{error:#}");
    for method in [
        "debug_storageRangeAt",
        "eth_getProof",
        "eth_getCode",
        "eth_getStorageAt",
        "eth_getBlock",
        "eth_getBalance",
        "eth_getTransactionCount",
    ] {
        if message.contains(method) {
            if let Some(source) = error
                .chain()
                .find_map(|cause| cause.downcast_ref::<TransportError>())
            {
                return anyhow!(
                    "execution witness acquisition: {}",
                    rpc_failure(method, source)
                );
            }
            let category = if message.contains("invalid account proof")
                || message.contains("invalid eth_getProof response")
            {
                "invalid account or storage proof"
            } else if message.contains("historical state")
                || message.contains("missing trie node")
                || message.contains("pruned")
            {
                "historical state unavailable"
            } else if message.contains("RPC response byte limit exceeded") {
                "RPC response byte limit exceeded"
            } else {
                "source or witness failure"
            };
            return anyhow!("execution witness acquisition failed during {method} ({category})");
        }
    }
    anyhow!("Ethereum execution witness acquisition failed")
}

async fn capture(
    args: &CaptureArgs,
    diagnostic: Option<&Recorder>,
) -> Result<(Vec<u8>, EthereumBlockResult)> {
    let endpoint = std::env::var(&args.rpc_url_env)
        .map_err(|_| anyhow!("RPC URL environment variable unavailable"))?;
    let url = Url::parse(&endpoint).context("invalid RPC URL")?;
    ensure!(
        matches!(url.scheme(), "https" | "http"),
        "RPC URL must use HTTP or HTTPS"
    );
    let client = bounded_client(url, Duration::from_secs(args.timeout_secs), MAX_INPUT_BYTES)?;
    let provider = ProviderBuilder::new().connect_client(client);
    let chain_id = provider
        .get_chain_id()
        .await
        .map_err(|error| rpc_failure("eth_chainId", &error))?;
    ensure!(chain_id == 1, "RPC source is not Ethereum Mainnet chain 1");
    let hash = args.expected_block_hash;
    let number = args.block_number;
    verify_height(&provider, number, hash).await?;
    let rpc_block = provider
        .get_block_by_hash(hash)
        .full()
        .await
        .map_err(|error| rpc_failure("eth_getBlockByHash", &error))?
        .context("pinned block unavailable")?;
    ensure!(
        rpc_block.header.hash == hash
            && rpc_block.header.number == number
            && rpc_block.header.inner.hash_slow() == hash,
        "pinned block identity mismatch"
    );
    ensure!(
        rpc_block.uncles.is_empty(),
        "unsupported ommers in Ethereum payload"
    );
    // An empty RPC transaction array can deserialize as either representation.
    ensure!(
        rpc_block.transactions.is_full()
            || rpc_block
                .transactions
                .as_hashes()
                .is_some_and(|hashes| hashes.is_empty()),
        "RPC did not return full signed transactions"
    );
    let block: Block = rpc_block.into();
    let mut witness = execution_witness(
        EthEvmConfig::mainnet(),
        &provider,
        BlockNumberOrTag::Number(number),
    )
    .await
    .map_err(|error| {
        if let Some(diagnostic) = diagnostic {
            diagnostic.record_error(&error);
        }
        witness_error(error)
    })?;
    verify_height(&provider, number, hash).await?;
    // The provider's bytecode cache is a hash map. Freeze its order for repeat captures.
    witness.codes.sort_unstable();
    witness.codes.dedup();
    let mut chain_spec = SupportedChainSpecs::default()
        .get_chain_spec("ethereum")
        .context("built-in Ethereum metadata unavailable")?;
    chain_spec.rpc.clear();
    chain_spec.beacon_rpc = None;
    let input = StatelessInput {
        block,
        chain_spec,
        witness,
        accounts: Default::default(),
    };
    // Keep validation and serialization off the timer's async task. Only the caller can publish.
    tokio::task::spawn_blocking(move || {
        let bytes = bincode::DefaultOptions::new()
            .with_fixint_encoding()
            .with_limit(MAX_INPUT_BYTES as u64)
            .serialize(&input)
            .context("encode bounded Ethereum input")?;
        drop(input);
        let decoded = decode_input(&bytes).context("verify canonical capture bytes")?;
        let result = validate_ethereum_block(decoded, hash)?;
        Ok((bytes, result))
    })
    .await
    .context("Ethereum witness validation worker failed")?
}

async fn run_capture(args: &CaptureArgs, diagnostic: Option<&Recorder>) -> Result<()> {
    let (bytes, result) = tokio::time::timeout(
        Duration::from_secs(args.timeout_secs),
        capture(args, diagnostic),
    )
    .await
    .context("Ethereum capture timed out")??;
    let mut report = envelope(
        "ethereum-block-capture",
        &zkgas::sha256_hex(&bytes),
        bytes.len(),
    )?;
    report["source"] = json!({"chain_id":1, "block_number":args.block_number, "block_hash":args.expected_block_hash});
    report["result"] = json!(result);
    report["public_values"] = json!(public_hex(&result)?);
    zkgas::write_new_file(&args.output_bincode, &bytes, MAX_INPUT_BYTES as u64)?;
    publish(&args.report, &report)
}

fn finish_diagnostic(
    path: &Path,
    args: &CaptureArgs,
    recorder: &Recorder,
    result: Result<()>,
) -> Result<()> {
    if let Err(error) = &result {
        recorder.record_error(error);
    }
    let snapshot = recorder.snapshot(
        args.block_number,
        &args.expected_block_hash.to_string(),
        result.is_ok(),
    );
    let write_result = (|| {
        let mut bytes = serde_json::to_vec_pretty(&snapshot)?;
        bytes.push(b'\n');
        ensure!(
            bytes.len() <= MAX_DIAGNOSTIC_BYTES,
            "capture diagnostic size limit exceeded"
        );
        zkgas::write_new_file(path, &bytes, MAX_DIAGNOSTIC_BYTES as u64)
    })();
    match (result, write_result) {
        (result, Ok(())) => result,
        (Err(error), Err(_)) => {
            // `run_capture` already uses the ordinary sanitized Display surface.
            // Keep that visible without printing its potentially private cause chain.
            let visible = format!("{error}; capture diagnostic publication also failed");
            Err(error.context(visible))
        }
        (Ok(()), Err(_)) => Err(anyhow!("capture diagnostic publication failed")),
    }
}

pub async fn run(args: CaptureArgs) -> Result<()> {
    let input = destination(&args.output_bincode)?;
    let report = destination(&args.report)?;
    ensure!(input != report, "capture destinations must differ");
    let Some(path) = &args.diagnostic_out else {
        return run_capture(&args, None).await;
    };
    let path = destination(path)?;
    ensure!(
        path != input && path != report,
        "capture diagnostic destination must differ"
    );
    let session = Session::start()?;
    let result = session
        .observe(run_capture(&args, Some(&session.recorder)))
        .await;
    finish_diagnostic(&path, &args, &session.recorder, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    fn diagnostic_args(dir: &Path, diagnostic_out: Option<PathBuf>) -> CaptureArgs {
        CaptureArgs {
            block_number: 1,
            expected_block_hash: B256::ZERO,
            rpc_url_env: "ETH_CAPTURE_TEST_MISSING_ENDPOINT".into(),
            output_bincode: dir.join("input.bin"),
            report: dir.join("report.json"),
            diagnostic_out,
            timeout_secs: 1,
        }
    }

    #[test]
    fn default_cli_keeps_diagnostics_disabled() {
        let args = CaptureArgs::try_parse_from([
            "capture",
            "--block-number",
            "1",
            "--expected-block-hash",
            &B256::ZERO.to_string(),
            "--output-bincode",
            "input.bin",
            "--report",
            "report.json",
        ])
        .unwrap();
        assert!(args.diagnostic_out.is_none());
    }

    #[tokio::test]
    async fn existing_or_aliased_diagnostic_destination_fails_before_rpc() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagnostic.json");
        std::fs::write(&path, b"retained").unwrap();
        assert!(
            run(diagnostic_args(dir.path(), Some(path.clone())))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"retained");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        for name in ["input.bin", "report.json"] {
            let alias = dir.path().join("sub").join("..").join(name);
            let error = run(diagnostic_args(dir.path(), Some(alias)))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("destination must differ"));
        }
        assert!(!dir.path().join("input.bin").exists());
        assert!(!dir.path().join("report.json").exists());
    }

    #[tokio::test]
    async fn requested_diagnostic_preserves_capture_failure_without_publishing_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagnostic.json");
        let error = run(diagnostic_args(dir.path(), Some(path.clone())))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "RPC URL environment variable unavailable"
        );
        let report: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(report["status"], "failed");
        assert_eq!(report["error"]["category"], "unclassified");
        assert!(!dir.path().join("input.bin").exists());
        assert!(!dir.path().join("report.json").exists());
    }

    #[test]
    fn late_diagnostic_collision_never_overwrites_or_discards_primary_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagnostic.json");
        std::fs::write(&path, b"retained").unwrap();
        let args = diagnostic_args(dir.path(), Some(path.clone()));
        let error = finish_diagnostic(
            &path,
            &args,
            &Recorder::default(),
            Err(anyhow!("primary-failure")),
        )
        .unwrap_err();
        assert!(error.chain().any(|e| e.to_string() == "primary-failure"));
        assert!(error.to_string().contains("primary-failure"));
        assert!(error.to_string().contains("diagnostic publication"));
        assert_eq!(std::fs::read(path).unwrap(), b"retained");
    }

    #[test]
    fn only_state_queries_encode_their_exact_block_hash_as_a_canonical_eip1898_object() {
        let hash = B256::repeat_byte(17);
        let slot = B256::repeat_byte(34);
        for (method, params) in [
            ("eth_getProof", json!(["addr", [slot], hash])),
            ("eth_getStorageAt", json!(["addr", slot, hash])),
            ("eth_getCode", json!(["addr", hash])),
            ("eth_getTransactionCount", json!(["addr", hash])),
            ("eth_getBalance", json!(["addr", hash])),
        ] {
            let mut req = json!({"method":method,"params":params,"id":7});
            explicit_canonical_state_hash(&mut req);
            let mut expected = params;
            *expected.as_array_mut().unwrap().last_mut().unwrap() =
                json!({"blockHash":hash,"requireCanonical":true});
            assert_eq!(req, json!({"method":method,"params":expected,"id":7}));
        }
        for req in [
            json!({"method":"eth_getBlockByHash","params":[hash,true]}),
            json!({"method":"debug_storageRangeAt","params":[hash,0,"addr",slot,100]}),
            json!({"method":"eth_getProof","params":["addr",[slot],"latest"]}),
            json!({"method":"eth_getStorageAt","params":["addr",slot,"0x12"]}),
        ] {
            let mut actual = req.clone();
            explicit_canonical_state_hash(&mut actual);
            assert_eq!(actual, req);
        }
    }

    #[test]
    fn witness_failure_preserves_rpc_code_without_the_service_message() {
        let payload: alloy_json_rpc::ErrorPayload =
            serde_json::from_value(json!({"code":-32602,"message":"credential-sentinel"})).unwrap();
        let error =
            anyhow::Error::new(TransportError::err_resp(payload)).context("eth_getProof failed");
        assert_eq!(
            witness_error(error).to_string(),
            "execution witness acquisition: eth_getProof failed (JSON-RPC code -32602)"
        );
    }

    #[tokio::test]
    async fn both_declared_and_streamed_response_lengths_are_bounded() {
        for response in [
            "HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nnull\r\n4\r\nmore\r\n0\r\n\r\n",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap())
                .parse()
                .unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut size = 0;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(length) = line.to_lowercase().strip_prefix("content-length:") {
                        size = length.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; size]).unwrap();
                socket.write_all(response.as_bytes()).unwrap();
            });
            let client = bounded_client(url, Duration::from_secs(3), 7).unwrap();
            let provider = ProviderBuilder::new().connect_client(client);
            let error = provider.get_chain_id().await.unwrap_err();
            assert!(
                rpc_failure("eth_chainId", &error)
                    .to_string()
                    .contains("byte limit exceeded")
            );
            server.join().unwrap();
        }
    }
}
