//! Opt-in compact requests on the existing durable proof service.

use super::{
    ApiData, ApiError, AppState, Body, Error, FromRequest, HeaderMap, Json, Request,
    ServerAclFeature, State, StatusCode, TaskData, authorize_optional_acl_feature_with_rate_limit,
    ensure_engine_available, load_task_data, wire,
};
use crate::config::{EtnaProverConfig, RunnerKind};
use crate::server::proof_artifact::{ProofArtifactPayload, load_proof_artifact_material};
use crate::server::task_metadata::{
    EtnaTaskMetadata, ProverType, RuntimeMetadata, TaskMetadata, aggregate_task_ref,
    etna_fingerprint, etna_proof_ref, etna_wrapper_request, publication_proof_artifact_refs,
};
use alloy_primitives::{B256, U256, keccak256};
use axum::extract::DefaultBodyLimit;
use raiko2_engine::{
    AggregateProofInput, EngineAggregationPlan, EngineExecutionPlan, EtnaTaskRequest,
};
use raiko2_pipeline::{PipelineKey, PipelineRoute};
use raiko2_primitives::ProofType;
use raiko2_prover::remote_prover::{EtnaHostRequest, RAIKO2_ETNA_MAX_COMPACT_BYTES};
use raiko2_runtime::{
    ProofArtifactKey, RunnerStatus, RuntimeTaskRecord, TaskRegistration, TaskRegistrationOutcome,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EtnaSubmission {
    proof_type: wire::ProofType,
    job: EtnaHostRequest,
}

pub(crate) async fn request_etna_proof(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut req: Request<Body>,
) -> Result<Json<ApiData<TaskData>>, Error> {
    authorize_optional_acl_feature_with_rate_limit(
        &state,
        &headers,
        ServerAclFeature::ProverSubmit,
    )
    .map_err(Error::from_api_error)?;

    let config = state
        .config
        .prover
        .enabled_etna()
        .ok_or_else(|| Error::unsupported_proof_type("Etna SGX is not enabled"))?;

    // Override the shared 1 MiB extractor limit for an enabled, authorized request.
    // Six original blobs need slightly over 1.5 MiB in hex JSON.
    DefaultBodyLimit::max(RAIKO2_ETNA_MAX_COMPACT_BYTES).apply(&mut req);
    let Json(submission) = Json::<EtnaSubmission>::from_request(req, &state)
        .await
        .map_err(|err| {
            if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
                Error::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request_too_large",
                    "Etna compact request exceeds 2 MiB",
                )
            } else {
                Error::from_json_rejection(&err)
            }
        })?;
    let (key, name) = match submission.proof_type {
        wire::ProofType::Sgx => (PipelineKey::EtnaSgx, "SGX"),
        wire::ProofType::Sp1 => (PipelineKey::EtnaSp1, "SP1"),
        _ => {
            return Err(Error::unsupported_proof_type(
                "Etna supports only SGX and SP1",
            ));
        }
    };
    let route = state
        .config
        .prover
        .etna_lane(key)
        .ok_or_else(|| Error::unsupported_proof_type(format!("Etna {name} is not enabled")))?;
    let deployment = config.network.deployment();
    let pair = state
        .config
        .rpc
        .resolve_pair(deployment.network, deployment.l1_network)
        .map_err(|err| Error::from_api_error(ApiError::bad_request(err.to_string())))?;
    let engine = ensure_engine_available(&state, &pair.key, key, submission.proof_type.as_str())?;
    let policy_hash = engine.etna_policy_hash().ok_or_else(|| {
        Error::from_api_error(ApiError::internal(format!(
            "{key} engine has no Etna policy"
        )))
    })?;
    let job = checked_job(&submission.job, config, policy_hash)?;
    let registration = registration_for_job(&state.runtime, &pair, key, route, &job.request)
        .map_err(Error::from_api_error)?;
    let task_id = admit(&state, &engine, registration, job)
        .await
        .map_err(Error::from_api_error)?;
    let data = load_task_data(&state, &task_id)
        .await
        .map_err(Error::from_api_error)?;
    Ok(Json(ApiData { status: "ok", data }))
}

struct CheckedJob {
    request: EtnaTaskRequest,
    bytes: Vec<u8>,
}

