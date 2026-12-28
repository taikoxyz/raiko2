//! End-to-end (in-process) API tests.
//!
//! These tests exercise the HTTP handlers + engine orchestration without relying on
//! external RPC endpoints. A minimal JSON-RPC server is spun up only for `/ready`.

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use raiko2_engine::{AggregationTaskRequest, Engine, ProposalTaskRequest, ProverTaskConfig};
use raiko2_pipeline::{PipelineKey, PipelineRoute};
use raiko2_primitives::Proof;
use raiko2_primitives_shasta::encode_proof_carry_data;
use raiko2_protocol_shasta::shasta::ProofCarryData;
use raiko2_prover::{
    Sp1FulfillmentStrategy, Sp1NetworkMode, Sp1NetworkSubmissionProgress,
    sp1_config::ExecutionMode as Sp1ExecutionMode,
};
use raiko2_runtime::{RunnerStatus, TaskRegistration};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

use super::app;
use super::fixture::{
    Sp1FixtureEngine, app_with_engine, app_with_observed_native_fixture_engine,
    app_with_observed_risc0_fixture_engine, app_with_risc0_fixture_engine, base_config,
    engine_observer, native_fixture_engine_for_pipeline, risc0_fixture_engine,
    risc0_fixture_engine_with_observer, sp1_fixture_engine, spawn_chain_id_rpc,
    state_with_observed_risc0_fixture_engine, state_with_observed_sp1_fixture_engine,
    unique_runtime_root,
};
use super::state::{AppState, StaticPipelineFactory};
use super::task_metadata::{
    ProposalTask, RuntimeMetadata, TaskMetadata, aggregate_task_ref, proposal_task_ref,
    publication_proof_artifact_refs,
};
use crate::config::{Config, ServerAclFeature, ServerAclKey};
use raiko2_runtime::test_support::{MemoryProofArtifactStore, RuntimeStore};
use raiko2_runtime::{ProofArtifactRegistration, RuntimeManager};

async fn read_json(res: axum::response::Response) -> (StatusCode, Value) {
    let status = res.status();
    let bytes = res
        .into_body()
        .collect()
        .await
        .expect("read response body")
        .to_bytes();
    let json: Value = serde_json::from_slice(&bytes).expect("parse JSON response");
    (status, json)
}

async fn read_text(res: axum::response::Response) -> (StatusCode, String) {
    let status = res.status();
    let bytes = res
        .into_body()
        .collect()
        .await
        .expect("read response body")
        .to_bytes();
    let body = String::from_utf8(bytes.to_vec()).expect("parse text response");
    (status, body)
}

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("build GET request");
    let res = app.clone().oneshot(req).await.expect("dispatch request");
    read_json(res).await
}

fn acl_key(id: &str, key: &str, allow: Vec<ServerAclFeature>) -> ServerAclKey {
    acl_key_with_rate_limit(id, key, allow, None)
}

fn acl_key_with_rate_limit(
    id: &str,
    key: &str,
    allow: Vec<ServerAclFeature>,
    rate_limit_per_minute: Option<u32>,
) -> ServerAclKey {
    ServerAclKey {
        id: id.to_string(),
        key: key.to_string(),
        allow,
        rate_limit_per_minute,
    }
}

async fn get_json_with_api_key(app: &Router, uri: &str, key: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .header("x-api-key", key)
        .body(Body::empty())
        .expect("build authenticated GET request");
    let res = app.clone().oneshot(req).await.expect("dispatch request");
    read_json(res).await
}

async fn get_text(app: &Router, uri: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("build GET request");
    let res = app.clone().oneshot(req).await.expect("dispatch request");
    read_text(res).await
}

async fn post_json(app: &Router, uri: &str, payload: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("build POST request");
    let res = app.clone().oneshot(req).await.expect("dispatch request");
    read_json(res).await
}

async fn post_json_with_api_key(
    app: &Router,
    uri: &str,
    key: &str,
    payload: Value,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-api-key", key)
        .body(Body::from(payload.to_string()))
        .expect("build authenticated POST request");
    let res = app.clone().oneshot(req).await.expect("dispatch request");
    read_json(res).await
}

async fn post_raw_json_text_with_optional_api_key(
    app: &Router,
    uri: &str,
    key: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(key) = key {
        builder = builder.header("x-api-key", key);
    }
    let req = builder
        .body(Body::from(body.to_string()))
        .expect("build raw POST request");
    let res = app.clone().oneshot(req).await.expect("dispatch request");
    read_text(res).await
}

async fn write_e2e_proof_artifact(
    state: &AppState,
    network_pair: &str,
    proof_ref: &str,
    pipeline_key: PipelineKey,
    route: PipelineRoute,
    proof: &Proof,
) -> String {
    let publication = state
        .runtime
        .publish_proof_artifact_bytes(
            network_pair,
            pipeline_key,
            route,
            proof_ref,
            &serde_json::to_vec(proof).expect("serialize proof"),
        )
        .await
        .expect("write proof artifact");
    let artifact = publication
        .try_object()
        .expect("proof publication should materialize content");
    state
        .runtime
        .upsert_proof_artifact(ProofArtifactRegistration {
            network_pair: network_pair.to_string(),
            proof_ref: proof_ref.to_string(),
            pipeline_key,
            route,
            proof_uri: artifact.proof_uri.clone(),
            content_hash: artifact.content_hash.clone(),
            generation: artifact.generation,
        })
        .await
        .expect("register proof artifact");
    artifact.proof_uri.clone()
}

fn set_prover_routes(config: &mut Config, routes: &str) {
    config
        .prover
        .apply_routes_override(&routes.parse().expect("valid prover routes"));
}

async fn drive_engine_to_idle<S>(engine: &Engine<S>)
where
    S: raiko2_pipeline::PipelineSpec + 'static,
    S::Prover: raiko2_prover::Prover<S::Backend, GuestInput = S::GuestInput>,
    S::Backend: raiko2_pipeline::ProverBackend,
    S::Provider: raiko2_provider::Provider,
{
    for _ in 0..32 {
        let progressed = engine.run_one("e2e").await.expect("run_one");
        if !progressed {
            return;
        }
    }
    panic!("engine did not drain after 32 steps");
}

fn v4_acl_app(keys: Vec<ServerAclKey>) -> Router {
    let mut config = base_config();
    config.server.acl.keys = keys;
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(
            RuntimeManager::new(unique_runtime_root("raiko2-e2e-v4-submit-acl"))
                .expect("runtime manager"),
        ),
    );
    app::build_router(state)
}

fn app_with_default_config(runtime_label: &str) -> Router {
    let state = AppState::from_parts(
        Arc::new(Config::default()),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(RuntimeManager::new(unique_runtime_root(runtime_label)).expect("runtime manager")),
    );
    app::build_router(state)
}

fn v4_submit_acl_app(rate_limit_per_minute: Option<u32>) -> Router {
    v4_acl_app(vec![acl_key_with_rate_limit(
        "submit",
        "submit-secret",
        vec![ServerAclFeature::ProverSubmit],
        rate_limit_per_minute,
    )])
}

fn v4_proposal_request() -> Value {
    json!({
        "proof_type": "risc0",
        "proposals": [
            {
                "proposal_id": 1,
                "last_anchor_block_number": 10,
                "l1_inclusion_block_number": 11,
                "l2_block_number_start": 20,
                "l2_block_number_end": 21
            }
        ]
    })
}

