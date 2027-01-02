//! Remote SGX transport for the Etna range statement.

use std::{str::FromStr, time::Duration};

use alloy_primitives::{Address, B256, Bytes, Signature, U256, aliases::U48};
use raiko2_primitives::{Proof, RaikoError, RaikoResult};
use raiko2_protocol_shasta::libhash::hash_public_input;
use reqwest::{Response, StatusCode, header::ALLOW};
use serde_json::{Map, Value, json};

use super::{Gaiko2Prover, HEALTH_PROBE_TIMEOUT, RequestTransport, SGX_LABEL, gaiko2_metadata};
use crate::remote_prover::protocol::{
    RAIKO2_ETNA_REQUEST_SCHEMA, RAIKO2_PROOF_RESPONSE_SCHEMA, Raiko2EtnaRequest,
    Raiko2ProofResponse, Raiko2ProofResult, Raiko2ProofStatus,
};

const ETNA_PROVE_PATH: &str = "/prove/etna";
const ETNA_CAPABILITY_BODY_LIMIT: usize = 4096;
const SGX_SUBPROOF_BYTES: usize = 89;

/// Checked wire bytes bound to the response domain used by the Etna SGX sender.
pub struct EncodedEtnaRequest {
    body: Bytes,
    chain_id: u64,
    landing_digest: B256,
    verifier_address: Address,
}

#[cfg(feature = "test-utils")]
impl EncodedEtnaRequest {
    pub(crate) const fn empty() -> Self {
        Self {
            body: Bytes::new(),
            chain_id: 0,
            landing_digest: B256::ZERO,
            verifier_address: Address::ZERO,
        }
    }
}

impl Gaiko2Prover {
    /// Checks whether the configured SGX backend exposes the existing Etna proving route.
    ///
    /// The bodyless GET only inspects the method fallback or the admission gate.
    /// # Errors
    /// Returns an error if the backend is unavailable or the response does not establish
    /// Etna capability.
    pub async fn etna_capability_check(&self) -> RaikoResult<()> {
        if self.label != SGX_LABEL {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna readiness requires the SGX provider".to_string(),
            ));
        }
        let request = self
            .client
            .get(self.etna_prove_url()?)
            .timeout(HEALTH_PROBE_TIMEOUT)
            .build()
            .map_err(etna_capability_transport_error)?;
        // Reqwest extracts URL credentials into Authorization while building the request.
        let url = request.url().clone();
        let response = self
            .client
            .execute(request)
            .await
            .map_err(etna_capability_transport_error)?;
        let status = response.status();
        if response.url() != &url {
            return Err(RaikoError::Guest(
                "Etna SGX capability probe was redirected".to_string(),
            ));
        }
        if status == StatusCode::METHOD_NOT_ALLOWED
            && response
                .headers()
                .get_all(ALLOW)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .any(|method| method.trim() == "POST")
        {
            return Ok(());
        }
        if status == StatusCode::SERVICE_UNAVAILABLE && is_etna_busy(response).await? {
            return Ok(());
        }
        Err(RaikoError::Guest(format!(
            "Etna SGX capability probe returned unexpected HTTP {status}"
        )))
    }

    fn etna_prove_url(&self) -> RaikoResult<url::Url> {
        self.prove_url.join(ETNA_PROVE_PATH).map_err(|err| {
            RaikoError::InvalidRequestConfig(format!("invalid Etna prove URL: {err}"))
        })
    }

    /// Submit a complete Etna range request to the configured SGX prover.
    ///
    /// Checks the response's proof format and signature domain. The on-chain verifier
    /// authenticates the registered signer and signature.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid request, transport failure, or invalid proof response.
    pub async fn prove_etna_request(
        &self,
        request: &Raiko2EtnaRequest,
        max_blocks: usize,
    ) -> RaikoResult<Proof> {
        let input = self.encode_etna_request(request, max_blocks)?;
        self.prove_encoded_etna_request(input).await
    }

    pub(crate) fn encode_etna_request(
        &self,
        request: &Raiko2EtnaRequest,
        max_blocks: usize,
    ) -> RaikoResult<EncodedEtnaRequest> {
        if self.label != SGX_LABEL {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna proving requires the SGX provider".to_string(),
            ));
        }
        let chain_id = validate_etna_request(request, max_blocks)?;
        let body = request.encode().map_err(|err| {
            crate::remote_prover::etna_encoding_error(&err, RaikoError::InvalidRequestConfig)
        })?;
        Ok(EncodedEtnaRequest {
            body: Bytes::from(body),
            chain_id,
            landing_digest: request.payload.expected_statement_hash,
            verifier_address: request.payload.verifier_address,
        })
    }

    pub(crate) async fn prove_encoded_etna_request(
        &self,
        input: EncodedEtnaRequest,
    ) -> RaikoResult<Proof> {
        let deadline = tokio::time::Instant::now() + self.etna_timeout;
        let _slot = tokio::time::timeout_at(deadline, self.etna_submit.lock())
            .await
            .map_err(|_| {
                RaikoError::Guest(
                    "Etna SGX submit deadline elapsed waiting for the backend slot".to_owned(),
                )
            })?;
        let url = self.etna_prove_url()?;
        let mut delay = Duration::from_millis(250);
        // Keep the bytes and the slot for this stage. Retrying at the range-worker level would
        // repeat the witness reads, full native validation and packet encoding.
        loop {
            let result =
                tokio::time::timeout_at(deadline, self.submit_etna_once(url.clone(), &input))
                    .await
                    .map_err(|_| {
                        RaikoError::Guest(
                            "Etna SGX submit deadline elapsed awaiting the backend".to_owned(),
                        )
                    })?;
            if let Err(RaikoError::RPC(error)) = result {
                tokio::time::timeout_at(deadline, tokio::time::sleep(delay))
                    .await
                    .map_err(|_| {
                        RaikoError::Guest(format!(
                            "Etna SGX submit deadline elapsed after: {error}"
                        ))
                    })?;
                delay = delay.saturating_mul(2).min(Duration::from_secs(2));
            } else {
                return result;
            }
        }
    }

    async fn submit_etna_once(
        &self,
        url: url::Url,
        input: &EncodedEtnaRequest,
    ) -> RaikoResult<Proof> {
        let (envelope, result) = self
            .post_request_with_transport(url, input.body.0.clone(), RequestTransport::Etna)
            .await?;
        let instance = validate_etna_sgx_proof(&result)?;

        let input_hash = B256::from_str(&result.input)
            .map_err(|err| RaikoError::Guest(format!("invalid Etna SGX input hash: {err}")))?;
        let expected_input = hash_public_input(
            input.landing_digest,
            input.chain_id,
            input.verifier_address,
            instance,
        );
        if input_hash != expected_input {
            return Err(RaikoError::Guest(format!(
                "Etna SGX input mismatch: expected {expected_input:#x}, got {input_hash:#x}"
            )));
        }

        let mut metadata = gaiko2_metadata(&envelope.schema, &result);
        metadata["landing_digest"] = json!(input.landing_digest);
        let extra_data = Map::from_iter([(SGX_LABEL.to_string(), metadata)]);
        Ok(Proof {
            proof: result.proof,
            input: Some(input_hash),
            quote: result.quote,
            extra_data: Some(Value::Object(extra_data)),
            ..Default::default()
        })
    }
}