fn checked_job(
    job: &EtnaHostRequest,
    config: &EtnaProverConfig,
    policy_hash: B256,
) -> Result<CheckedJob, Error> {
    let invalid = |message: String| Error::invalid_request(message);
    job.validate(config.max_blocks)
        .map_err(|error| invalid(error.to_string()))?;
    let policy = config.policy();
    let statement = &job.statement;
    if statement.l1_chain_id != policy.chain.l1_chain_id
        || statement.l2_chain_id != U256::from(policy.chain.l2_chain_id)
        || statement.inbox != policy.chain.inbox
    {
        return Err(invalid(
            "Etna job does not match the configured deployment profile".to_owned(),
        ));
    }
    if statement.config_hash != policy.chain.config_hash() {
        return Err(invalid(
            "Etna job configuration hash differs from the configured deployment".to_owned(),
        ));
    }
    let input = &statement.input;
    let bytes = serde_json::to_vec(job).map_err(|error| invalid(error.to_string()))?;
    if bytes.len() > RAIKO2_ETNA_MAX_COMPACT_BYTES {
        return Err(invalid("Etna canonical job exceeds 2 MiB".to_owned()));
    }
    let height =
        |value| u64::try_from(value).map_err(|_| invalid("Etna height exceeds uint64".to_owned()));
    let request = EtnaTaskRequest {
        parent: height(input.parent_height)?,
        last: height(input.last_height)?,
        reference_number: height(input.l1_reference_block_number)?,
        reference_hash: statement.l1_reference_block_hash,
        statement_hash: job.expected_statement_hash,
        input_hash: keccak256(&bytes),
        policy_hash,
    };
    Ok(CheckedJob { request, bytes })
}

async fn admit(
    state: &AppState,
    engine: &std::sync::Arc<dyn super::EngineHandle>,
    registration: TaskRegistration,
    job: CheckedJob,
) -> Result<String, ApiError> {
    let runtime = &state.runtime;
    let task_id = registration.task_id.clone();
    let outcome = runtime
        .register_task_if_absent(registration.clone())
        .await
        .map_err(|error| ApiError::internal(format!("failed to register Etna task: {error}")))?;

    let (mut root, mut attach) = match outcome {
        TaskRegistrationOutcome::Created(root) => (root, true),
        TaskRegistrationOutcome::Existing(root) => (root, false),
    };
    let persisted = TaskMetadata::decode_for_record(&root)
        .map_err(|error| ApiError::internal(format!("invalid Etna task metadata: {error}")))?;
    if root.request_fingerprint != registration.request_fingerprint
        || !persisted
            .etna
            .as_ref()
            .is_some_and(|metadata| metadata.request == job.request)
    {
        return Err(ApiError::conflict("Etna root identity changed"));
    }
    // A caller can time out between submission and the final poll. Preserve a
    // deterministic refusal across an exact repost so it can select a new range.
    if root.runner_status == RunnerStatus::Cancelled
        || (root.runner_status == RunnerStatus::Failed && persisted.runtime.etna_resource_limit())
    {
        return Ok(task_id);
    }
    if root.runner_status == RunnerStatus::Completed
        && !super::super::completed_root_artifact_missing(runtime, &root, &persisted).await?
    {
        return Ok(task_id);
    }
    let artifact = |proof_ref| ProofArtifactKey {
        network_pair: registration.network_pair.clone(),
        pipeline_key: registration.pipeline_key,
        route: registration.route,
        proof_ref,
    };
    let input = artifact(job.request.input_ref());
    // A lost object blocks its next write in every lane. SGX keeps its old behavior here.
    if registration.pipeline_key == PipelineKey::EtnaSp1 {
        for proof_ref in registration.artifact_refs.iter().cloned() {
            runtime
                .forget_lost_proof_artifact(&artifact(proof_ref))
                .await
                .map_err(|error| {
                    ApiError::internal(format!("failed to check Etna artifacts: {error}"))
                })?;
        }
    }
    let replace = root.route != registration.route
        || match root.runner_status {
            RunnerStatus::Completed => true,
            RunnerStatus::Failed => !can_resume(runtime, &persisted, &input, &job).await?,
            _ => false,
        };
    if replace {
        let Some(replacement) = state
            .lifecycle
            .replace_detached(&root, registration)
            .await
            .map_err(|error| {
                ApiError::internal(format!("failed to replace stale Etna task: {error}"))
            })?
        else {
            return Ok(task_id);
        };
        root = replacement;
        attach = true;
    }

    // Exact-byte publication is idempotent and fenced by the runtime's root incarnation.
    // A failed input publish leaves an unattached root available for exact duplicate repair.
    if root.runner_status != RunnerStatus::Failed {
        runtime
            .ensure_active_etna_input_bytes(&input, root.incarnation_id, &job.bytes)
            .await
            .map_err(|error| {
                ApiError::internal(format!("failed to publish Etna task input: {error}"))
            })?;
    }

    let plan = execution_plan(&root, persisted);
    if attach {
        state
            .lifecycle
            .attach(&root, engine, plan)
            .await
            .map_err(|error| ApiError::internal(format!("failed to attach Etna task: {error}")))?;
    } else {
        super::super::recover_existing_task(state, &root, || Ok(plan)).await?;
    }
    Ok(task_id)
}