fn v4_sp1_proposal_request(proposal_id: u64) -> Value {
    v4_sp1_batch_request(proposal_id, proposal_id, false)
}

fn v4_sp1_batch_request(proposal_id_start: u64, proposal_id_end: u64, aggregate: bool) -> Value {
    v4_batch_request("sp1", proposal_id_start, proposal_id_end, aggregate)
}

fn v4_batch_request(
    proof_type: &str,
    proposal_id_start: u64,
    proposal_id_end: u64,
    aggregate: bool,
) -> Value {
    let proposals = (proposal_id_start..=proposal_id_end)
        .map(|proposal_id| {
            json!({
                "proposal_id": proposal_id,
                "last_anchor_block_number": proposal_id.saturating_sub(1),
                "l1_inclusion_block_number": proposal_id,
                "l2_block_number_start": proposal_id,
                "l2_block_number_end": proposal_id
            })
        })
        .collect::<Vec<_>>();
    json!({
        "proof_type": proof_type,
        "aggregate": aggregate,
        "proposals": proposals
    })
}

fn v4_sp1_aggregation_request(proposal_id_start: u64, proposal_id_end: u64) -> Value {
    v4_sp1_batch_request(proposal_id_start, proposal_id_end, true)
}

fn assert_v4_submit_data_has_root_task_only(body: &Value) -> &str {
    let task_id = body["data"]["task_id"].as_str().expect("v4 task_id");
    assert!(task_id.starts_with("task_"), "{body}");
    assert_eq!(task_id.len(), "task_".len() + 64, "{body}");
    assert!(
        task_id["task_".len()..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit()),
        "{body}"
    );
    assert!(body["data"].get("current_index").is_none(), "{body}");
    assert!(body["data"].get("proposals").is_none(), "{body}");
    assert!(body["data"].get("aggregate").is_none(), "{body}");
    task_id
}

/// Posts a request that must leave its root registered and returns the root task id.
async fn submit_v4(app: &Router, payload: Value) -> String {
    let (status, body) = post_json(app, "/v4/proof/proposal", payload).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["status"], "registered", "{body}");
    assert_v4_submit_data_has_root_task_only(&body).to_string()
}

async fn get_v4_task(app: &Router, task_id: &str) -> Value {
    let (status, mut body) = get_json(app, &format!("/v4/tasks/{task_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].take()
}

async fn assert_no_open_tasks(app: &Router, proof_type: &str) {
    let (status, body) = get_json(app, &format!("/v4/prover/status?proof_type={proof_type}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["clean"], true, "{body}");
}

fn v4_sp1_acl_app() -> (Router, Sp1FixtureEngine) {
    v4_sp1_acl_app_with_clear_rate_limit(None)
}

fn v4_sp1_acl_app_with_clear_rate_limit(
    clear_rate_limit_per_minute: Option<u32>,
) -> (Router, Sp1FixtureEngine) {
    let mut config = base_config();
    set_prover_routes(&mut config, "sp1/local");
    config.server.acl.keys = vec![
        acl_key(
            "submit",
            "submit-secret",
            vec![ServerAclFeature::ProverSubmit],
        ),
        acl_key_with_rate_limit(
            "clear",
            "clear-secret",
            vec![ServerAclFeature::ProverClear],
            clear_rate_limit_per_minute,
        ),
        acl_key("admin", "admin-secret", vec![ServerAclFeature::Admin]),
    ];

    let (state, engine) = state_with_observed_sp1_fixture_engine(config);
    (app::build_router(state), engine)
}

async fn complete_v4_sp1_proposal(
    app: &Router,
    engine: &Sp1FixtureEngine,
    proposal_id: u64,
) -> String {
    let proposal_payload = v4_sp1_proposal_request(proposal_id);

    let (status, first) = post_json_with_api_key(
        app,
        "/v4/proof/proposal",
        "submit-secret",
        proposal_payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["status"], "ok");
    assert_eq!(first["proof_type"], "sp1");
    assert_eq!(first["proposal_id_start"], proposal_id);
    assert_eq!(first["proposal_id_end"], proposal_id);
    let task_id = assert_v4_submit_data_has_root_task_only(&first).to_string();
    assert_eq!(first["data"]["status"], "registered");
    assert!(first["data"]["proof"].is_null(), "{first}");

    Box::pin(drive_engine_to_idle(engine)).await;

    let (status, completed) =
        post_json_with_api_key(app, "/v4/proof/proposal", "submit-secret", proposal_payload).await;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(
        assert_v4_submit_data_has_root_task_only(&completed),
        task_id
    );
    assert_eq!(completed["data"]["status"], "completed");
    assert_eq!(completed["data"]["proof"], "0xfixture-sp1-proof");
    task_id
}

async fn complete_v4_sp1_aggregation(
    app: &Router,
    engine: &Sp1FixtureEngine,
    proposal_id_start: u64,
    proposal_id_end: u64,
) {
    let aggregation_payload = v4_sp1_aggregation_request(proposal_id_start, proposal_id_end);

    let (status, first) = post_json_with_api_key(
        app,
        "/v4/proof/proposal",
        "submit-secret",
        aggregation_payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["status"], "ok");
    assert_eq!(first["proof_type"], "sp1");
    assert_eq!(first["proposal_id_start"], proposal_id_start);
    assert_eq!(first["proposal_id_end"], proposal_id_end);
    let task_id = assert_v4_submit_data_has_root_task_only(&first).to_string();
    assert_eq!(first["data"]["status"], "registered");
    assert!(first["data"]["proof"].is_null(), "{first}");

    Box::pin(drive_engine_to_idle(engine)).await;

    let (status, completed) = post_json_with_api_key(
        app,
        "/v4/proof/proposal",
        "submit-secret",
        aggregation_payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(
        assert_v4_submit_data_has_root_task_only(&completed),
        task_id
    );
    assert_eq!(completed["data"]["status"], "completed");
    assert_eq!(completed["data"]["proof"], "0xfixture-sp1-aggregation");
}

#[tokio::test]
async fn e2e_ready_ok_with_matching_chain_id() {
    let (l1_rpc, l1_handle) = match spawn_chain_id_rpc(1).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l1 rpc listener: {err}"),
    };
    let (l2_rpc, l2_handle) = match spawn_chain_id_rpc(167_001).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 rpc listener: {err}"),
    };

    let mut config = base_config();
    config.rpc.pairs[0].l1_rpc = Some(l1_rpc);
    config.rpc.pairs[0].l2_rpc = Some(l2_rpc);
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(
            RuntimeManager::new(unique_runtime_root("raiko2-e2e-ready-runtime"))
                .expect("runtime manager"),
        ),
    );
    let app = app::build_router(state);

    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["reth"]["ok"], true);
    assert_eq!(body["runtime"]["ok"], true);
    assert_eq!(body["queue"]["ok"], true);
    assert_eq!(body["prover"]["ok"], true);
    assert_eq!(body["accelerator"]["ok"], true);
    assert_eq!(body["workers"]["ok"], true);

    l1_handle.abort();
    l2_handle.abort();
}

#[tokio::test]
async fn e2e_v4_submit_requires_submit_acl_key() {
    let app = v4_submit_acl_app(None);

    let (status, body) =
        post_raw_json_text_with_optional_api_key(&app, "/v4/proof/proposal", None, "{not-json")
            .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("\"error\":\"unauthorized\""), "{body}");

    let (status, body) = post_json(&app, "/v4/proof/proposal", v4_proposal_request()).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"], "unauthorized");

    let (status, body) =
        post_json(&app, "/v4/proof/proposal", v4_sp1_aggregation_request(1, 1)).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"], "unauthorized");
}

