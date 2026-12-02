//! Opt-in compact requests on the existing durable proof service.

use super::{
    ApiData, ApiError, AppState, Body, Error, FromRequest, HeaderMap, Json, Request,
    ServerAclFeature, State, StatusCode, TaskData, authorize_optional_acl_feature_with_rate_limit,
    ensure_engine_available, load_task_data, wire,
};
use crate::config::{ETNA_L1_NETWORK, ETNA_NETWORK, EtnaProverConfig};
use crate::server::task_metadata::{
    EtnaTaskMetadata, RuntimeMetadata, TaskMetadata, etna_fingerprint,
    publication_proof_artifact_refs,
};
use alloy_primitives::{U256, keccak256};
use axum::extract::DefaultBodyLimit;
use raiko2_engine::{EngineExecutionPlan, EtnaTaskRequest};
use raiko2_pipeline::PipelineKey;
use raiko2_primitives::ProofType;
use raiko2_prover::{
    etna::EtnaSpec,
    remote_prover::{EtnaHostRequest, RAIKO2_ETNA_MAX_COMPACT_BYTES},
};
use raiko2_runtime::{RunnerStatus, TaskRegistration, TaskRegistrationOutcome};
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

    // Override the shared 1 MiB extractor limit only for this authenticated request.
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
    if submission.proof_type != wire::ProofType::Sgx {
        return Err(Error::unsupported_proof_type("Etna supports only SGX"));
    }
    let config = state
        .config
        .prover
        .etna
        .as_ref()
        .ok_or_else(|| Error::unsupported_proof_type("Etna SGX is not configured"))?;
    let request = checked_job(&submission.job, config)?;
    let pair = state
        .config
        .rpc
        .resolve_pair(ETNA_NETWORK, ETNA_L1_NETWORK)
        .map_err(|err| Error::from_api_error(ApiError::bad_request(err.to_string())))?;
    let engine = ensure_engine_available(&state, &pair.key, PipelineKey::EtnaSgx, "sgx")?;
    let task_id = admit(&state, &pair, &engine, request)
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

fn checked_job(job: &EtnaHostRequest, config: &EtnaProverConfig) -> Result<CheckedJob, Error> {
    let invalid = |message: String| Error::invalid_request(message);
    job.validate(config.max_blocks)
        .map_err(|error| invalid(error.to_string()))?;
    let policy = config.policy();
    let statement = &job.statement;
    if statement.l1_chain_id != policy.chain.l1_chain_id
        || statement.l2_chain_id != U256::from(policy.chain.l2_chain_id)
        || statement.inbox != policy.chain.inbox
        || statement.forced_inclusion_head_before != statement.input.forced_inclusion_head
    {
        return Err(invalid(
            "Etna job does not match the configured FI-disabled devnet profile".to_owned(),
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
        policy_hash: EtnaSpec::policy_hash(
            &policy,
            config.sgx_verifier,
            EtnaProverConfig::L1_GENESIS,
        ),
    };
    Ok(CheckedJob { request, bytes })
}

async fn admit(
    state: &AppState,
    pair: &crate::config::ResolvedNetworkPair,
    engine: &std::sync::Arc<dyn super::EngineHandle>,
    job: CheckedJob,
) -> Result<String, ApiError> {
    let runtime = &state.runtime;
    let input_ref = job.request.input_ref();
    let registration = registration_for_job(runtime, pair, &job.request)?;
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
    if root.runner_status == RunnerStatus::Cancelled {
        return Ok(task_id);
    }
    if root.runner_status == RunnerStatus::Completed
        && !super::super::completed_root_artifact_missing(runtime, &root, &persisted).await?
    {
        return Ok(task_id);
    }
    if matches!(
        root.runner_status,
        RunnerStatus::Failed | RunnerStatus::Completed
    ) {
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
    if !input_descriptor_is_current(runtime, &pair.key, &input_ref).await? {
        runtime
            .publish_active_etna_input_bytes(&pair.key, &input_ref, root.incarnation_id, &job.bytes)
            .await
            .map_err(|error| {
                ApiError::internal(format!("failed to publish Etna task input: {error}"))
            })?;
    }

    let plan = EngineExecutionPlan {
        etna: Some(job.request),
        proposals: Vec::new(),
        aggregate: None,
    };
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

fn registration_for_job(
    runtime: &raiko2_runtime::RuntimeManager,
    pair: &crate::config::ResolvedNetworkPair,
    request: &EtnaTaskRequest,
) -> Result<TaskRegistration, ApiError> {
    let key = PipelineKey::EtnaSgx;
    let route = key.route();
    let fingerprint = etna_fingerprint(
        runtime.environment(),
        runtime.namespace(),
        &pair.key,
        request,
    );
    let task_id = fingerprint.public_task_id();
    let metadata = TaskMetadata {
        network_pair: pair.key.clone(),
        network: pair.network.clone(),
        l1_network: pair.l1_network.clone(),
        proof_type: ProofType::Sgx,
        requested_proof_type: Some("sgx".to_owned()),
        prover_type: None,
        execution_mode: None,
        aggregate_requested: false,
        proposals: Vec::new(),
        etna: Some(EtnaTaskMetadata {
            environment: runtime.environment().to_owned(),
            namespace: runtime.namespace().to_owned(),
            request: request.clone(),
        }),
        aggregate_task_id: None,
        aggregate_request: None,
        aggregate_input_artifacts: Vec::new(),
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

async fn input_descriptor_is_current(
    runtime: &raiko2_runtime::RuntimeManager,
    pair: &str,
    input_ref: &str,
) -> Result<bool, ApiError> {
    let key = PipelineKey::EtnaSgx;
    let route = key.route();
    let internal =
        |error| ApiError::internal(format!("failed to check Etna input registration: {error}"));
    let Some(artifact) = runtime
        .get_proof_artifact(pair, key, route, input_ref)
        .await
        .map_err(internal)?
    else {
        return Ok(false);
    };
    runtime
        .proof_artifact_descriptor_is_current(pair, key, route, input_ref, &artifact.descriptor())
        .await
        .map_err(internal)
}