/// Whether a failed root can go on with a network request that may still return a proof.
///
/// The runtime accepts an input only from an active root, so a failed one cannot store it again.
/// A stored range proof makes the input unnecessary.
async fn can_resume(
    runtime: &raiko2_runtime::RuntimeManager,
    metadata: &TaskMetadata,
    input: &ProofArtifactKey,
    job: &CheckedJob,
) -> Result<bool, ApiError> {
    if !metadata.has_remote_submission_progress() || metadata.runtime.etna_submission_abandoned() {
        return Ok(false);
    }
    let range = load_proof_artifact_material(
        runtime,
        &input.network_pair,
        input.pipeline_key,
        input.route,
        &etna_proof_ref(&job.request),
        ProofArtifactPayload::Proposal,
    )
    .await;
    if matches!(range, Ok(Some(_))) {
        return Ok(true);
    }
    runtime
        .has_etna_input_bytes(input, &job.bytes)
        .await
        .map_err(|error| ApiError::internal(format!("failed to read Etna task input: {error}")))
}

fn execution_plan(root: &RuntimeTaskRecord, metadata: TaskMetadata) -> EngineExecutionPlan {
    let etna = metadata.etna.map(|etna| etna.request);
    let aggregate = etna
        .as_ref()
        .zip(metadata.aggregate_request)
        .map(|(range, request)| EngineAggregationPlan {
            request,
            inputs: vec![AggregateProofInput {
                artifact: super::super::proof_artifact_ref(
                    &root.network_pair,
                    root.pipeline_key,
                    root.route,
                    &etna_proof_ref(range),
                ),
                dependency: Box::new(range.task_id(root.pipeline_key)),
            }],
        });
    EngineExecutionPlan {
        etna,
        proposals: Vec::new(),
        aggregate,
    }
}