#[tokio::test]
async fn e2e_removed_routes_are_not_registered() {
    let app = app_with_default_config("raiko2-e2e-removed-routes");

    for uri in ["/v3/proof/batch/shasta", "/proof/batch/shasta"] {
        let (status, body) = post_raw_json_text_with_optional_api_key(&app, uri, None, "{}").await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::NOT_FOUND, ""),
            "{uri}"
        );
    }

    let (status, body) = post_json(&app, "/v4/proof/proposal", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "error", "{body}");
    assert_eq!(body["error"], "missing_proof_type", "{body}");
}

#[tokio::test]
async fn e2e_v4_submit_is_open_when_acl_feature_is_disabled() {
    let app = v4_acl_app(vec![acl_key(
        "clear",
        "clear-secret",
        vec![ServerAclFeature::ProverClear],
    )]);

    let (status, body) = post_json(&app, "/v4/proof/proposal", v4_proposal_request()).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"], "unsupported_proof_type");

    assert_no_open_tasks(&app, "risc0").await;
}

#[tokio::test]
async fn e2e_v4_submit_rejects_unavailable_backend_without_registering_task() {
    let app = v4_submit_acl_app(None);

    let (status, body) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_proposal_request(),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"], "unsupported_proof_type");

    assert_no_open_tasks(&app, "risc0").await;
}

#[tokio::test]
async fn e2e_v4_proposal_rejects_multi_proposal_without_aggregation() {
    let (app, _engine) = v4_sp1_acl_app();

    let (status, body) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_sp1_batch_request(1, 2, false),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "error", "{body}");
    assert_eq!(body["error"], "invalid_request", "{body}");
    assert_eq!(
        body["message"], "aggregate=false requires exactly one proposal",
        "{body}"
    );

    assert_no_open_tasks(&app, "sp1").await;
}

#[tokio::test]
async fn e2e_v4_proposal_terminal_task_accepts_corrected_resubmission() {
    // A corrected resubmission with a different fingerprint (e.g. an L1 reorg changed
    // l1_inclusion_block_number) must get a new root task instead of wedging the proposal range with
    // a permanent request_conflict. The fixture engine stays quiescent until driven, so the task
    // stays `registered` until `clear` cancels it.
    let (app, _engine) = v4_sp1_acl_app();

    let original = json!({
        "proof_type": "sp1",
        "proposals": [
            {
                "proposal_id": 1,
                "last_anchor_block_number": 0,
                "l1_inclusion_block_number": 1,
                "l2_block_number_start": 1,
                "l2_block_number_end": 1
            }
        ]
    });

    // 1) Register the proposal task.
    let (status, first) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        original.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let original_task_id = assert_v4_submit_data_has_root_task_only(&first).to_string();
    assert_eq!(first["data"]["status"], "registered");

    // 2) Cancel it via clear -> task becomes terminal (Cancelled) but is NOT removed.
    let (status, cleared) = post_json_with_api_key(
        &app,
        "/v4/prover/clear",
        "clear-secret",
        json!({ "proof_type": "sp1" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    // Engine child tasks are not runtime_tasks rows, so the sp1-scoped clear cancels one root task.
    assert_eq!(cleared["data"]["cancelled"], 1, "{cleared}");
    let (status, task) = get_json_with_api_key(
        &app,
        &format!("/v4/tasks/{original_task_id}"),
        "submit-secret",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["data"]["status"], "cancelled", "{task}");

    // 3) Resubmit a corrected payload for the same slot: different l1_inclusion_block_number ->
    //    different fingerprint and therefore a different root task id.
    let corrected = json!({
        "proof_type": "sp1",
        "proposals": [
            {
                "proposal_id": 1,
                "last_anchor_block_number": 0,
                "l1_inclusion_block_number": 2,
                "l2_block_number_start": 1,
                "l2_block_number_end": 1
            }
        ]
    });
    let (status, replaced) =
        post_json_with_api_key(&app, "/v4/proof/proposal", "submit-secret", corrected).await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    let corrected_task_id = assert_v4_submit_data_has_root_task_only(&replaced);
    assert_ne!(corrected_task_id, original_task_id);
    assert_eq!(replaced["data"]["status"], "registered");
}

#[tokio::test]
async fn e2e_v4_proposal_completed_task_accepts_corrected_resubmission_with_new_task_id() {
    // Corrected proof input must not overwrite a completed proof, but it also must not be blocked by
    // the old completed row. The fingerprint-derived root task id gives the corrected payload a new
    // task while keeping the original completed task addressable.
    let (app, engine) = v4_sp1_acl_app();

    // Drive proposal (1,1) to completion (l1_inclusion_block_number = 1 in v4_sp1_proposal_request).
    let original_task_id = complete_v4_sp1_proposal(&app, &engine, 1).await;

    // Resubmit the same slot with a different l1_inclusion_block_number -> different fingerprint.
    let corrected = json!({
        "proof_type": "sp1",
        "proposals": [
            {
                "proposal_id": 1,
                "last_anchor_block_number": 0,
                "l1_inclusion_block_number": 999,
                "l2_block_number_start": 1,
                "l2_block_number_end": 1
            }
        ]
    });
    let (status, body) =
        post_json_with_api_key(&app, "/v4/proof/proposal", "submit-secret", corrected).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok", "{body}");
    let corrected_task_id = assert_v4_submit_data_has_root_task_only(&body);
    assert_ne!(corrected_task_id, original_task_id);
    assert_eq!(body["data"]["status"], "registered");
}

#[tokio::test]
async fn e2e_v4_aggregation_registers_missing_proposals_from_same_request() {
    let (app, engine) = v4_sp1_acl_app();

    let (status, body) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_sp1_aggregation_request(7, 8),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok");
    let task_id = assert_v4_submit_data_has_root_task_only(&body).to_string();
    assert_eq!(body["data"]["status"], "registered");

    Box::pin(drive_engine_to_idle(&engine)).await;

    let (status, completed) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_sp1_aggregation_request(7, 8),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(
        assert_v4_submit_data_has_root_task_only(&completed),
        task_id
    );
    assert_eq!(completed["data"]["status"], "completed");
    assert_eq!(completed["data"]["proof"], "0xfixture-sp1-aggregation");
}

#[tokio::test]
async fn e2e_v4_aggregation_endpoint_is_not_a_submit_route() {
    let (app, _engine) = v4_sp1_acl_app();

    let (status, _body) = post_raw_json_text_with_optional_api_key(
        &app,
        "/v4/proof/aggregation",
        Some("submit-secret"),
        &v4_sp1_aggregation_request(7, 7).to_string(),
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn e2e_v4_aggregation_completed_row_repeated_post_fast_returns() {
    // Proposal-side aggregation should poll by repeating the same batch request, matching the
    // proposal path's idempotency and requeue semantics.
    let (app, engine) = v4_sp1_acl_app();
    complete_v4_sp1_aggregation(&app, &engine, 5, 5).await;

    let (status, again) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_sp1_aggregation_request(5, 5),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_v4_submit_data_has_root_task_only(&again);
    assert_eq!(again["data"]["status"], "completed", "{again}");
    assert_eq!(
        again["data"]["proof"], "0xfixture-sp1-aggregation",
        "{again}"
    );
}

#[tokio::test]
async fn e2e_v4_submit_rate_limits_acl_key() {
    let app = v4_submit_acl_app(Some(1));

    let (first_status, _) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_proposal_request(),
    )
    .await;
    assert_ne!(first_status, StatusCode::TOO_MANY_REQUESTS);

    let (status, body) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_proposal_request(),
    )
    .await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"], "rate_limited");

    let (status, body) = post_json_with_api_key(
        &app,
        "/v4/proof/proposal",
        "submit-secret",
        v4_sp1_aggregation_request(1, 1),
    )
    .await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"], "rate_limited");
}

#[tokio::test]
async fn e2e_v4_native_proposal_and_aggregate_complete_from_fixture() {
    let mut config = base_config();
    set_prover_routes(&mut config, "native/local");
    let (app, engine) = app_with_observed_native_fixture_engine(config);
    let payload = json!({
        "proof_type": "native",
        "aggregate": true,
        "proposals": [{
            "proposal_id": 41455,
            "l1_inclusion_block_number": 26172029,
            "l2_block_number_start": 12556056,
            "l2_block_number_end": 12556247,
            "last_anchor_block_number": 26171960
        }]
    });

    let (status, first) = post_json(&app, "/v4/proof/proposal", payload.clone()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["proof_type"], "native");
    assert_eq!(first["data"]["status"], "registered");
    let task_id = assert_v4_submit_data_has_root_task_only(&first).to_string();

    drive_engine_to_idle(&engine).await;

    let (status, completed) = post_json(&app, "/v4/proof/proposal", payload).await;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["data"]["task_id"], task_id);
    assert_eq!(completed["data"]["status"], "completed", "{completed}");
    assert!(completed["data"]["proof"].as_str().is_some(), "{completed}");

    let (status, task) = get_json(&app, &format!("/v4/tasks/{task_id}")).await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["data"]["route"], "native/local");
    assert_eq!(task["data"]["status"], "completed");
}

#[tokio::test]
async fn e2e_v4_proposal_poll_and_task_lookup_complete_from_fixture() {
    let (app, engine) = v4_sp1_acl_app();
    let task_id = complete_v4_sp1_proposal(&app, &engine, 3).await;
    let task_path = format!("/v4/tasks/{task_id}");

    let (status, task) = get_json(&app, &task_path).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{task}");
    assert_eq!(task["error"], "unauthorized");

    let (status, task) = get_json_with_api_key(&app, &task_path, "clear-secret").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{task}");
    assert_eq!(task["error"], "forbidden");

    let (status, task) = get_json_with_api_key(&app, &task_path, "submit-secret").await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["status"], "ok");
    assert_eq!(task["data"]["task_id"], task_id);
    assert_eq!(task["data"]["status"], "completed");
    assert_eq!(task["data"]["proof"], "0xfixture-sp1-proof");

    let (status, task) = get_json_with_api_key(&app, &task_path, "admin-secret").await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["data"]["proof"], "0xfixture-sp1-proof");
}