fn etna_capability_transport_error(err: reqwest::Error) -> RaikoError {
    RaikoError::Guest(format!(
        "Etna SGX capability probe failed: {}",
        super::transport_detail(err)
    ))
}

async fn is_etna_busy(mut response: Response) -> RaikoResult<bool> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(etna_capability_transport_error)?
    {
        if chunk.len() > ETNA_CAPABILITY_BODY_LIMIT - body.len() {
            return Ok(false);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(
        serde_json::from_slice::<Raiko2ProofResponse>(&body).is_ok_and(|envelope| {
            envelope.schema == RAIKO2_PROOF_RESPONSE_SCHEMA
                && envelope.status == Raiko2ProofStatus::Error
                && envelope.result.is_none()
                && envelope
                    .error
                    .is_some_and(|error| error.code == "PROVER_BUSY")
        }),
    )
}

fn validate_etna_request(request: &Raiko2EtnaRequest, max_blocks: usize) -> RaikoResult<u64> {
    if request.schema != RAIKO2_ETNA_REQUEST_SCHEMA {
        return Err(RaikoError::InvalidRequestConfig(
            "unsupported Etna request schema".to_string(),
        ));
    }
    let payload = &request.payload;
    let range = &payload.input.range;
    let statement = &range.statement;
    let chain_id = u64::try_from(statement.l2_chain_id).map_err(|_| {
        RaikoError::InvalidRequestConfig("Etna L2 chain ID exceeds uint64".to_string())
    })?;
    let last = statement.input.last_height;
    let block_count = last
        .checked_sub(statement.input.parent_height)
        .filter(|count| !count.is_zero() && last <= U256::from(U48::MAX))
        .ok_or_else(|| {
            RaikoError::InvalidRequestConfig("invalid Etna landing statement height range".into())
        })?;
    if block_count > U256::from(max_blocks) {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna range exceeds configured block budget".to_string(),
        ));
    }
    if block_count != U256::from(range.blocks.len()) {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna supplied block count differs from the requested range".to_string(),
        ));
    }
    if payload.executions.len() != range.blocks.len() {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna execution witness count differs from the requested range".to_string(),
        ));
    }
    if payload.verifier_address.is_zero() || payload.expected_statement_hash.is_zero() {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna verifier address and expected landing digest must be nonzero".to_string(),
        ));
    }
    let digest = statement
        .as_statement()
        .try_digest()
        .map_err(|err| RaikoError::InvalidRequestConfig(err.to_string()))?;
    if digest != payload.expected_statement_hash {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna expected landing digest differs from the requested statement".to_string(),
        ));
    }
    Ok(chain_id)
}

