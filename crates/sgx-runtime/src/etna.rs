//! Etna requests reuse the supplied-block verifier and existing SGX signer.

use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, etna_devnet_config, verify_sgx_range_input_acceptance,
};
use raiko2_remote_protocol::{RAIKO2_ETNA_REQUEST_SCHEMA, Raiko2EtnaRequest, Raiko2ProofResponse};

use crate::{
    protocol::{RequestFailure, proof_result_from_etna_statement},
    tee::TeeProvider,
};

pub(crate) fn prove_etna_request<P: TeeProvider>(
    provider: &P,
    instance_id: u32,
    max_blocks: usize,
    request: &Raiko2EtnaRequest,
) -> Result<Raiko2ProofResponse, RequestFailure> {
    if request.schema != RAIKO2_ETNA_REQUEST_SCHEMA {
        return Err(RequestFailure::invalid_request(
            "unsupported Etna request schema",
        ));
    }
    let payload = &request.payload;
    if max_blocks == 0 || payload.input.range.blocks.len() > max_blocks {
        return Err(RequestFailure::invalid_request(
            "Etna range exceeds configured block budget",
        ));
    }
    let statement = &payload.input.range.statement;
    let chain_id = u64::try_from(statement.l2_chain_id)
        .map_err(|_| RequestFailure::invalid_request("Etna L2 chain ID exceeds uint64"))?;
    if payload.verifier_address.is_zero() || payload.expected_statement_hash.is_zero() {
        return Err(RequestFailure::invalid_request(
            "Etna verifier and statement must be nonzero",
        ));
    }
    // The image selects the execution implementation; the caller cannot replace the chain
    // specification. The devnet profiles have Etna active throughout this range.
    let first = payload
        .input
        .range
        .blocks
        .first()
        .ok_or_else(|| RequestFailure::invalid_request("Etna range must not be empty"))?;
    let config = etna_devnet_config(chain_id, first.execution_header.timestamp)
        .map_err(|err| RequestFailure::invalid_request(err.to_string()))?;
    let policy = EtnaAcceptancePolicy::devnet(
        statement.l1_chain_id,
        chain_id,
        statement.inbox,
        payload.staking,
        payload.unsettled_limit,
        max_blocks,
    );
    let digest = verify_sgx_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        payload.execution_witnesses(),
        &config,
        &policy,
    )
    .map_err(|err| RequestFailure::invalid_request(format!("invalid Etna range: {err:#}")))?;
    if digest != payload.expected_statement_hash {
        return Err(RequestFailure::invalid_request(
            "Etna verified statement differs from client job identity",
        ));
    }
    // The worker holds a session key. Sign and request the quote only after all QC checks pass.
    let result = proof_result_from_etna_statement(
        provider,
        instance_id,
        digest,
        payload.verifier_address,
        chain_id,
    )
    .map_err(|err| RequestFailure::prover_error(err.to_string()))?;
    Ok(Raiko2ProofResponse::success(result))
}