#[tokio::test]
async fn e2e_v4_aggregation_status_and_clear_complete_from_fixture() {
    let (app, engine) = v4_sp1_acl_app();
    complete_v4_sp1_aggregation(&app, &engine, 3, 3).await;

    let (status, status_body) = get_json(&app, "/v4/prover/status?proof_type=sp1").await;
    assert_eq!(status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["status"], "ok");
    assert_eq!(status_body["proof_type"], "sp1");

    let (status, clear_body) = post_json(
        &app,
        "/v4/prover/clear",
        json!({
            "proof_type": "sp1"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{clear_body}");

    let (status, clear_body) = post_json_with_api_key(
        &app,
        "/v4/prover/clear",
        "submit-secret",
        json!({
            "proof_type": "sp1"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{clear_body}");

    let (status, clear_body) = post_json_with_api_key(
        &app,
        "/v4/prover/clear",
        "clear-secret",
        json!({
            "proof_type": "sp1"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{clear_body}");
    assert_eq!(clear_body["status"], "ok");
    assert_eq!(clear_body["proof_type"], "sp1");
    assert!(clear_body["data"].get("status").is_none());
    assert_eq!(clear_body["data"]["cancelled"], 0);
    assert_eq!(clear_body["data"]["failed"], 0);
}

#[tokio::test]
async fn e2e_v4_clear_rate_limits_acl_key() {
    let (app, _engine) = v4_sp1_acl_app_with_clear_rate_limit(Some(1));

    let payload = json!({ "proof_type": "sp1" });
    let (status, body) =
        post_json_with_api_key(&app, "/v4/prover/clear", "clear-secret", payload.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) =
        post_json_with_api_key(&app, "/v4/prover/clear", "clear-secret", payload).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"], "rate_limited");
}

#[tokio::test]
async fn e2e_v4_invalidate_artifacts_route_is_not_registered() {
    let (app, _engine) = v4_sp1_acl_app();
    let request = Request::builder()
        .method("POST")
        .uri("/v4/prover/invalidate-artifacts")
        .body(Body::empty())
        .expect("build removed-route request");
    let response = app
        .oneshot(request)
        .await
        .expect("dispatch removed-route request");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn e2e_ready_fails_when_l1_chain_id_mismatches() {
    let (l1_rpc, l1_handle) = match spawn_chain_id_rpc(11_155_111).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l1 rpc listener: {err}"),
    };
    let (l2_rpc, l2_handle) = match spawn_chain_id_rpc(167_001).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 rpc listener: {err}"),
    };

    let mut config = base_config();
    config.rpc.pairs[0].l1_rpc = Some(l1_rpc);
    config.rpc.pairs[0].l2_rpc = Some(l2_rpc);
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(
            RuntimeManager::new(unique_runtime_root("raiko2-e2e-ready-l1-mismatch-runtime"))
                .expect("runtime manager"),
        ),
    );
    let app = app::build_router(state);

    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "error");
    assert_eq!(body["reth"]["ok"], false);
    assert!(
        body["reth"]["error"]
            .as_str()
            .expect("reth error")
            .contains("l1 chain_id mismatch")
    );

    l1_handle.abort();
    l2_handle.abort();
}

#[tokio::test]
async fn e2e_ready_fails_after_runtime_begins_draining() {
    let (l1_rpc, l1_handle) = match spawn_chain_id_rpc(1).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l1 rpc listener: {err}"),
    };
    let (l2_rpc, l2_handle) = match spawn_chain_id_rpc(167_001).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 rpc listener: {err}"),
    };

    let mut config = base_config();
    config.rpc.pairs[0].l1_rpc = Some(l1_rpc);
    config.rpc.pairs[0].l2_rpc = Some(l2_rpc);
    let store: Arc<dyn RuntimeStore> = Arc::new(
        MemoryProofArtifactStore::new("test".into(), "ready-draining".into())
            .expect("memory artifact store"),
    );
    let runtime = Arc::new(RuntimeManager::with_store(store));
    let permit = runtime
        .acquire_submission_checkpoint_permit()
        .expect("pre-drain checkpoint permit");
    runtime.start_draining();
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::clone(&runtime),
    );
    let app = app::build_router(state);

    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "error");
    assert_eq!(body["runtime"]["ok"], false);
    assert!(
        body["runtime"]["error"]
            .as_str()
            .expect("runtime error")
            .contains("runtime is draining")
    );
    assert_eq!(body["reth"]["ok"], true);
    assert_eq!(body["queue"]["ok"], true);
    assert_eq!(body["prover"]["ok"], true);

    drop(permit);
    runtime.begin_draining().await;
    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["runtime"]["ok"], false);

    l1_handle.abort();
    l2_handle.abort();
}

#[tokio::test]
async fn e2e_ready_fails_when_l2_witness_chain_id_mismatches() {
    let (l1_rpc, l1_handle) = match spawn_chain_id_rpc(1).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l1 rpc listener: {err}"),
    };
    let (l2_rpc, l2_handle) = match spawn_chain_id_rpc(167_001).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 rpc listener: {err}"),
    };
    let (l2_witness_rpc, l2_witness_handle) = match spawn_chain_id_rpc(167_013).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 witness rpc listener: {err}"),
    };

    let mut config = base_config();
    config.rpc.pairs[0].l1_rpc = Some(l1_rpc);
    config.rpc.pairs[0].l2_rpc = Some(l2_rpc);
    config.rpc.pairs[0].l2_witness_rpc = Some(l2_witness_rpc);
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(
            RuntimeManager::new(unique_runtime_root("raiko2-e2e-ready-l2-witness-runtime"))
                .expect("runtime manager"),
        ),
    );
    let app = app::build_router(state);

    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "error");
    assert_eq!(body["reth"]["ok"], false);
    assert!(
        body["reth"]["error"]
            .as_str()
            .expect("reth error")
            .contains("l2_witness chain_id mismatch")
    );

    l1_handle.abort();
    l2_handle.abort();
    l2_witness_handle.abort();
}

