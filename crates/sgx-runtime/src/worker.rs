//! A single measured session. No HTTP parsing, scheduling or automatic retries.

use std::net::Ipv4Addr;

use alloy_primitives::Address;
use anyhow::{Context, Result, ensure};
use raiko2_remote_protocol::{Raiko2EtnaRequest, Raiko2ProofResponse};
use raiko2_sgx_ipc::{Operation, Reply, announce, receive, respond};
use secp256k1::SecretKey;
use tokio::net::TcpStream;

use crate::{
    GlobalOpts, RuntimeMode, ServeOpts, ServiceConfig,
    aggregation::aggregate_request,
    bootstrap::{public_key, public_key_to_address},
    etna::prove_etna_request,
    proposal::prove_request,
    protocol::RequestFailure,
    resolve_service_config, startup,
    tee::{GramineProvider, NativeProvider, TeeProvider},
};

/// Connect a single worker to the relay and serve until it closes the stream.
///
/// # Errors
/// Returns configuration, signing identity or session failures. A malformed
/// application payload only fails its own call.
pub async fn run_worker(global: GlobalOpts, opts: ServeOpts, port: u16) -> Result<()> {
    let config = resolve_service_config(&global, &opts)?;
    startup::log_startup_summary(&global, &config);
    match global.mode {
        RuntimeMode::Tee => session(GramineProvider::new(), global.mode, config, port).await,
        RuntimeMode::Native => session(NativeProvider, global.mode, config, port).await,
    }
}

// Load exactly one identity per worker. Aggregation validates children and
// signs with the same key even if operator state changes during the session.
struct SessionSigner<P> {
    provider: P,
    key: SecretKey,
}

impl<P: TeeProvider> TeeProvider for SessionSigner<P> {
    fn save_private_key(&self, _: &SecretKey) -> Result<()> {
        anyhow::bail!("serving cannot replace the instance key")
    }

    fn load_private_key(&self) -> Result<SecretKey> {
        Ok(self.key)
    }

    fn load_quote(&self, address: Address) -> Result<Vec<u8>> {
        self.provider.load_quote(address)
    }
}

async fn session<P: TeeProvider>(
    provider: P,
    mode: RuntimeMode,
    config: ServiceConfig,
    port: u16,
) -> Result<()> {
    let key = provider
        .load_private_key()
        .context("initialize SGX signer")?;
    let address = public_key_to_address(&public_key(&key));
    let signer = SessionSigner { provider, key };
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.set_nodelay(true)?;
    announce(&mut stream, mode, &config, &address.into_array()).await?;
    while let Some(request) = receive(&mut stream).await? {
        let reply = dispatch(&signer, &config, request.op, request.body)?;
        respond(&mut stream, request.op, request.id, &reply).await?;
    }
    Ok(())
}

pub(super) fn dispatch<P: TeeProvider>(
    signer: &P,
    config: &ServiceConfig,
    op: Operation,
    body: Vec<u8>,
) -> Result<Reply> {
    ensure!(body.len() <= op.max_bytes(), "oversized worker request");
    let id = config.instance_id;
    let result = match op {
        Operation::Shasta => decode(&body).and_then(|packet| prove_request(signer, id, packet)),
        Operation::Aggregate => {
            decode(&body).and_then(|packet| aggregate_request(signer, id, &packet))
        }
        Operation::Etna if config.fork.eq_ignore_ascii_case("etna") => decode_etna(body)
            .and_then(|packet| prove_etna_request(signer, id, config.etna_max_blocks, &packet)),
        Operation::Etna => Err(RequestFailure::invalid_request("Etna is disabled")),
    };
    let (status, response): (u16, Raiko2ProofResponse) =
        result.map_or_else(RequestFailure::into_response, |response| (200, response));
    Ok(Reply {
        status,
        body: serde_json::to_vec(&response)?,
    })
}

// Bound collection cardinality before serde allocates typed vectors. For valid
// JSON each nonempty collection contributes an opening delimiter for its first
// entry and one comma for each remaining entry. This conservative upper bound
// also charges empty containers and punctuation in strings.
const COLLECTION_BUDGET: usize = 8 * 1024 * 1024;