// Append to sgx-runtime/src/etna.rs. This is an intentionally invalid transport fixture;
// successful complete-context requests are verified by separate genuine execution fixtures.
#[cfg(test)]
pub(crate) mod independent_tests {
    use super::*;
    use alloy_primitives::{Address, B256, U256};
    use raiko2_primitives::ExecutionWitness;
    use secp256k1::SecretKey;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone, Default)]
    pub(crate) struct NoSignProvider(pub(crate) Arc<AtomicUsize>);

    impl TeeProvider for NoSignProvider {
        fn save_private_key(&self, _: &SecretKey) -> anyhow::Result<()> {
            panic!("invalid request must not write a key")
        }
        fn load_private_key(&self) -> anyhow::Result<SecretKey> {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("invalid request reached signer")
        }
        fn load_quote(&self, _: Address) -> anyhow::Result<Vec<u8>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("invalid request reached quote provider")
        }
    }

    pub(crate) fn request() -> Raiko2EtnaRequest {
        let header = reth_ethereum_primitives::Block::default().header;
        let value = serde_json::json!({
            "schema": RAIKO2_ETNA_REQUEST_SCHEMA,
            "payload": {
                "input": {
                    "range": {
                        "blocks": [], "parent_execution_header": header,
                        "l1_history": {"reference_header": [], "anchors": []},
                        "statement": {
                            "l1_chain_id": "0x1", "l2_chain_id": "0x28c59",
                            "inbox": Address::repeat_byte(0x11), "generation": "0x0",
                            "parent_hash": B256::repeat_byte(1), "parent_comet_hash": B256::ZERO,
                            "config_hash": B256::repeat_byte(2), "l1_reference_block_hash": B256::repeat_byte(3),
                            "blob_hashes": [], "cut_leaves": [],
                            "input": {
                                "parent_height": "0x0", "last_height": "0x1", "last_block_hash": B256::repeat_byte(4),
                                "last_comet_hash": B256::repeat_byte(5), "last_state_root": B256::repeat_byte(6),
                                "l1_reference_block_number": "0x12"
                            }
                        }
                    },
                    "consensus": {
                        "original_blocks": [], "required_commits": [],
                        "origin_fallback_keys": ["0x0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"],
                        "reference_state": ExecutionWitness::default(), "anchors": [], "parent": null
                    }
                },
                "data_source": {"tx_data_from_calldata": [], "tx_data_from_blob": [], "blob_commitments": [], "blob_proofs": [], "is_forced_inclusion": false},
                "executions": [], "ancestor_headers": [], "staking": Address::repeat_byte(0x22),
                "unsettled_limit": 128, "verifier_address": Address::repeat_byte(0x33),
                "expected_statement_hash": B256::repeat_byte(0x44)
            }
        });
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn independent_etna_request_roundtrip_preserves_raw_bytes_and_resource_counts() {
        let mut request = request();
        request.payload.input.consensus.original_blocks =
            vec![vec![0, 128, 255].into(), vec![].into()];
        request.payload.input.consensus.required_commits = vec![vec![255, 0]];
        request.payload.ancestor_headers = vec![reth_ethereum_primitives::Block::default().header];
        request.payload.executions = vec![
            raiko2_remote_protocol::Raiko2EtnaExecutionWitness {
                witness: ExecutionWitness::default(),
                code_indices: Vec::new(),
            };
            2
        ];
        request.payload.shared_codes = vec![vec![0x60, 0xff, 0x00].into()];
        request.payload.executions[0].code_indices.push(0);
        request.payload.shared_state_nodes = vec![raiko2_primitives::WitnessStateNode::from_bytes(
            vec![0x80].into(),
        )];
        request.payload.executions[1].witness.state_indices.push(0);
        let packet = request.encode().unwrap();
        let decoded = Raiko2EtnaRequest::decode(&packet).unwrap();
        assert_eq!(decoded.payload.shared_codes, request.payload.shared_codes);
        assert_eq!(decoded.payload.executions[0].code_indices, [0]);
        assert_eq!(
            decoded.payload.shared_state_nodes,
            request.payload.shared_state_nodes
        );
        assert_eq!(decoded.payload.executions[1].witness.state_indices, [0]);
        let json: serde_json::Value =
            serde_json::from_slice(Raiko2EtnaRequest::metadata(&packet).unwrap()).unwrap();
        assert!(json["payload"].get("shared_codes").is_none());
        assert!(json["payload"].get("shared_state_nodes").is_none());
        assert_eq!(serde_json::to_value(&decoded).unwrap(), json);
        assert_eq!(
            decoded.payload.input.consensus.original_blocks,
            vec![vec![0, 128, 255], vec![]]
        );
        assert_eq!(decoded.payload.executions.len(), 2);
        assert_eq!(
            decoded.payload.ancestor_headers,
            request.payload.ancestor_headers
        );
        let mut legacy = json.clone();
        legacy["payload"]["executions"][0]["ancestor_headers"] = serde_json::json!([]);
        assert!(serde_json::from_value::<Raiko2EtnaRequest>(legacy).is_err());
        assert_eq!(decoded.payload.input.range.blocks.len(), 0);
        assert_eq!(
            decoded.payload.input.consensus.required_commits,
            vec![vec![255, 0]]
        );
        for scope in ["request", "payload", "execution", "legacy code pool"] {
            let mut changed = json.clone();
            match scope {
                "request" => changed["host_verified"] = true.into(),
                "payload" => changed["payload"]["context_approved"] = true.into(),
                "execution" => changed["payload"]["executions"][0]["preverified"] = true.into(),
                "legacy code pool" => changed["payload"]["shared_codes"] = serde_json::json!([]),
                _ => unreachable!(),
            }
            assert!(
                serde_json::from_value::<Raiko2EtnaRequest>(changed).is_err(),
                "{scope}"
            );
        }
    }

    #[test]
    fn independent_invalid_etna_requests_never_touch_signer_or_quote() {
        for mutation in [
            "schema",
            "obsolete",
            "v2",
            "v3",
            "v4",
            "v5",
            "v6",
            "previous",
            "wide_chain",
            "zero_statement",
            "zero_verifier",
            "empty_range",
        ] {
            let mut request = request();
            match mutation {
                "schema" => request.schema = "raiko2-shasta-request-v1".to_owned(),
                "obsolete" => request.schema = "raiko2-etna-request-v1".to_owned(),
                "v2" => request.schema = "raiko2-etna-request-v2".to_owned(),
                "v3" => request.schema = "raiko2-etna-request-v3".to_owned(),
                "v4" => request.schema = "raiko2-etna-request-v4".to_owned(),
                "v5" => request.schema = "raiko2-etna-request-v5".to_owned(),
                "v6" => request.schema = "raiko2-etna-request-v6".to_owned(),
                "previous" => request.schema = "raiko2-etna-request-v8".to_owned(),
                "wide_chain" => {
                    request.payload.input.range.statement.l2_chain_id = U256::ONE << 64usize;
                }
                "zero_statement" => request.payload.expected_statement_hash = B256::ZERO,
                "zero_verifier" => request.payload.verifier_address = Address::ZERO,
                "empty_range" => {}
                _ => unreachable!(),
            }
            let provider = NoSignProvider::default();
            let failure = prove_etna_request(
                &provider,
                1,
                crate::config::DEFAULT_ETNA_MAX_BLOCKS,
                &request,
            )
            .unwrap_err();
            assert_eq!(failure.code, "INVALID_REQUEST", "{mutation}");
            assert_eq!(provider.0.load(Ordering::SeqCst), 0);
        }
    }
}