#[tokio::test]
async fn e2e_ready_fails_when_sp1_verification_is_disabled() {
    let (l1_rpc, l1_handle) = match spawn_chain_id_rpc(1).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l1 rpc listener: {err}"),
    };
    let (l2_rpc, l2_handle) = match spawn_chain_id_rpc(167_001).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 rpc listener: {err}"),
    };

    let mut config = base_config();
    config.rpc.pairs[0].l1_rpc = Some(l1_rpc);
    config.rpc.pairs[0].l2_rpc = Some(l2_rpc);
    set_prover_routes(&mut config, "sp1/local");
    config.prover.sp1.verify = false;
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(
            RuntimeManager::new(unique_runtime_root("raiko2-e2e-ready-sp1-verify-runtime"))
                .expect("runtime manager"),
        ),
    );
    let app = app::build_router(state);

    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "error");
    assert_eq!(body["prover"]["ok"], false);
    let prover_error = body["prover"]["error"].as_str().expect("prover error");
    assert!(
        prover_error.contains("prover.sp1.verify must be true when prover.sp1.mode=prove"),
        "unexpected prover error: {prover_error}"
    );

    l1_handle.abort();
    l2_handle.abort();
}

#[tokio::test]
async fn e2e_ready_checks_sp1_when_risc0_local_is_enabled() {
    let (l1_rpc, l1_handle) = match spawn_chain_id_rpc(1).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l1 rpc listener: {err}"),
    };
    let (l2_rpc, l2_handle) = match spawn_chain_id_rpc(167_001).await {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("bind mock l2 rpc listener: {err}"),
    };

    let mut config = base_config();
    config.rpc.pairs[0].l1_rpc = Some(l1_rpc);
    config.rpc.pairs[0].l2_rpc = Some(l2_rpc);
    set_prover_routes(&mut config, "risc0/local,sp1/local");
    config.prover.sp1.verify = false;
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::new(
            RuntimeManager::new(unique_runtime_root("raiko2-e2e-ready-multi-zk-runtime"))
                .expect("runtime manager"),
        ),
    );
    let app = app::build_router(state);

    let (status, body) = get_json(&app, "/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "error");
    assert_eq!(body["prover"]["ok"], false);
    let prover_error = body["prover"]["error"].as_str().expect("prover error");
    assert!(
        prover_error.contains("configured proving capabilities are invalid"),
        "unexpected prover error: {prover_error}"
    );
    assert!(
        prover_error.contains("prover.sp1.verify must be true when prover.sp1.mode=prove"),
        "unexpected prover error: {prover_error}"
    );

    l1_handle.abort();
    l2_handle.abort();
}

#[tokio::test]
async fn e2e_shasta_disabled_route_wins_over_registered_fixture_pipeline() {
    let mut config = base_config();
    set_prover_routes(&mut config, "sp1/local");
    let engine = risc0_fixture_engine(json!({}));
    let app = app_with_risc0_fixture_engine(config, engine);

    let (status, body) = post_json(&app, "/v4/proof/proposal", v4_proposal_request()).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "error", "{body}");
    assert_eq!(body["error"], "unsupported_proof_type", "{body}");
    assert_eq!(body["message"], "proof_type=risc0 is not supported");
    assert_no_open_tasks(&app, "risc0").await;
}

#[tokio::test]
async fn e2e_v4_submit_rejects_unknown_proof_types_and_fields() {
    let app = app_with_risc0_fixture_engine(base_config(), risc0_fixture_engine(json!({})));
    let mut unknown_field = v4_proposal_request();
    unknown_field["proposals"][0]["unexpected_proposal_field"] = json!(true);

    for (payload, error, message) in [
        (
            v4_batch_request("boundless", 3, 3, false),
            "invalid_proof_type",
            "unknown variant",
        ),
        (
            unknown_field,
            "invalid_request",
            "unexpected_proposal_field",
        ),
    ] {
        let (status, body) = post_json(&app, "/v4/proof/proposal", payload).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "error", "{body}");
        assert_eq!(body["error"], error, "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|text| text.contains(message)),
            "{body}"
        );
    }
    assert_no_open_tasks(&app, "risc0").await;
}

#[tokio::test]
async fn e2e_v4_task_id_is_scoped_to_runtime_namespace() {
    let mut task_ids = Vec::new();
    for _ in 0..2 {
        let app = app_with_risc0_fixture_engine(base_config(), risc0_fixture_engine(json!({})));
        task_ids.push(submit_v4(&app, v4_batch_request("risc0", 3, 3, false)).await);
    }

    assert_ne!(task_ids[0], task_ids[1]);
}

#[tokio::test]
async fn e2e_v4_risc0_task_completes_after_single_proposal_task() {
    let (app, engine) = app_with_observed_risc0_fixture_engine(base_config());
    let task_id = submit_v4(&app, v4_batch_request("risc0", 3, 3, false)).await;

    let ran = engine.run_one("e2e-worker").await.expect("run one task");
    assert!(ran, "expected proposal task to run");

    let task = get_v4_task(&app, &task_id).await;
    assert_eq!(task["route"], "risc0/local");
    assert_eq!(task["prover_type"], "local");
    assert_eq!(task["network"], "taiko_dev");
    assert_eq!(task["l1_network"], "ethereum");
    assert_eq!(task["status"], "completed");
    assert!(task["current_index"].is_null(), "{task}");
    assert!(task.get("error").is_none(), "{task}");
    assert_eq!(task["proposals"][0]["status"], "completed");
    assert!(
        task["proposals"][0].get("runtime").is_none(),
        "unexpected per-proposal runtime while engine state is present: {task}"
    );
}