fn validate_etna_sgx_proof(result: &Raiko2ProofResult) -> RaikoResult<Address> {
    let instance = result.instance_address.as_deref().ok_or_else(|| {
        RaikoError::Guest("Etna SGX response missing instance_address".to_string())
    })?;
    let instance = Address::from_str(instance)
        .map_err(|err| RaikoError::Guest(format!("invalid Etna SGX instance_address: {err}")))?;
    if instance.is_zero() {
        return Err(RaikoError::Guest(
            "Etna SGX response has zero instance_address".to_string(),
        ));
    }

    let proof_hex = result
        .proof
        .as_deref()
        .ok_or_else(|| RaikoError::Guest("Etna SGX response missing proof".to_string()))?;
    let proof_hex = proof_hex.strip_prefix("0x").unwrap_or(proof_hex);
    let mut proof = [0u8; SGX_SUBPROOF_BYTES];
    if proof_hex.len() != proof.len() * 2 {
        return Err(RaikoError::Guest(format!(
            "Etna SGX subproof must be exactly {SGX_SUBPROOF_BYTES} bytes"
        )));
    }
    hex::decode_to_slice(proof_hex, &mut proof)
        .map_err(|err| RaikoError::Guest(format!("invalid Etna SGX proof hex: {err}")))?;

    // The runtime emits the big-endian u32 instance ID, address, and 65-byte signature.
    let (embedded_instance, signature_bytes) =
        proof[size_of::<u32>()..].split_at(Address::len_bytes());
    if embedded_instance != instance.as_slice() {
        return Err(RaikoError::Guest(
            "Etna SGX proof instance address mismatch".to_string(),
        ));
    }
    if !matches!(signature_bytes.last(), Some(27 | 28)) {
        return Err(RaikoError::Guest(
            "Etna SGX proof has invalid signature recovery ID".to_string(),
        ));
    }
    let signature = Signature::from_raw(signature_bytes)
        .map_err(|err| RaikoError::Guest(format!("invalid Etna SGX signature: {err}")))?
        .to_k256()
        .map_err(|err| RaikoError::Guest(format!("invalid Etna SGX signature: {err}")))?;
    if signature.normalize_s().is_some() {
        return Err(RaikoError::Guest(
            "Etna SGX proof has a non-canonical signature".to_string(),
        ));
    }
    Ok(instance)
}

#[cfg(test)]
mod independent_tests;

#[cfg(test)]
mod tests {
    use super::{Duration, ETNA_CAPABILITY_BODY_LIMIT, ETNA_PROVE_PATH};
    use alloy_consensus::Header;
    use alloy_primitives::{Address, B256, U256, keccak256};
    use alloy_signer::SignerSync;
    use alloy_signer_local::PrivateKeySigner;
    use httpmock::{
        Method::{GET, POST},
        Mock, MockServer,
        prelude::HttpMockRequest,
    };
    use raiko2_primitives::{ExecutionWitness, ProofType, RaikoError};
    use serde_json::{Value, json};

    use super::{Gaiko2Prover, Raiko2EtnaRequest};
    use crate::{
        gaiko2::{Gaiko2Config, Gaiko2TlsConfig},
        remote_prover::protocol::{RAIKO2_ETNA_REQUEST_SCHEMA, RAIKO2_PROOF_RESPONSE_SCHEMA},
    };

    const L2_CHAIN: u64 = 167_001;

    // A minimal transport fixture. Execution and consensus admission belong to the SGX service.
    fn request() -> Raiko2EtnaRequest {
        let blocks = (42..=43)
            .map(|height| {
                let execution_header = Header {
                    number: height,
                    ..Default::default()
                };
                json!({
                    "comet_header": {
                        "version": {"block": "11", "app": "1"},
                        "chain_id": "etna-test",
                        "height": height.to_string(),
                        "time": "2026-01-01T00:00:00Z",
                        "last_block_id": null,
                        "last_commit_hash": "",
                        "data_hash": "",
                        "validators_hash": "11".repeat(32),
                        "next_validators_hash": "22".repeat(32),
                        "consensus_hash": "33".repeat(32),
                        "app_hash": "44".repeat(32),
                        "last_results_hash": "",
                        "evidence_hash": "",
                        "proposer_address": "55".repeat(20)
                    },
                    "execution_header": execution_header
                })
            })
            .collect::<Vec<_>>();
        let witness = ExecutionWitness::default();
        let mut request = serde_json::from_value(json!({
            "schema": RAIKO2_ETNA_REQUEST_SCHEMA,
            "payload": {
                "input": {
                    "range": {
                        "blocks": blocks,
                        "parent_execution_header": Header { number: 41, ..Default::default() },
                        "l1_history": {"reference_header": [], "anchors": []},
                        "statement": {
                            "l1_chain_id": U256::from(1),
                            "l2_chain_id": U256::from(L2_CHAIN),
                            "inbox": Address::repeat_byte(0x11),
                            "generation": U256::ZERO,
                            "parent_hash": B256::repeat_byte(1),
                            "parent_comet_hash": B256::repeat_byte(2),
                            "config_hash": B256::repeat_byte(3),
                            "l1_reference_block_hash": B256::repeat_byte(4),
                            "blob_hashes": [B256::repeat_byte(5)],
                            "cut_leaves": [B256::repeat_byte(6)],
                            "input": {
                                "parent_height": U256::from(41),
                                "last_height": U256::from(43),
                                "last_block_hash": B256::repeat_byte(7),
                                "last_comet_hash": B256::repeat_byte(8),
                                "last_state_root": B256::repeat_byte(9),
                                "l1_reference_block_number": U256::from(18)
                            }
                        }
                    },
                    "consensus": {
                        "original_blocks": [[1, 2], [3, 4]],
                        "required_commits": [[5, 6]],
                        "origin_fallback_keys": ["0x0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"],
                        "reference_state": witness,
                        "anchors": [],
                        "parent": null
                    }
                },
                "data_source": {
                    "tx_data_from_calldata": [],
                    "tx_data_from_blob": [[7, 8]],
                    "blob_commitments": [],
                    "blob_proofs": [],
                    "is_forced_inclusion": false
                },
                "executions": [{"witness": witness, "code_indices":[0]}, {"witness": witness, "code_indices":[]}],
                "ancestor_headers": [],
                "staking": Address::repeat_byte(0x22),
                "unsettled_limit": 128,
                "verifier_address": Address::repeat_byte(0x33),
                "expected_statement_hash": B256::ZERO
            }
        }))
        .expect("Etna transport fixture");
        apply_digest(&mut request);
        request.payload.shared_codes = vec![vec![0x60, 0xff, 0x00].into()];
        request
    }