fn registration_for_job(
    runtime: &raiko2_runtime::RuntimeManager,
    pair: &crate::config::ResolvedNetworkPair,
    key: PipelineKey,
    route: PipelineRoute,
    request: &EtnaTaskRequest,
) -> Result<TaskRegistration, ApiError> {
    let fingerprint = etna_fingerprint(
        runtime.environment(),
        runtime.namespace(),
        &pair.key,
        request,
    );
    let task_id = fingerprint.public_task_id();
    let wrapper = etna_wrapper_request(key, fingerprint.as_str());
    let prover_type = match (key.proof_type(), route.runner) {
        (ProofType::Sp1, RunnerKind::Network) => Some(ProverType::Network),
        (ProofType::Sp1, _) => Some(ProverType::Local),
        _ => None,
    };
    let metadata = TaskMetadata {
        network_pair: pair.key.clone(),
        network: pair.network.clone(),
        l1_network: pair.l1_network.clone(),
        proof_type: key.proof_type(),
        requested_proof_type: Some(key.proof_type().to_string()),
        prover_type,
        aggregate_requested: wrapper.is_some(),
        proposals: Vec::new(),
        etna: Some(EtnaTaskMetadata {
            environment: runtime.environment().to_owned(),
            namespace: runtime.namespace().to_owned(),
            request: request.clone(),
        }),
        aggregate_task_id: wrapper
            .as_ref()
            .map(|request| aggregate_task_ref(key, request)),
        aggregate_request: wrapper,
        runtime: RuntimeMetadata::default(),
    };
    Ok(TaskRegistration {
        task_id,
        pipeline_key: key,
        route,
        task_kind: "etna_range".to_owned(),
        network_pair: pair.key.clone(),
        artifact_refs: publication_proof_artifact_refs(&metadata, key),
        metadata: serde_json::to_value(metadata)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        request_fingerprint: fingerprint.as_str().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, EtnaNetwork};
    use crate::server::state::{PairPipelineSelection, pair_pipeline_selection};
    use raiko2_prover::etna::EtnaSpec;
    use serde_json::json;

    const SGX_ONLY: [(PipelineKey, PipelineRoute); 1] =
        [(PipelineKey::EtnaSgx, PipelineKey::EtnaSgx.route())];

    fn sgx_policy_hash(etna: &EtnaProverConfig) -> B256 {
        EtnaSpec::policy_hash(&etna.policy(), etna.sgx_verifier, etna.l1_genesis_hash())
    }

    fn test_config() -> Config {
        let mut config = Config::default();
        config.prover.native.enabled = false;
        config.rpc.pairs = vec![
            serde_json::from_value(json!({
                "network": "taiko_dev",
                "l1_network": "taiko_dev_l1",
                "l1_rpc": "http://127.0.0.1:12345",
                "l2_rpc": "http://127.0.0.1:12346",
            }))
            .unwrap(),
        ];
        config.prover.etna = Some(
            serde_json::from_value(json!({
                "inbox": "0x2222222222222222222222222222222222222222",
                "staking": "0x3333333333333333333333333333333333333333",
                "unsettled_limit": 3600,
                "sgx_verifier": "0x4444444444444444444444444444444444444444",
                "sgx_url": "http://127.0.0.1:12347",
                "comet_rpc": "http://127.0.0.1:12348",
            }))
            .unwrap(),
        );
        config
    }

    #[test]
    fn etna_review_native_override_disables_the_remote_lane() -> anyhow::Result<()> {
        let mut config = test_config();
        let pair = config.rpc.resolve_pair("taiko_dev", "taiko_dev_l1")?;
        assert!(config.prover.enabled_etna().is_some());
        assert!(
            matches!(
                pair_pipeline_selection(&config, &pair),
                PairPipelineSelection::Etna(lanes) if lanes == SGX_ONLY
            ),
            "the file-only Etna route must be served"
        );

        config
            .prover
            .apply_routes_override(&"native/local".parse().unwrap());
        assert!(config.prover.is_enabled(ProofType::Native));
        assert!(config.prover.enabled_etna().is_none());
        assert!(
            matches!(
                pair_pipeline_selection(&config, &pair),
                PairPipelineSelection::ReservedEtna
            ),
            "the disabled Etna pair must remain reserved"
        );

        for (l2, l1) in [("taiko_dev", "ethereum"), ("taiko_mainnet", "taiko_dev_l1")] {
            let mut other = config.rpc.pairs[0].clone();
            other.network = l2.to_owned();
            other.l1_network = l1.to_owned();
            config.rpc.pairs.push(other);
            let other = config.rpc.resolve_pair(l2, l1)?;
            assert!(
                matches!(
                    pair_pipeline_selection(&config, &other),
                    PairPipelineSelection::Legacy
                ),
                "{l2}/{l1} must retain legacy routing"
            );
        }

        config.prover.etna = None;
        assert!(matches!(
            pair_pipeline_selection(&config, &pair),
            PairPipelineSelection::Legacy
        ));
        Ok(())
    }

    #[test]
    fn etna_review_sgx_override_preserves_independent_legacy_url_validation() {
        let mut config = test_config();
        assert!(config.validate().is_ok(), "file-only Etna config is valid");
        config
            .prover
            .apply_routes_override(&"sgx/remote".parse().unwrap());
        assert!(config.prover.enabled_etna().is_some());
        let error = config
            .validate()
            .expect_err("legacy SGX still requires its own URL");
        assert!(format!("{error:#}").contains("prover.sgx.base_url"));
        config.prover.sgx.base_url = "http://127.0.0.1:12350".to_owned();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn etna_genesis_defaults_to_original_devnet_and_rejects_invalid_pins() {
        let mut config = test_config();
        let etna = config.prover.etna.as_mut().unwrap();
        assert_eq!(
            etna.l1_genesis_hash(),
            alloy_primitives::b256!(
                "28143b64626728a956ca2888fb861a298a143793f46272fd5482131ab09732c1"
            )
        );
        let mut invalid = serde_json::to_value(&*etna).unwrap();
        assert!(invalid.get("sgx_tls").is_none());
        let decoded: EtnaProverConfig = serde_json::from_value(invalid.clone()).unwrap();
        assert_eq!(decoded.sgx_tls, etna.sgx_tls);
        invalid["l1_genesis_hash"] = json!("0x1234");
        assert!(serde_json::from_value::<EtnaProverConfig>(invalid).is_err());

        etna.l1_genesis_hash = Some(alloy_primitives::B256::ZERO);
        let error = config.prover.validate().unwrap_err();
        assert!(error.to_string().contains("prover.etna.l1_genesis_hash"));
    }

    #[test]
    fn etna_serves_only_the_configured_devnet() {
        let mut config = test_config();
        config.prover.etna.as_mut().unwrap().network = EtnaNetwork::TaikoHoodiDev;
        let error = config.validate().unwrap_err();
        assert!(
            error.to_string().contains("taiko_hoodi_dev/hoodi"),
            "{error}"
        );

        for network in ["taiko_hoodi", "taiko_hoodi_dev"] {
            let mut pair = config.rpc.pairs[0].clone();
            pair.network = network.to_owned();
            pair.l1_network = "hoodi".to_owned();
            config.rpc.pairs.push(pair);
        }
        config.validate().unwrap();
        for (l2, l1, served) in [
            ("taiko_dev", "taiko_dev_l1", false),
            ("taiko_hoodi", "hoodi", false),
            ("taiko_hoodi_dev", "hoodi", true),
        ] {
            let pair = config.rpc.resolve_pair(l2, l1).unwrap();
            assert_eq!(
                matches!(
                    pair_pipeline_selection(&config, &pair),
                    PairPipelineSelection::Etna(lanes) if lanes == SGX_ONLY
                ),
                served,
                "{l2}/{l1}"
            );
        }

        let etna = config.prover.etna.as_ref().unwrap();
        let chain = etna.policy().chain;
        assert_eq!(chain.l1_chain_id, U256::from(560_048));
        assert_eq!(chain.l2_chain_id, 167_100);
        assert_eq!(
            etna.l1_genesis_hash(),
            alloy_primitives::b256!(
                "bbe312868b376a3001692a646dd2d7d1e4406380dfd86b98aa8a34d1557c971b"
            )
        );
    }

    #[test]
    fn etna_admission_binds_deployment_and_l1_genesis() {
        let config = test_config();
        let etna = config.prover.etna.as_ref().unwrap();
        let hash = alloy_primitives::B256::repeat_byte(0x11);
        let mut job: EtnaHostRequest = serde_json::from_value(json!({
            "schema": "raiko2-etna-host-request-v1",
            "statement": {
                "l1_chain_id": "0x7e7e",
                "l2_chain_id": "0x28c59",
                "inbox": etna.inbox,
                "generation": "0x0",
                "parent_hash": hash,
                "parent_comet_hash": hash,
                "config_hash": hash,
                "input": {
                    "parent_height": "0x1",
                    "last_height": "0x2",
                    "last_block_hash": hash,
                    "last_comet_hash": hash,
                    "last_state_root": hash,
                    "l1_reference_block_number": "0x3",
                },
                "l1_reference_block_hash": hash,
                "blob_hashes": [hash],
                "cut_leaves": [],
            },
            "original_blobs": [alloy_primitives::Bytes::from(vec![0; 131_072])],
            "expected_statement_hash": hash,
        }))
        .unwrap();
        job.expected_statement_hash = job.statement.as_statement().try_digest().unwrap();
        assert!(
            checked_job(&job, etna, sgx_policy_hash(etna)).is_err(),
            "stale but self-consistent config admitted"
        );

        job.statement.config_hash = etna.policy().chain.config_hash();
        job.expected_statement_hash = job.statement.as_statement().try_digest().unwrap();
        let baseline = checked_job(&job, etna, sgx_policy_hash(etna))
            .unwrap()
            .request;
        let mut reset = etna.clone();
        reset.l1_genesis_hash = Some(alloy_primitives::B256::repeat_byte(0xab));
        let changed = checked_job(&job, &reset, sgx_policy_hash(&reset))
            .unwrap()
            .request;
        assert_eq!(baseline.input_hash, changed.input_hash);
        assert_ne!(baseline.policy_hash, changed.policy_hash);
        let task_id = |request: &EtnaTaskRequest| {
            etna_fingerprint("test", "etna", "pair", request).public_task_id()
        };
        assert_ne!(task_id(&baseline), task_id(&changed));

        // Reposting this same job must not reuse a proof signed under the v6 QC policy.
        let mut previous = baseline.clone();
        previous.policy_hash = alloy_primitives::b256!(
            "03c84205e7ca514b21b40bc2e42c7182e00981e735e01e379f15a42e43f21f92"
        );
        assert_ne!(task_id(&baseline), task_id(&previous));
        assert_ne!(baseline.input_ref(), previous.input_ref());
        assert_ne!(
            crate::server::task_metadata::etna_proof_ref(&baseline),
            crate::server::task_metadata::etna_proof_ref(&previous)
        );

        let mut override_job = serde_json::to_value(job).unwrap();
        override_job["l1_genesis_hash"] = json!(reset.l1_genesis_hash);
        assert!(serde_json::from_value::<EtnaHostRequest>(override_job).is_err());
    }

    /// These values name stored artifacts and live tasks. A change orphans both.
    #[test]
    fn sgx_identities_are_pinned() {
        use crate::server::task_metadata::{
            etna_proof_ref, stage_task_ref, stage_task_ref_for_stage,
        };
        use raiko2_engine::ProposalStage;

        let config = test_config();
        let etna = config.prover.etna.as_ref().unwrap();
        let hash = alloy_primitives::B256::repeat_byte;
        let request = EtnaTaskRequest {
            parent: 2,
            last: 3,
            reference_number: 16,
            reference_hash: hash(0x11),
            statement_hash: hash(0x12),
            input_hash: hash(0x13),
            policy_hash: sgx_policy_hash(etna),
        };
        let input_ref =
            "etna-input-05d2552b081783c0b4e89a6c4aeac47268426da41c2fe821df90241224b5b95d";
        let proof_ref = "proof_0x5824d3165d07905494a59aa6df9bd3586aba52e0c7e521888b7d047412a51832";
        assert_eq!(
            request.policy_hash.to_string(),
            "0x59640aa38949ce3ab9f72d6cd5faeca0f538c840664aca7cac2c94cd3d8e55ed"
        );
        assert_eq!(request.input_ref(), input_ref);
        assert_eq!(etna_proof_ref(&request), proof_ref);

        let task = request.task_id(PipelineKey::EtnaSgx);
        assert_eq!(task.0.pipeline_key(), PipelineKey::EtnaSgx);
        assert_eq!(stage_task_ref(&task), proof_ref);
        for (stage, expected) in [
            (
                ProposalStage::Preflight,
                "stage_0x86a934268349c3485a7f24f48b4088328b6435a8e75b4bbfdb25d6c514ee75b1",
            ),
            (
                ProposalStage::Validation,
                "stage_0xdd2ace851c2e3b5cb1516d2a8dbf13aa37e397203f177a9961562c1bdab1e462",
            ),
            (
                ProposalStage::Encode,
                "stage_0x3593ed0b96cf28e13158f6d6879fff35f25287278cd7205cd61f240fc7f3a5b8",
            ),
            (
                ProposalStage::Prove,
                "stage_0x998416be785b4a623d75d16b75d91567488a5001004aae2e6ccb38edf3776899",
            ),
        ] {
            assert_eq!(stage_task_ref_for_stage(&task, stage), expected);
        }

        let pair = config
            .rpc
            .resolve_pair("taiko_dev", "taiko_dev_l1")
            .unwrap();
        let runtime =
            raiko2_runtime::RuntimeManager::new_memory("golden".into(), "etna".into()).unwrap();
        let key = PipelineKey::EtnaSgx;
        let registration =
            registration_for_job(&runtime, &pair, key, key.route(), &request).unwrap();
        assert_eq!(
            registration.task_id,
            "task_18d6139cdb20ab6365ad545c9b0bd0fc7f250a31ab64c2b9aaf10e5c2ab3c21b"
        );
        assert_eq!(
            registration.request_fingerprint,
            "0x18d6139cdb20ab6365ad545c9b0bd0fc7f250a31ab64c2b9aaf10e5c2ab3c21b"
        );
        assert_eq!(registration.task_kind, "etna_range");
        assert_eq!(registration.pipeline_key.as_str(), "etna-sgx-remote");
        assert_eq!(registration.route.to_string(), "sgx/remote");
        assert_eq!(registration.artifact_refs, [proof_ref, input_ref]);
        assert_eq!(
            registration.metadata.to_string(),
            r#"{"aggregate_requested":false,"etna":{"environment":"golden","namespace":"etna","request":{"input_hash":"0x1313131313131313131313131313131313131313131313131313131313131313","last":3,"parent":2,"policy_hash":"0x59640aa38949ce3ab9f72d6cd5faeca0f538c840664aca7cac2c94cd3d8e55ed","reference_hash":"0x1111111111111111111111111111111111111111111111111111111111111111","reference_number":16,"statement_hash":"0x1212121212121212121212121212121212121212121212121212121212121212"}},"l1_network":"taiko_dev_l1","network":"taiko_dev","network_pair":"taiko_dev/taiko_dev_l1","proof_type":"sgx","proposals":[],"requested_proof_type":"sgx","runtime":{}}"#
        );
    }
}