#[tokio::test]
async fn e2e_v4_repeated_post_recovers_stale_runtime_progress_after_restart() {
    let (state, _engine) = state_with_observed_risc0_fixture_engine(base_config());
    let app = app::build_router(state.clone());
    let payload = v4_batch_request("risc0", 3, 3, false);
    let task_id = submit_v4(&app, payload.clone()).await;

    let mut record = state
        .runtime
        .get_task(&task_id)
        .await
        .expect("read task")
        .expect("task exists");
    let mut metadata: TaskMetadata =
        serde_json::from_value(record.metadata.clone()).expect("deserialize metadata");
    metadata.runtime.active_stage = Some("prove".to_string());
    metadata.runtime.last_event = Some("started:engine-3".to_string());
    record.metadata = serde_json::to_value(metadata).expect("serialize metadata");
    state
        .runtime
        .upsert_task(&record)
        .await
        .expect("upsert task");

    let restarted_engine = risc0_fixture_engine_with_observer(
        json!({}),
        Some(engine_observer(
            Arc::clone(&state.runtime),
            PipelineKey::ShastaRisc0.route(),
        )),
    );
    let mut factory = StaticPipelineFactory::default();
    factory.insert(
        "taiko_dev/ethereum".to_string(),
        PipelineKey::ShastaRisc0,
        Arc::new(restarted_engine.clone()),
    );
    let restarted_app = app::build_router(AppState::from_parts(
        Arc::clone(&state.config),
        Arc::new(factory),
        Arc::clone(&state.runtime),
    ));

    let (status, second) = post_json(&restarted_app, "/v4/proof/proposal", payload).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["data"]["status"], "work_in_progress");
    assert_eq!(second["data"]["task_id"], task_id);

    drive_engine_to_idle(&restarted_engine).await;

    let task = get_v4_task(&restarted_app, &task_id).await;
    assert_eq!(task["status"], "completed");
}

#[tokio::test]
async fn e2e_v4_registered_root_completes_with_another_roots_proposal() {
    let (state, engine) = state_with_observed_risc0_fixture_engine(base_config());
    let app = app::build_router(state.clone());
    let task_id = submit_v4(&app, v4_batch_request("risc0", 3, 3, false)).await;
    let record = state
        .runtime
        .get_task(&task_id)
        .await
        .expect("read task")
        .expect("task exists");
    state
        .runtime
        .register_task(TaskRegistration {
            task_id: "task_orphan_registered".to_string(),
            pipeline_key: record.pipeline_key,
            route: record.route,
            task_kind: record.task_kind,
            network_pair: record.network_pair,
            artifact_refs: record.artifact_refs,
            metadata: record.metadata,
            request_fingerprint: "orphan-registered".to_string(),
        })
        .await
        .expect("register orphan task");

    drive_engine_to_idle(&engine).await;

    let task = get_v4_task(&app, "task_orphan_registered").await;
    assert_eq!(task["status"], "completed");
}

#[tokio::test]
async fn e2e_v4_repeated_post_recovers_failed_root_before_remote_submission() {
    for (last_proposal_id, aggregate) in [(3, false), (4, true)] {
        let mut config = base_config();
        set_prover_routes(&mut config, "sp1/local");
        let engine = sp1_fixture_engine(json!({}));
        let state = app_with_engine(config, "taiko_dev/ethereum", PipelineKey::ShastaSp1, engine);
        let app = app::build_router(state.clone());
        let payload = v4_sp1_batch_request(3, last_proposal_id, aggregate);
        let task_id = submit_v4(&app, payload.clone()).await;

        let mut failed = state
            .runtime
            .get_task(&task_id)
            .await
            .expect("get registered task")
            .expect("registered task");
        failed.runner_status = RunnerStatus::Failed;
        failed.error = Some("fixture failed".to_string());
        state
            .runtime
            .upsert_task(&failed)
            .await
            .expect("store failed task fixture");

        assert_eq!(submit_v4(&app, payload).await, task_id);
    }
}

#[tokio::test]
async fn e2e_metrics_endpoint_exposes_key_metric_families() {
    let (app, engine) = app_with_observed_risc0_fixture_engine(base_config());
    let request = v4_batch_request("risc0", 7, 7, false);
    submit_v4(&app, request.clone()).await;

    drive_engine_to_idle(&engine).await;

    let (status, duplicate) = post_json(&app, "/v4/proof/proposal", request).await;
    assert_eq!(status, StatusCode::OK, "{duplicate}");

    let (status, body) = get_text(&app, "/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("raiko2_request_registrations_total"),
        "{body}"
    );
    assert!(
        body.contains("raiko2_stage_task_duration_seconds_bucket"),
        "{body}"
    );
    assert!(
        body.contains(
            "raiko2_duplicate_requests_total{aggregate=\"false\",pair=\"taiko_dev/ethereum\",proof_type=\"risc0\",route=\"risc0/local\",runner_status=\"completed\"}"
        ),
        "{body}"
    );
}

#[tokio::test]
async fn e2e_v4_clear_requires_a_clear_or_admin_key() {
    let payload = json!({ "proof_type": "sp1" });
    let app = app_with_risc0_fixture_engine(base_config(), risc0_fixture_engine(json!({})));
    let (status, body) = post_json(&app, "/v4/prover/clear", payload.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "not_found", "{body}");

    let (app, _engine) = v4_sp1_acl_app();
    for (key, expected) in [
        ("wrong", StatusCode::UNAUTHORIZED),
        ("submit-secret", StatusCode::FORBIDDEN),
        ("clear-secret", StatusCode::OK),
        ("admin-secret", StatusCode::OK),
    ] {
        let (status, body) =
            post_json_with_api_key(&app, "/v4/prover/clear", key, payload.clone()).await;
        assert_eq!(status, expected, "{key}: {body}");
    }
}

#[tokio::test]
async fn e2e_v4_aggregate_reuses_cached_proposal_proof() {
    let mut config = base_config();
    set_prover_routes(&mut config, "sp1/local");
    let (state, engine) = state_with_observed_sp1_fixture_engine(config);
    let proposal_request = ProposalTaskRequest {
        proposal_id: 3,
        l2_block_range: Some(raiko2_primitives::L2BlockRange { start: 3, end: 3 }),
        l1_inclusion_block_number: 3,
        last_anchor_block_number: 2,
        checkpoint: None,
        blob_proof_type: None,
        prover: None,
        graffiti: None,
        prover_config: ProverTaskConfig::default(),
    };
    let proof_ref = proposal_task_ref(PipelineKey::ShastaSp1, &proposal_request);
    let carry = ProofCarryData {
        chain_id: 167_001,
        ..ProofCarryData::default()
    };
    let proof = Proof {
        proof: Some("0xcached-sp1-proof".to_string()),
        input: Some(alloy_primitives::B256::ZERO),
        uuid: Some("fixture-sp1-vk".to_string()),
        extra_data: Some(encode_proof_carry_data(&carry).expect("encode proof carry data")),
        ..Proof::default()
    };
    let proof_uri = write_e2e_proof_artifact(
        &state,
        "taiko_dev/ethereum",
        &proof_ref,
        PipelineKey::ShastaSp1,
        PipelineKey::ShastaSp1.route(),
        &proof,
    )
    .await;

    let app = app::build_router(state);
    let task_id = submit_v4(&app, v4_sp1_aggregation_request(3, 3)).await;

    assert!(
        engine
            .run_one("e2e")
            .await
            .expect("recover cached proposal")
    );
    assert!(engine.run_one("e2e").await.expect("run aggregate"));
    assert!(
        !engine.run_one("e2e").await.expect("queue drained"),
        "cached proposal recovery and aggregation should drain the canonical graph"
    );

    let task = get_v4_task(&app, &task_id).await;
    assert_eq!(task["status"], "completed", "{task}");
    assert_eq!(task["proposals"][0]["status"], "completed");
    assert_eq!(task["aggregate"]["status"], "completed");
    assert_eq!(task["proof"], "0xfixture-sp1-aggregation");
    assert_eq!(task["proposals"][0]["proof_ref"], proof_ref);
    assert_eq!(task["proposals"][0]["proof_uri"], proof_uri);
    assert_eq!(task["proof_ref"], task["aggregate"]["proof_ref"]);
    assert_eq!(task["proof_uri"], task["aggregate"]["proof_uri"]);
}