    fn apply_digest(request: &mut Raiko2EtnaRequest) {
        request.payload.expected_statement_hash = request
            .payload
            .input
            .range
            .statement
            .as_statement()
            .try_digest()
            .unwrap();
    }

    fn signature_input(digest: B256, chain: u64, verifier: Address, instance: Address) -> B256 {
        let mut words = [0u8; 160];
        words[..12].copy_from_slice(b"VERIFY_PROOF");
        words[56..64].copy_from_slice(&chain.to_be_bytes());
        words[76..96].copy_from_slice(verifier.as_slice());
        words[96..128].copy_from_slice(digest.as_slice());
        words[140..].copy_from_slice(instance.as_slice());
        keccak256(words)
    }

    fn ok_response(request: &Raiko2EtnaRequest) -> Value {
        let signer = PrivateKeySigner::random();
        let instance = signer.address();
        let input = signature_input(
            request.payload.expected_statement_hash,
            L2_CHAIN,
            request.payload.verifier_address,
            instance,
        );
        let signature = signer.sign_hash_sync(&input).unwrap();
        let mut raw = Vec::from(42u32.to_be_bytes());
        raw.extend_from_slice(instance.as_slice());
        raw.extend_from_slice(&signature.as_bytes());
        json!({
            "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
            "status": "ok",
            "result": {
                "proof": format!("0x{}", hex::encode(raw)),
                "quote": "0x1234",
                "public_key": format!(
                    "0x{}",
                    hex::encode(signer.credential().verifying_key().to_encoded_point(false))
                ),
                "instance_address": instance,
                "input": input
            }
        })
    }