fn check_collection_budget(body: &[u8]) -> Result<(), RequestFailure> {
    if body.len() > COLLECTION_BUDGET
        && body
            .iter()
            .filter(|&&byte| matches!(byte, b'[' | b'{' | b','))
            .count()
            > COLLECTION_BUDGET
    {
        return Err(RequestFailure {
            status: 413,
            code: "RESOURCE_LIMIT",
            message: "Request exceeds the worker collection budget".into(),
        });
    }
    Ok(())
}

fn decode_etna(body: Vec<u8>) -> Result<Raiko2EtnaRequest, RequestFailure> {
    // Charge only the JSON metadata. Raw frames may contain any punctuation.
    let invalid = |_| RequestFailure::invalid_request("Invalid Etna request packet");
    let metadata = Raiko2EtnaRequest::metadata(&body).map_err(invalid)?;
    check_collection_budget(metadata)?;
    Raiko2EtnaRequest::decode_owned(body).map_err(invalid)
}

fn decode<'a, T: serde::Deserialize<'a>>(body: &'a [u8]) -> Result<T, RequestFailure> {
    check_collection_budget(body)?;
    // Avoid reflecting input fragments in errors. from_slice also checks trailing data.
    serde_json::from_slice(body).map_err(|error| {
        RequestFailure::invalid_json(format!(
            "Invalid request at line {} column {}",
            error.line(),
            error.column()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::etna::independent_tests::{NoSignProvider, request};
    use std::sync::atomic::Ordering;

    #[test]
    fn etna_budget_matches_guest_wire_limit() {
        assert_eq!(
            Operation::Etna.max_bytes(),
            raiko2_remote_protocol::RAIKO2_ETNA_MAX_REQUEST_BYTES
        );
    }

    #[test]
    fn large_diagnostics_do_not_break_the_worker_session() {
        let (status, reply) = RequestFailure::invalid_request("雪".repeat(500_000)).into_response();
        assert_eq!(status, 400);
        assert!(reply.error.unwrap().message.len() <= 4096);
    }

    #[test]
    fn compact_collections_are_bounded_before_typed_decoding() {
        let signer = NoSignProvider::default();
        let config = ServiceConfig::default();
        let mut packet = br#"{"schema":"raiko2-shasta-request-v1","payload":{"guest_input":{"proposal_state_nodes":["#.to_vec();
        packet.extend(b"[],".repeat(COLLECTION_BUDGET / 2));
        packet.extend_from_slice(b"[]]}}}");
        assert!(packet.len() < Operation::Shasta.max_bytes());
        let reply = dispatch(&signer, &config, Operation::Shasta, packet).unwrap();
        assert_eq!(reply.status, 413);
        assert!(
            String::from_utf8(reply.body)
                .unwrap()
                .contains("RESOURCE_LIMIT")
        );
        assert_eq!(signer.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn etna_collection_budget_applies_to_metadata_before_decoding() {
        let signer = NoSignProvider::default();
        let config = ServiceConfig {
            fork: "etna".into(),
            ..ServiceConfig::default()
        };
        let mut request = request();
        request.payload.data_source.tx_data_from_blob = vec![vec![0; COLLECTION_BUDGET].into()];
        let packet = request.encode().unwrap();
        let result = dispatch(&signer, &config, Operation::Etna, packet).unwrap();
        let reply: Raiko2ProofResponse = serde_json::from_slice(&result.body).unwrap();
        assert_eq!(result.status, 413);
        assert_eq!(reply.error.unwrap().code, "RESOURCE_LIMIT");
        assert_eq!(signer.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn raw_frames_do_not_consume_the_json_collection_budget() {
        let mut request = request();
        request
            .payload
            .executions
            .push(raiko2_remote_protocol::Raiko2EtnaExecutionWitness {
                witness: raiko2_primitives::ExecutionWitness {
                    state_indices: vec![0],
                    ..Default::default()
                },
                code_indices: vec![0],
            });
        let frame = alloy_primitives::Bytes::from(vec![b','; COLLECTION_BUDGET + 1]);
        request.payload.shared_state_nodes = vec![raiko2_primitives::WitnessStateNode::from_bytes(
            frame.clone(),
        )];
        request.payload.shared_codes = vec![frame];
        let packet = request.encode().unwrap();
        assert!(decode_etna(packet).is_ok());
    }

    #[test]
    fn blocks_and_blobs_must_be_number_arrays() {
        let numbers = serde_json::json!([[65, 66]]);
        let string = serde_json::json!(["AB"]);

        let mut shasta = raiko2_remote_protocol::Raiko2ShastaRequest {
            schema: raiko2_remote_protocol::RAIKO2_SHASTA_REQUEST_SCHEMA.into(),
            ..Default::default()
        };
        let taiko = &mut shasta.payload.guest_input.taiko;
        taiko.data_sources.resize_with(1, Default::default);
        let mut shasta = serde_json::to_value(shasta).unwrap();
        for (blobs, code) in [(&numbers, "INVALID_REQUEST"), (&string, "INVALID_JSON")] {
            shasta["payload"]["guest_input"]["taiko"]["data_sources"][0]["tx_data_from_blob"] =
                blobs.clone();
            let result = dispatch(
                &NoSignProvider::default(),
                &ServiceConfig::default(),
                Operation::Shasta,
                serde_json::to_vec(&shasta).unwrap(),
            )
            .unwrap();
            let reply: Raiko2ProofResponse = serde_json::from_slice(&result.body).unwrap();
            assert_eq!(reply.error.unwrap().code, code);
        }

        let packet = request().encode().unwrap();
        let metadata = Raiko2EtnaRequest::metadata(&packet).unwrap();
        let frames = &packet[8 + metadata.len()..];
        for field in [
            "/payload/input/consensus/original_blocks",
            "/payload/data_source/tx_data_from_blob",
        ] {
            for (values, accepted) in [(&numbers, true), (&string, false)] {
                let mut metadata: serde_json::Value = serde_json::from_slice(metadata).unwrap();
                *metadata.pointer_mut(field).unwrap() = values.clone();
                let metadata = serde_json::to_vec(&metadata).unwrap();
                let length = u32::try_from(metadata.len()).unwrap().to_le_bytes();
                let packet = [&packet[..4], &length, &metadata, frames].concat();
                assert_eq!(decode_etna(packet).is_ok(), accepted, "{field}");
            }
        }
    }

    #[test]
    fn invalid_payloads_are_job_errors_and_do_not_sign() {
        let signer = NoSignProvider::default();
        let config = ServiceConfig::default();
        for op in [Operation::Etna, Operation::Shasta, Operation::Aggregate] {
            let result = dispatch(&signer, &config, op, b"{}".to_vec()).unwrap();
            let reply: Raiko2ProofResponse = serde_json::from_slice(&result.body).unwrap();
            assert_eq!(result.status, 400);
            let error = reply.error.unwrap();
            if op == Operation::Etna {
                assert_eq!(error.message, "Etna is disabled");
            } else {
                assert_eq!(error.code, "INVALID_JSON");
            }
        }
        let config = ServiceConfig {
            fork: "etna".into(),
            ..config
        };
        let packet = request().encode().unwrap();
        let mut trailing = packet.clone();
        trailing.push(0);
        let metadata = Raiko2EtnaRequest::metadata(&packet).unwrap();
        for body in [metadata, &packet[..packet.len() - 1], &trailing] {
            let result = dispatch(&signer, &config, Operation::Etna, body.to_vec()).unwrap();
            let reply: Raiko2ProofResponse = serde_json::from_slice(&result.body).unwrap();
            assert_eq!(result.status, 400);
            let error = reply.error.unwrap();
            assert_eq!(error.code, "INVALID_REQUEST");
            assert_eq!(error.message, "Invalid Etna request packet");
            assert!(reply.result.is_none());
        }
        assert_eq!(signer.0.load(Ordering::SeqCst), 0);
    }
}