#[tokio::test]
async fn e2e_v4_rejects_sp1_config_the_hosted_api_does_not_serve() {
    let cases: [(&str, fn(&mut Config), &str); 3] = [
        (
            "sp1/local",
            |config| config.prover.sp1.mode = Sp1ExecutionMode::Execute,
            "sp1.mode=execute is not supported by the proof API",
        ),
        (
            "sp1/local",
            |config| config.prover.sp1.verify = false,
            "sp1.mode=prove requires sp1.verify=true on the hosted API",
        ),
        (
            "sp1/network",
            |_| {},
            "sp1 network verification is not enabled for network pair taiko_dev/ethereum",
        ),
    ];
    for (route, change, message) in cases {
        let mut config = base_config();
        set_prover_routes(&mut config, route);
        change(&mut config);
        let engine = sp1_fixture_engine(json!({}));
        let app = app::build_router(app_with_engine(
            config,
            "taiko_dev/ethereum",
            PipelineKey::ShastaSp1,
            engine,
        ));

        let (status, body) =
            post_json(&app, "/v4/proof/proposal", v4_sp1_proposal_request(3)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "error", "{body}");
        assert_eq!(body["error"], "invalid_request", "{body}");
        assert_eq!(body["message"], message);
    }
}

#[tokio::test]
async fn e2e_v4_accepts_sp1_network_when_the_pair_has_a_verifier() {
    let mut config = base_config();
    set_prover_routes(&mut config, "sp1/network");
    config.rpc.pairs[0].sp1_verifier_rpc_url = Some("https://verifier.example.com".to_string());
    config.rpc.pairs[0].sp1_verifier_address =
        Some("0x0000000000000000000000000000000000000001".to_string());
    let engine = sp1_fixture_engine(json!({}));
    let app = app::build_router(app_with_engine(
        config,
        "taiko_dev/ethereum",
        PipelineKey::ShastaSp1,
        engine,
    ));

    let task_id = submit_v4(&app, v4_sp1_proposal_request(3)).await;

    let task = get_v4_task(&app, &task_id).await;
    assert_eq!(task["route"], "sp1/network");
    assert_eq!(task["prover_type"], "network");
}

#[tokio::test]
async fn e2e_v4_sgx_proposal_and_aggregate_use_the_enabled_route() {
    let mut config = base_config();
    set_prover_routes(&mut config, "sgx/remote");
    let engine = native_fixture_engine_for_pipeline(PipelineKey::ShastaSgx, None);
    let app = app::build_router(app_with_engine(
        config,
        "taiko_dev/ethereum",
        PipelineKey::ShastaSgx,
        engine,
    ));

    for (last_proposal_id, aggregate) in [(3, false), (4, true)] {
        let payload = v4_batch_request("sgx", 3, last_proposal_id, aggregate);
        let task_id = submit_v4(&app, payload).await;
        assert_eq!(get_v4_task(&app, &task_id).await["route"], "sgx/remote");
    }
}

#[tokio::test]
async fn e2e_task_status_falls_back_to_runtime_metadata_without_mutating_runtime_store() {
    let mut config = base_config();
    set_prover_routes(&mut config, "sp1/network");
    let engine = sp1_fixture_engine(json!({}));
    let state = app_with_engine(config, "taiko_dev/ethereum", PipelineKey::ShastaSp1, engine);
    let app = app::build_router(state.clone());

    let proposal_request = ProposalTaskRequest {
        proposal_id: 3,
        l2_block_range: Some(raiko2_primitives::L2BlockRange { start: 3, end: 3 }),
        l1_inclusion_block_number: 1,
        last_anchor_block_number: 0,
        checkpoint: None,
        blob_proof_type: None,
        prover: None,
        graffiti: None,
        prover_config: Default::default(),
    };
    let proposal_ref = proposal_task_ref(PipelineKey::ShastaSp1, &proposal_request);
    let mut metadata = TaskMetadata {
        aggregate_input_artifacts: Vec::new(),
        execution_mode: None,
        etna: None,
        network_pair: "taiko_dev/ethereum".to_string(),
        network: "taiko_dev".to_string(),
        l1_network: "ethereum".to_string(),
        proof_type: raiko2_primitives::ProofType::Sp1,
        requested_proof_type: None,
        prover_type: None,
        aggregate_requested: false,
        proposals: vec![ProposalTask {
            proposal_id: 3,
            checkpoint: None,
            l1_inclusion_block_number: 1,
            l2_block_numbers: vec![3],
            last_anchor_block_number: 0,
            task_id: proposal_ref.clone(),
            request: proposal_request,
        }],
        aggregate_task_id: None,
        aggregate_request: None,
        runtime: RuntimeMetadata {
            active_stage: Some("prove".to_string()),
            last_event: Some("submission_registered".to_string()),
            ..Default::default()
        },
    };
    let updated_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs() as i64;
    metadata
        .upsert_proposal_sp1_network_runtime(
            &proposal_ref,
            &Sp1NetworkSubmissionProgress {
                provider_request_id: "0x1234".to_string(),
                submitted_at: 123_000,
                network_mode: Sp1NetworkMode::Reserved,
                fulfillment_strategy: Sp1FulfillmentStrategy::Reserved,
                skip_simulation: false,
                cycle_limit: 1_000_000,
                timeout_secs: 123_456 - 123_000,
                attempt: 2,
                max_price_per_pgu: None,
                auction_timeout_secs: None,
            },
            updated_at,
        )
        .expect("persist canonical SP1 progress");
    let aggregate_request = AggregationTaskRequest {
        request_id: "aggregate-request".to_string(),
        proposal_ids: vec![3],
        prover_config: ProverTaskConfig::default(),
    };
    metadata.aggregate_requested = true;
    metadata.aggregate_task_id = Some(aggregate_task_ref(
        PipelineKey::ShastaSp1,
        &aggregate_request,
    ));
    metadata.aggregate_request = Some(aggregate_request);
    metadata
        .upsert_aggregate_sp1_network_runtime(
            &Sp1NetworkSubmissionProgress {
                provider_request_id: "0xaggregate".to_string(),
                submitted_at: 223_000,
                network_mode: Sp1NetworkMode::Reserved,
                fulfillment_strategy: Sp1FulfillmentStrategy::Reserved,
                skip_simulation: false,
                cycle_limit: 1_000_000,
                timeout_secs: 223_456 - 223_000,
                attempt: 1,
                max_price_per_pgu: None,
                auction_timeout_secs: None,
            },
            updated_at,
        )
        .expect("persist aggregate SP1 progress");
    let artifact_refs = publication_proof_artifact_refs(&metadata, PipelineKey::ShastaSp1);

    state
        .runtime
        .register_task(TaskRegistration {
            task_id: "task_runtime_fallback".to_string(),
            pipeline_key: PipelineKey::ShastaSp1,
            route: "sp1/network".parse::<PipelineRoute>().expect("parse route"),
            task_kind: "hoodi_batch".to_string(),
            network_pair: "taiko_dev/ethereum".into(),
            artifact_refs,
            metadata: serde_json::to_value(metadata).expect("serialize metadata"),
            request_fingerprint: "task-runtime-fallback".into(),
        })
        .await
        .expect("register task");

    let mut record = state
        .runtime
        .get_task("task_runtime_fallback")
        .await
        .expect("read task")
        .expect("task exists");
    record.updated_at = updated_at;
    state
        .runtime
        .upsert_task(&record)
        .await
        .expect("upsert task");

    let (status, res) = get_json(&app, "/v4/tasks/task_runtime_fallback").await;
    assert_eq!(status, StatusCode::OK, "{res}");
    assert_eq!(res["data"]["route"], "sp1/network");
    assert_eq!(res["data"]["status"], "proving");
    assert_eq!(res["data"]["runtime"]["runner_status"], "allocated");
    assert_eq!(res["data"]["runtime"]["active_stage"], "prove");
    assert_eq!(
        res["data"]["runtime"]["last_event"],
        "submission_registered"
    );
    assert_eq!(res["data"]["runtime"]["engine_state_present"], false);
    assert_eq!(res["data"]["proposals"][0]["status"], "proving");
    assert_eq!(
        res["data"]["proposals"][0]["runtime"]["provider_request_id"],
        "0x1234"
    );

    assert_eq!(
        res["data"]["proposals"][0]["runtime"]["submitted_at"],
        123000
    );
    assert_eq!(res["data"]["proposals"][0]["runtime"]["expires_at"], 123456);
    assert_eq!(
        res["data"]["proposals"][0]["runtime"]["sp1_network_mode"],
        "reserved"
    );
    assert_eq!(res["data"]["aggregate"]["runtime"]["sp1_timeout_secs"], 456);

    assert_eq!(
        res["data"]["proposals"][0]["runtime"]["engine_state_present"],
        false
    );
    assert_eq!(
        res["data"]["aggregate"]["runtime"]["provider_request_id"],
        "0xaggregate"
    );

    let runtime_task = state
        .runtime
        .get_task("task_runtime_fallback")
        .await
        .expect("read runtime task")
        .expect("runtime task exists");
    assert_eq!(runtime_task.runner_status, RunnerStatus::Allocated);
}