    fn prover(server: &MockServer, proof_type: ProofType) -> Gaiko2Prover {
        Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: server.url("/configured/nested/path?unused=1#fragment"),
                timeout_ms: 5_000,
                tls: Gaiko2TlsConfig::default(),
            },
            proof_type,
        )
        .unwrap()
    }

    // httpmock's string matcher cannot compare a non-UTF-8 bytecode section.
    fn matches_etna_packet(http: &HttpMockRequest) -> bool {
        http.body.as_deref() == Some(request().encode().unwrap().as_slice())
    }

    fn mock_etna(server: &MockServer, status: u16, body: Value) -> Mock<'_> {
        server.mock(|when, then| {
            when.method(POST)
                .path(ETNA_PROVE_PATH)
                .header("content-type", "application/octet-stream")
                .matches(matches_etna_packet);
            then.status(status).json_body(body);
        })
    }

    #[tokio::test]
    async fn posts_complete_etna_request_and_preserves_signed_input_separately_from_landing_digest()
    {
        let server = MockServer::start();
        let request = request();
        let response = ok_response(&request);
        let mock = mock_etna(&server, 200, response.clone());

        let proof = prover(&server, ProofType::Sgx)
            .prove_etna_request(&request, 2)
            .await
            .expect("remote Etna proof");
        mock.assert();
        assert_eq!(proof.proof.as_deref(), response["result"]["proof"].as_str());
        assert_eq!(proof.quote.as_deref(), Some("0x1234"));
        assert_eq!(
            proof.input,
            Some(serde_json::from_value(response["result"]["input"].clone()).unwrap())
        );
        let extra = proof.extra_data.unwrap();
        assert_eq!(
            extra,
            json!({
                "sgx": {
                    "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
                    "public_key": response["result"]["public_key"],
                    "instance_address": response["result"]["instance_address"],
                    "landing_digest": request.payload.expected_statement_hash
                }
            })
        );
        assert_ne!(proof.input, Some(request.payload.expected_statement_hash));
    }

    #[tokio::test]
    async fn rejects_sgxgeth_without_contacting_prover() {
        let server = MockServer::start();
        let request = request();
        let post = server.mock(|when, then| {
            when.method(POST);
            then.status(500);
        });
        let error = prover(&server, ProofType::SgxGeth)
            .prove_etna_request(&request, 2)
            .await
            .unwrap_err();
        assert!(
            matches!(error, RaikoError::InvalidRequestConfig(_)),
            "{error}"
        );
        post.assert_hits(0);
    }

    #[tokio::test]
    async fn rejects_invalid_etna_requests_before_posting() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let post = server.mock(|when, then| {
            when.method(POST);
            then.status(500);
        });
        for (case, expected) in [
            ("schema", "schema"),
            ("obsolete", "schema"),
            ("v2", "schema"),
            ("v3", "schema"),
            ("v4", "schema"),
            ("v5", "schema"),
            ("v6", "schema"),
            ("previous", "schema"),
            ("wide chain", "chain ID"),
            ("zero verifier", "verifier"),
            ("zero digest", "digest"),
            ("other digest", "digest"),
            ("short block list", "block count"),
            ("no blocks", "block count"),
            ("short execution list", "execution"),
            ("empty range", "height range"),
            ("reversed range", "height range"),
            ("overflowing height", "height range"),
            ("wrong cut count", "leaf"),
            ("over budget", "block budget"),
            ("zero budget", "block budget"),
        ] {
            let mut request = request();
            let range = &mut request.payload.input.range;
            let max_blocks = match case {
                "over budget" => 1,
                "zero budget" => 0,
                _ => 2,
            };
            match case {
                "schema" => request.schema = "raiko2-shasta-request-v1".to_owned(),
                "obsolete" => request.schema = "raiko2-etna-request-v1".to_owned(),
                "v2" => request.schema = "raiko2-etna-request-v2".to_owned(),
                "v3" => request.schema = "raiko2-etna-request-v3".to_owned(),
                "v4" => request.schema = "raiko2-etna-request-v4".to_owned(),
                "v5" => request.schema = "raiko2-etna-request-v5".to_owned(),
                "v6" => request.schema = "raiko2-etna-request-v6".to_owned(),
                "previous" => request.schema = "raiko2-etna-request-v8".to_owned(),
                "wide chain" => {
                    range.statement.l2_chain_id = U256::from(u64::MAX) + U256::ONE;
                    apply_digest(&mut request);
                }
                "zero verifier" => request.payload.verifier_address = Address::ZERO,
                "zero digest" => request.payload.expected_statement_hash = B256::ZERO,
                "other digest" => request.payload.expected_statement_hash = B256::repeat_byte(0xff),
                "short block list" => {
                    range.blocks.pop();
                }
                "no blocks" => range.blocks.clear(),
                "short execution list" => {
                    request.payload.executions.pop();
                }
                "empty range" => range.statement.input.last_height = U256::from(41),
                "reversed range" => range.statement.input.last_height = U256::from(40),
                "overflowing height" => {
                    range.statement.input.last_height = U256::from(1u64 << 48);
                }
                "wrong cut count" => range.statement.cut_leaves.clear(),
                "over budget" | "zero budget" => {}
                _ => unreachable!(),
            }
            let error = prover
                .prove_etna_request(&request, max_blocks)
                .await
                .unwrap_err();
            assert!(
                matches!(error, RaikoError::InvalidRequestConfig(_)),
                "{case}: {error}"
            );
            assert!(error.to_string().contains(expected), "{case}: {error}");
        }
        post.assert_hits(0);
    }

    #[tokio::test]
    async fn rejects_request_larger_than_etna_body_cap_before_posting() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let post = server.mock(|when, then| {
            when.method(POST);
            then.status(500);
        });
        let mut request = request();
        // Each 255 in a JSON array occupies four bytes including its separator.
        request.payload.data_source.tx_data_from_blob = vec![vec![255; 16 * 1024 * 1024].into()];
        let error = prover.prove_etna_request(&request, 2).await.unwrap_err();
        assert!(matches!(error, RaikoError::EtnaResourceLimit(_)), "{error}");
        assert!(error.to_string().contains("64 MiB"), "{error}");
        post.assert_hits(0);
    }

    #[tokio::test]
    async fn etna_raw_frame_capacity_is_distinct_from_an_invalid_code_pool() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let mut request = request();
        request.payload.shared_codes =
            vec![vec![0u8; crate::remote_prover::RAIKO2_ETNA_MAX_REQUEST_BYTES].into()];
        let measured = request.encoded_len().unwrap_err();
        assert!(matches!(
            crate::remote_prover::etna_encoding_error(&measured, RaikoError::Preflight),
            RaikoError::EtnaResourceLimit(_)
        ));
        assert!(matches!(
            prover.encode_etna_request(&request, 2),
            Err(RaikoError::EtnaResourceLimit(_))
        ));
        request.payload.shared_codes.clear();
        let measured = request.encoded_len().unwrap_err();
        assert!(matches!(
            crate::remote_prover::etna_encoding_error(&measured, RaikoError::Preflight),
            RaikoError::Preflight(_)
        ));
        assert!(matches!(
            prover.encode_etna_request(&request, 2),
            Err(RaikoError::InvalidRequestConfig(_))
        ));
    }

    #[tokio::test]
    async fn only_an_explicit_worker_resource_refusal_is_capacity() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let input = prover.encode_etna_request(&request, 2).unwrap();
        let url = prover.etna_prove_url().unwrap();
        for (status, code, capacity) in [
            (400, "RESOURCE_LIMIT", false),
            (413, "INVALID_REQUEST", false),
            (503, "RESOURCE_LIMIT", false),
            (413, "RESOURCE_LIMIT", true),
        ] {
            let response = json!({
                "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
                "status": "error",
                "error": { "code": code, "message": "RESOURCE_LIMIT" }
            });
            let mut post = mock_etna(&server, status, response);
            let err = prover
                .submit_etna_once(url.clone(), &input)
                .await
                .unwrap_err();
            assert_eq!(matches!(err, RaikoError::RPC(_)), status == 503);
            assert_eq!(
                matches!(err, RaikoError::EtnaResourceLimit(_)),
                capacity,
                "{err}"
            );
            post.assert_hits(1);
            post.delete();
        }
        // The same error on a Shasta request must stay a generic guest failure.
        let post = server.mock(|when, then| {
            when.method(POST).path("/prove/shasta");
            then.status(413).json_body(json!({
                "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
                "status": "error",
                "error": { "code": "RESOURCE_LIMIT", "message": "capacity" }
            }));
        });
        let error = prover
            .post_request(prover.prove_url.clone(), Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(error, RaikoError::Guest(_)));
        post.assert_hits(1);
    }

    #[tokio::test]
    async fn rejects_input_from_a_different_etna_signature_domain() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let digest = request.payload.expected_statement_hash;
        let verifier = request.payload.verifier_address;
        let response = ok_response(&request);
        let instance =
            serde_json::from_value(response["result"]["instance_address"].clone()).unwrap();
        for input in [
            digest,
            signature_input(digest, L2_CHAIN + 1, verifier, instance),
            signature_input(digest, L2_CHAIN, Address::repeat_byte(0x44), instance),
            signature_input(digest, L2_CHAIN, verifier, Address::repeat_byte(0x55)),
            signature_input(B256::repeat_byte(0x66), L2_CHAIN, verifier, instance),
        ] {
            let mut response = response.clone();
            response["result"]["input"] = json!(input);
            let mut mock = mock_etna(&server, 200, response);
            let error = prover.prove_etna_request(&request, 2).await.unwrap_err();
            mock.assert();
            assert!(error.to_string().contains("input mismatch"), "{error}");
            mock.delete();
        }
    }

    #[tokio::test]
    async fn rejects_missing_or_malformed_sgx_proof_fields() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let response = ok_response(&request);
        let proof_hex = response["result"]["proof"].as_str().unwrap();
        let proof = hex::decode(proof_hex.strip_prefix("0x").unwrap()).unwrap();
        let mut invalid_recovery = proof.clone();
        invalid_recovery[88] = 0;
        let mut zero_r = proof;
        zero_r[24..56].fill(0);

        for (field, value, expected) in [
            ("proof", Value::Null, "missing proof"),
            ("proof", json!(""), "89 bytes"),
            ("proof", json!("0x1234"), "89 bytes"),
            (
                "proof",
                json!(format!("0x{}", "gg".repeat(89))),
                "proof hex",
            ),
            (
                "proof",
                json!(format!("0x{}", hex::encode(invalid_recovery))),
                "recovery",
            ),
            (
                "proof",
                json!(format!("0x{}", hex::encode(zero_r))),
                "signature",
            ),
            ("instance_address", Value::Null, "missing instance_address"),
            ("instance_address", json!("0xGG"), "instance_address"),
            ("instance_address", json!(Address::ZERO), "instance_address"),
            ("input", json!("0xGG"), "input hash"),
        ] {
            let mut response = response.clone();
            response["result"][field] = value;
            let mut mock = mock_etna(&server, 200, response);
            let error = prover.prove_etna_request(&request, 2).await.unwrap_err();
            mock.assert();
            assert!(error.to_string().contains(expected), "{field}: {error}");
            mock.delete();
        }

        // The hash matches the substituted address, so checking the hash alone misses this.
        let mut response = response;
        let substituted = Address::repeat_byte(0x55);
        response["result"]["instance_address"] = json!(substituted);
        response["result"]["input"] = json!(signature_input(
            request.payload.expected_statement_hash,
            L2_CHAIN,
            request.payload.verifier_address,
            substituted,
        ));
        let mock = mock_etna(&server, 200, response);
        let error = prover.prove_etna_request(&request, 2).await.unwrap_err();
        mock.assert();
        assert!(
            error.to_string().contains("instance address mismatch"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn rejects_wrong_response_schema_and_missing_result() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let mut response = ok_response(&request);
        response["schema"] = json!("other-proof-v1");
        let mut mock = mock_etna(&server, 200, response);
        let error = prover.prove_etna_request(&request, 2).await.unwrap_err();
        mock.assert();
        assert!(error.to_string().contains("response schema"), "{error}");
        mock.delete();

        let mock = mock_etna(
            &server,
            200,
            json!({
                "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
                "status": "ok",
            }),
        );
        let error = prover.prove_etna_request(&request, 2).await.unwrap_err();
        mock.assert();
        assert!(error.to_string().contains("missing result"), "{error}");
    }

    #[tokio::test]
    async fn classifies_busy_and_preserves_remote_error_without_using_shasta_routes() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let fallback = server.mock(|when, then| {
            when.method(POST).path("/prove/shasta");
            then.status(200).json_body(ok_response(&request));
        });
        let response = json!({
            "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
            "status": "error",
            "error": { "code": "PROVER_BUSY", "message": "Etna slot occupied" },
        });
        let input = prover.encode_etna_request(&request, 2).unwrap();
        let url = prover.prove_url.join(ETNA_PROVE_PATH).unwrap();
        for status in [200, 503] {
            let mut etna = mock_etna(&server, status, response.clone());
            let error = prover
                .submit_etna_once(url.clone(), &input)
                .await
                .unwrap_err();
            etna.assert();
            assert_eq!(matches!(error, RaikoError::RPC(_)), status == 503);
            assert!(
                error
                    .to_string()
                    .contains("PROVER_BUSY: Etna slot occupied"),
                "{error}"
            );
            etna.delete();
        }
        fallback.assert_hits(0);
    }

    async fn wait_for_post(mock: &Mock<'_>) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while mock.hits_async().await == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("SGX endpoint received the request");
    }

    #[tokio::test]
    async fn etna_review_retries_busy_inside_one_submission_with_identical_bytes() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let busy = server.mock(|when, then| {
            when.method(POST)
                .path(ETNA_PROVE_PATH)
                .matches(matches_etna_packet);
            then.status(503).body("busy");
        });
        let (proof, ready) = tokio::join!(prover.prove_etna_request(&request, 2), async {
            wait_for_post(&busy).await;
            busy.delete_async().await;
            mock_etna(&server, 200, ok_response(&request))
        },);
        assert!(
            proof.is_ok(),
            "one submission must survive SGX busy: {proof:?}"
        );
        ready.assert_hits(1);
    }

    #[tokio::test]
    async fn etna_followup_capability_requires_post_or_the_canonical_busy_response() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let busy = json!({
            "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
            "status": "error",
            "error": {"code": "PROVER_BUSY", "message": "Etna slot occupied"},
        });
        let mut wrong_schema = busy.clone();
        wrong_schema["schema"] = json!("unknown-v1");
        let mut wrong_status = busy.clone();
        wrong_status["status"] = json!("ok");
        let mut with_result = busy.clone();
        with_result["result"] = ok_response(&request())["result"].clone();
        let mut wrong_code = busy.clone();
        wrong_code["error"]["code"] = json!("UNAVAILABLE");
        let mut oversized = busy.clone();
        oversized["error"]["message"] = json!("x".repeat(ETNA_CAPABILITY_BODY_LIMIT));
        for (status, allow, body, expected) in [
            (405, Some("POST"), String::new(), true),
            (405, Some("OPTIONS, POST"), String::new(), true),
            (405, Some("POSTER"), String::new(), false),
            (405, None, String::new(), false),
            (404, Some("POST"), String::new(), false),
            (503, None, busy.to_string(), true),
            (503, None, "proxy unavailable".to_string(), false),
            (503, None, wrong_schema.to_string(), false),
            (503, None, wrong_status.to_string(), false),
            (503, None, with_result.to_string(), false),
            (503, None, wrong_code.to_string(), false),
            (503, None, oversized.to_string(), false),
        ] {
            let probe = server.mock(|when, then| {
                when.method(GET).path(ETNA_PROVE_PATH);
                let then = then.status(status).body(&body);
                if let Some(allow) = allow {
                    then.header("allow", allow);
                }
            });
            let outcome = prover.etna_capability_check().await;
            assert_eq!(outcome.is_ok(), expected, "{status} {allow:?}: {outcome:?}");
            probe.assert_hits(1);
            probe.delete_async().await;
        }
    }

    #[tokio::test]
    async fn etna_followup_capability_accepts_basic_auth_without_allowing_a_redirect() {
        let server = MockServer::start();
        let mut profile = url::Url::parse(&server.url("")).unwrap();
        profile.set_username("probe-user").unwrap();
        profile.set_password(Some("probe-password")).unwrap();
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: profile.to_string(),
                timeout_ms: 1_000,
                tls: Gaiko2TlsConfig::default(),
            },
            ProofType::Sgx,
        )
        .unwrap();
        let idle = server.mock(|when, then| {
            when.method(GET).path(ETNA_PROVE_PATH).header(
                "authorization",
                "Basic cHJvYmUtdXNlcjpwcm9iZS1wYXNzd29yZA==",
            );
            then.status(405).header("allow", "POST");
        });
        let ready = prover.etna_capability_check().await;
        assert!(ready.is_ok(), "{ready:?}");
        idle.assert_hits(1);
        idle.delete_async().await;

        let redirect = server.mock(|when, then| {
            when.method(GET).path(ETNA_PROVE_PATH);
            then.status(302).header("location", "/another-route");
        });
        let another_route = server.mock(|when, then| {
            when.method(GET).path("/another-route");
            then.status(405).header("allow", "POST");
        });
        let redirected = prover.etna_capability_check().await.unwrap_err();
        assert!(
            redirected.to_string().contains("redirected"),
            "{redirected}"
        );
        redirect.assert_hits(1);
        another_route.assert_hits(1);
    }

    #[tokio::test]
    async fn etna_followup_capability_unavailable_error_omits_the_backend_url() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        // Own the port until the probe finishes, including any reconnect attempts.
        let backend = tokio::spawn(async move {
            loop {
                let (connection, _) = listener.accept().await.unwrap();
                drop(connection);
            }
        });
        let base_url = format!("http://probe-user:probe-password@{address}");
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url,
                timeout_ms: 1_000,
                tls: Gaiko2TlsConfig::default(),
            },
            ProofType::Sgx,
        )
        .unwrap();
        let outcome = prover.etna_capability_check().await;
        backend.abort();
        assert!(backend.await.unwrap_err().is_cancelled());
        let error = outcome.unwrap_err().to_string();
        assert!(error.contains("capability probe failed"), "{error}");
        assert!(!error.contains("probe-user"), "{error}");
        assert!(!error.contains("probe-password"), "{error}");
        assert!(!error.contains(&address.to_string()), "{error}");
    }

    #[tokio::test]
    async fn etna_followup_retries_body_timeout_with_identical_encoded_bytes() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let body_timeout = mock_etna(
            &server,
            408,
            json!({
                "schema": RAIKO2_PROOF_RESPONSE_SCHEMA,
                "status": "error",
                "error": { "code": "BODY_TIMEOUT", "message": "Etna body deadline exceeded" },
            }),
        );
        let (proof, ready) = tokio::join!(prover.prove_etna_request(&request, 2), async {
            wait_for_post(&body_timeout).await;
            body_timeout.delete_async().await;
            mock_etna(&server, 200, ok_response(&request))
        });
        assert!(proof.is_ok(), "Etna must retry upload timeouts: {proof:?}");
        ready.assert_hits(1);
    }

    #[tokio::test]
    async fn etna_followup_non_json_408_retries_until_the_same_deadline() {
        let server = MockServer::start();
        let request = request();
        let etna = server.mock(|when, then| {
            when.method(POST)
                .path(ETNA_PROVE_PATH)
                .matches(matches_etna_packet);
            then.status(408).body("upload timed out");
        });
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: server.url(""),
                timeout_ms: 700,
                tls: Gaiko2TlsConfig::default(),
            },
            ProofType::Sgx,
        )
        .unwrap();
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            prover.prove_etna_request(&request, 2),
        )
        .await
        .expect("bounded upload retries")
        .unwrap_err();
        assert!(
            matches!(&error, RaikoError::Guest(message) if message.contains("submit deadline elapsed")),
            "{error}"
        );
        assert!(etna.hits_async().await >= 2);

        let shasta = server.mock(|when, then| {
            when.method(POST)
                .path("/prove/shasta")
                .body("legacy request");
            then.status(408).body("upload timed out");
        });
        let error = prover
            .post_request(prover.prove_url.clone(), b"legacy request".to_vec())
            .await
            .unwrap_err();
        assert!(matches!(error, RaikoError::Guest(_)));
        shasta.assert_hits(1);
    }

    #[tokio::test]
    async fn etna_review_clones_serialize_submissions_and_cancel_waiters() {
        let server = MockServer::start();
        let prover = prover(&server, ProofType::Sgx);
        let request = request();
        let response = ok_response(&request);
        let slow = server.mock(|when, then| {
            when.method(POST).path("/prove/etna");
            then.status(200)
                .json_body(response)
                .delay(std::time::Duration::from_millis(500));
        });
        let first = tokio::spawn({
            let prover = prover.clone();
            let request = request.clone();
            async move { prover.prove_etna_request(&request, 2).await }
        });
        wait_for_post(&slow).await;
        let waiting = tokio::spawn({
            let prover = prover.clone();
            let request = request.clone();
            async move { prover.prove_etna_request(&request, 2).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            slow.hits_async().await,
            1,
            "waiting clone posted before the slot was available"
        );
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert!(first.await.unwrap().is_ok());
        assert!(prover.prove_etna_request(&request, 2).await.is_ok());
        slow.assert_hits(2);
    }

    #[tokio::test]
    async fn etna_review_queue_wait_uses_the_same_submit_deadline() {
        let server = MockServer::start();
        let request = request();
        let ready = mock_etna(&server, 200, ok_response(&request));
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: server.url(""),
                timeout_ms: 120,
                tls: Gaiko2TlsConfig::default(),
            },
            ProofType::Sgx,
        )
        .unwrap();
        let slot = prover.etna_submit.lock().await;
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            prover.prove_etna_request(&request, 2),
        )
        .await
        .expect("bounded wait")
        .unwrap_err();
        assert!(
            matches!(&error, RaikoError::Guest(message) if message.contains("waiting for the backend slot")),
            "{error}"
        );
        assert_eq!(ready.hits_async().await, 0);
        drop(slot);
        assert!(prover.prove_etna_request(&request, 2).await.is_ok());
        ready.assert_hits(1);
    }

    #[tokio::test]
    async fn etna_review_busy_exhaustion_is_terminal_at_the_prove_stage() {
        let server = MockServer::start();
        let request = request();
        let busy = server.mock(|when, then| {
            when.method(POST).path("/prove/etna");
            then.status(503).body("busy");
        });
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: server.url(""),
                timeout_ms: 700,
                tls: Gaiko2TlsConfig::default(),
            },
            ProofType::Sgx,
        )
        .unwrap();
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            prover.prove_etna_request(&request, 2),
        )
        .await
        .expect("bounded retry")
        .unwrap_err();
        assert!(
            matches!(&error, RaikoError::Guest(message) if message.contains("submit deadline elapsed")),
            "{error}"
        );
        assert!(busy.hits_async().await >= 2);
    }
}