// Append to sgx-runtime/src/etna.rs. CI first exports a genuine acceptance fixture using the
// same environment variable, then explicitly executes this ignored diagnostic test.
#[cfg(test)]
mod generated_fixture_independent_tests {

    use super::*;
    use alloy_primitives::{Address, B256};

    use raiko2_remote_protocol::{Raiko2ProofResponse, Raiko2ProofResult};
    use secp256k1::{
        Message, Secp256k1, SecretKey,
        ecdsa::{RecoverableSignature, RecoveryId},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const INSTANCE_ID: u32 = 0x1234_5678;

    #[derive(Clone, Default)]
    struct SyntheticTee {
        keys: Arc<AtomicUsize>,
        quotes: Arc<AtomicUsize>,
    }

    impl TeeProvider for SyntheticTee {
        fn save_private_key(&self, _: &SecretKey) -> anyhow::Result<()> {
            panic!("proving must not write a key")
        }
        fn load_private_key(&self) -> anyhow::Result<SecretKey> {
            self.keys.fetch_add(1, Ordering::SeqCst);
            Ok(SecretKey::from_slice(&[9; 32])?)
        }
        fn load_quote(&self, _: Address) -> anyhow::Result<Vec<u8>> {
            self.quotes.fetch_add(1, Ordering::SeqCst);
            Ok(vec![0x12, 0x34])
        }
    }

    fn assert_proof(result: &Raiko2ProofResult, statement: B256, verifier: Address, chain: u64) {
        let bytes =
            hex::decode(result.proof.as_ref().unwrap().strip_prefix("0x").unwrap()).unwrap();
        assert_eq!(bytes.len(), 89);
        assert_eq!(&bytes[..4], &INSTANCE_ID.to_be_bytes());
        let signer = Address::from_slice(&bytes[4..24]);
        // Construct the actual onchain hash independently of the runtime and generic hash helper.
        let mut preimage = [0u8; 160];
        preimage[..12].copy_from_slice(b"VERIFY_PROOF");
        preimage[56..64].copy_from_slice(&chain.to_be_bytes());
        preimage[76..96].copy_from_slice(verifier.as_slice());
        preimage[96..128].copy_from_slice(statement.as_slice());
        preimage[140..160].copy_from_slice(signer.as_slice());
        let digest = alloy_primitives::keccak256(preimage);
        assert_eq!(result.input, format!("{digest:#x}"));
        let recovery = RecoveryId::try_from(i32::from(bytes[88]) - 27).unwrap();
        let signature = RecoverableSignature::from_compact(&bytes[24..88], recovery).unwrap();
        let recovered = Secp256k1::new()
            .recover_ecdsa(
                &Message::from_digest_slice(digest.as_slice()).unwrap(),
                &signature,
            )
            .unwrap();
        assert_eq!(crate::bootstrap::public_key_to_address(&recovered), signer);
        assert_eq!(
            result.instance_address.as_deref(),
            Some(format!("{signer:#x}").as_str())
        );
    }

    fn generated_request() -> (Raiko2EtnaRequest, Vec<u8>) {
        let path = std::env::var_os("RAIKO2_ETNA_TEST_REQUEST_OUTPUT")
            .expect("CI must export the genuine acceptance request before this test");
        let bytes = std::fs::read(path).unwrap();
        let request = Raiko2EtnaRequest::decode(&bytes).unwrap();
        assert_eq!(request.schema, RAIKO2_ETNA_REQUEST_SCHEMA);
        let no_commits: &[Vec<u8>] = &[];
        assert_ne!(
            request.payload.input.consensus.required_commits.as_slice(),
            no_commits
        );
        (request, bytes)
    }

    fn assert_block_budget_rejected(request: &Raiko2EtnaRequest, bytes: &[u8]) {
        for limit in [0, 64, 99] {
            let rejecting = SyntheticTee::default();
            let failure = prove_etna_request(&rejecting, INSTANCE_ID, limit, request).unwrap_err();
            assert_eq!(failure.code, "INVALID_REQUEST");
            assert!(failure.message.contains("configured block budget"));
            assert_eq!(rejecting.keys.load(Ordering::SeqCst), 0);
            assert_eq!(rejecting.quotes.load(Ordering::SeqCst), 0);

            let reply = crate::worker::dispatch(
                &rejecting,
                &crate::ServiceConfig {
                    fork: "etna".into(),
                    instance_id: INSTANCE_ID,
                    etna_max_blocks: limit,
                    ..Default::default()
                },
                raiko2_sgx_ipc::Operation::Etna,
                bytes.to_vec(),
            )
            .unwrap();
            assert_eq!(reply.status, 400);
            let error = reply.body;
            let failure: Raiko2ProofResponse = serde_json::from_slice(&error).unwrap();
            assert!(
                failure
                    .error
                    .unwrap()
                    .message
                    .contains("configured block budget")
            );
            assert_eq!(rejecting.keys.load(Ordering::SeqCst), 0);
            assert_eq!(rejecting.quotes.load(Ordering::SeqCst), 0);
        }
    }

    fn assert_invalid_requests_rejected(request: &Raiko2EtnaRequest, max_blocks: usize) {
        let path = std::env::var_os("RAIKO2_ETNA_INVALID_QC_TEST_REQUEST_OUTPUT")
            .expect("sgx-split.sh must supply the invalid embedded QC packet");
        let invalid_qc = Raiko2EtnaRequest::decode(&std::fs::read(path).unwrap()).unwrap();
        let rejecting = super::independent_tests::NoSignProvider::default();
        let failure =
            prove_etna_request(&rejecting, INSTANCE_ID, max_blocks, &invalid_qc).unwrap_err();
        assert_eq!(failure.code, "INVALID_REQUEST");
        assert!(
            failure.message.contains("embedded QC"),
            "{}",
            failure.message
        );
        assert_eq!(rejecting.0.load(Ordering::SeqCst), 0);

        for mutation in [
            "job_identity",
            "missing_qc",
            "reference_proof",
            "execution_count",
            "forced_inclusion",
            "missing_anchor",
        ] {
            let mut changed = request.clone();
            match mutation {
                "job_identity" => changed.payload.expected_statement_hash.0[0] ^= 1,
                "missing_qc" => {
                    assert!(
                        changed
                            .payload
                            .input
                            .consensus
                            .required_commits
                            .pop()
                            .is_some()
                    );
                }
                "reference_proof" => {
                    changed
                        .payload
                        .input
                        .consensus
                        .reference_state
                        .state
                        .clear();
                    changed
                        .payload
                        .input
                        .consensus
                        .reference_state
                        .state_indices
                        .clear();
                }
                "execution_count" => {
                    assert!(changed.payload.executions.pop().is_some());
                }
                "forced_inclusion" => changed.payload.data_source.is_forced_inclusion = true,
                "missing_anchor" => changed.payload.input.consensus.anchors.clear(),
                _ => unreachable!(),
            }
            let rejecting = SyntheticTee::default();
            let failure =
                prove_etna_request(&rejecting, INSTANCE_ID, max_blocks, &changed).unwrap_err();
            assert_eq!(failure.code, "INVALID_REQUEST", "{mutation}");
            assert_eq!(rejecting.keys.load(Ordering::SeqCst), 0, "{mutation}");
            assert_eq!(rejecting.quotes.load(Ordering::SeqCst), 0, "{mutation}");
        }
    }

    #[test]
    #[ignore = "requires a generated genuine acceptance request; CI runs this explicitly"]
    fn independent_generated_etna_request_verifies_and_signs_through_native_http() {
        let (request, bytes) = generated_request();
        let max_blocks = 100;
        assert!(
            bytes.len() <= raiko2_remote_protocol::RAIKO2_ETNA_MAX_REQUEST_BYTES,
            "fixture exceeds Etna HTTP body cap"
        );
        assert_eq!(request.payload.input.range.blocks.len(), max_blocks);
        eprintln!(
            "synthetic Etna worker request: blocks={max_blocks}, serialized_bytes={}",
            bytes.len()
        );
        assert_block_budget_rejected(&request, &bytes);
        let statement = request.payload.expected_statement_hash;
        let verifier = request.payload.verifier_address;
        let chain = u64::try_from(request.payload.input.range.statement.l2_chain_id).unwrap();
        let provider = SyntheticTee::default();
        let response = prove_etna_request(&provider, INSTANCE_ID, max_blocks, &request).unwrap();
        assert!(response.error.is_none());
        assert_proof(
            response.result.as_ref().unwrap(),
            statement,
            verifier,
            chain,
        );
        assert_eq!(provider.keys.load(Ordering::SeqCst), 1);
        assert_eq!(provider.quotes.load(Ordering::SeqCst), 1);

        assert_invalid_requests_rejected(&request, max_blocks);

        let path = std::env::var_os("RAIKO2_ETNA_TEST_NATIVE_REPLY")
            .expect("use scripts/regression/sgx-split.sh to run the native HTTP pair");
        let response: Raiko2ProofResponse =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            response.schema,
            raiko2_remote_protocol::RAIKO2_PROOF_RESPONSE_SCHEMA
        );
        assert_eq!(
            response.status,
            raiko2_remote_protocol::Raiko2ProofStatus::Ok
        );
        assert!(response.error.is_none());
        let result = response.result.unwrap();
        let native = crate::protocol::load_signer_identity(&crate::tee::NativeProvider).unwrap();
        assert_eq!(
            result.instance_address,
            Some(format!("{:#x}", native.instance_address))
        );
        assert!(result.quote.is_none());
        assert_proof(&result, statement, verifier, chain);
    }
}

#[cfg(test)]
mod etna_deep_invalid_independent_tests;