#[tokio::test]
async fn e2e_completed_task_recovers_root_proof_from_artifact_store() {
    let config = base_config();
    let engine = risc0_fixture_engine(json!({}));
    let state = app_with_engine(
        config,
        "taiko_dev/ethereum",
        PipelineKey::ShastaRisc0,
        engine,
    );
    let app = app::build_router(state.clone());

    let proposal_request = ProposalTaskRequest {
        proposal_id: 3,
        l2_block_range: Some(raiko2_primitives::L2BlockRange { start: 3, end: 3 }),
        l1_inclusion_block_number: 1,
        last_anchor_block_number: 0,
        checkpoint: None,
        blob_proof_type: None,
        prover: None,
        graffiti: None,
        prover_config: Default::default(),
    };
    let proof_ref = proposal_task_ref(PipelineKey::ShastaRisc0, &proposal_request);
    let metadata = TaskMetadata {
        aggregate_input_artifacts: Vec::new(),
        execution_mode: None,
        etna: None,
        network_pair: "taiko_dev/ethereum".to_string(),
        network: "taiko_dev".to_string(),
        l1_network: "ethereum".to_string(),
        proof_type: raiko2_primitives::ProofType::Risc0,
        requested_proof_type: None,
        prover_type: None,
        aggregate_requested: false,
        proposals: vec![ProposalTask {
            proposal_id: 3,
            checkpoint: None,
            l1_inclusion_block_number: 1,
            l2_block_numbers: vec![3],
            last_anchor_block_number: 0,
            task_id: proof_ref.clone(),
            request: proposal_request,
        }],
        aggregate_task_id: None,
        aggregate_request: None,
        runtime: RuntimeMetadata {
            last_event: Some("completed".to_string()),
            ..Default::default()
        },
    };
    let artifact_refs = publication_proof_artifact_refs(&metadata, PipelineKey::ShastaRisc0);

    state
        .runtime
        .register_task(TaskRegistration {
            task_id: "task_persisted_proof".to_string(),
            pipeline_key: PipelineKey::ShastaRisc0,
            route: "risc0/local".parse::<PipelineRoute>().expect("parse route"),
            task_kind: "hoodi_batch".to_string(),
            network_pair: "taiko_dev/ethereum".into(),
            artifact_refs,
            metadata: serde_json::to_value(metadata).expect("serialize metadata"),
            request_fingerprint: "task-persisted-proof".into(),
        })
        .await
        .expect("register task");

    let mut record = state
        .runtime
        .get_task("task_persisted_proof")
        .await
        .expect("read task")
        .expect("task exists");
    let proof = raiko2_primitives::Proof {
        proof: Some("0xpersisted-proof".to_string()),
        ..Default::default()
    };
    let proof_uri = write_e2e_proof_artifact(
        &state,
        "taiko_dev/ethereum",
        &proof_ref,
        record.pipeline_key,
        record.route,
        &proof,
    )
    .await;
    record.runner_status = RunnerStatus::Completed;
    record.proof_uri = Some(proof_uri);
    state
        .runtime
        .upsert_task(&record)
        .await
        .expect("upsert task");

    let (status, res) = get_json(&app, "/v4/tasks/task_persisted_proof").await;
    assert_eq!(status, StatusCode::OK, "{res}");
    assert_eq!(res["data"]["status"], "completed");
    assert_eq!(res["data"]["proof"], "0xpersisted-proof");
}

#[tokio::test]
async fn e2e_risc0_mock_failure_propagates_guest_error_to_status_and_runtime() {
    let engine = risc0_fixture_engine(json!({
        "shasta_data_sources": [{
            "tx_data_from_calldata": [],
            "tx_data_from_blob": [vec![0; 32]],
            "blob_commitments": [],
            "blob_proofs": [],
            "is_forced_inclusion": false
        }]
    }));
    let state = app_with_engine(
        base_config(),
        "taiko_dev/ethereum",
        PipelineKey::ShastaRisc0,
        engine.clone(),
    );
    let app = app::build_router(state.clone());
    let task_id = submit_v4(&app, v4_batch_request("risc0", 3, 3, false)).await;

    drive_engine_to_idle(&engine).await;

    let task = get_v4_task(&app, &task_id).await;
    assert_eq!(task["status"], "failed");
    let error = task["error"].as_str().expect("error message");
    assert!(error.contains("RISC0 proposal mock execution failed"));
    assert!(error.contains("proposal mode blob usage verification failed"));
    assert!(
        task.get("proof").is_none(),
        "unexpected proof in failure response: {task}"
    );

    let runtime_task = state
        .runtime
        .get_task(&task_id)
        .await
        .expect("read runtime task")
        .expect("runtime task exists");
    assert_eq!(runtime_task.runner_status, RunnerStatus::Allocated);
    assert_eq!(runtime_task.error, None);
}
