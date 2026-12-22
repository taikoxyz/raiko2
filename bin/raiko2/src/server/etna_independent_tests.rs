//! Independent HTTP boundary regressions; no network, main(), dotenv or backend calls.

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use raiko2_pipeline::forks::etna::EtnaHostRequest;
use raiko2_runtime::RuntimeManager;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{AppState, app, state::StaticPipelineFactory};
use crate::config::{Config, ServerAclFeature, ServerAclKey};

fn empty_service(require_auth: bool) -> (Router, Arc<RuntimeManager>) {
    let mut config = Config::default();
    if require_auth {
        config.server.acl.keys.push(ServerAclKey {
            id: "independent-client".into(),
            key: "test-only-client-key".into(),
            allow: vec![ServerAclFeature::ProverSubmit],
            rate_limit_per_minute: None,
        });
    }
    let runtime = Arc::new(
        RuntimeManager::new_memory("independent-tests".into(), uuid::Uuid::new_v4().to_string())
            .expect("memory runtime"),
    );
    let state = AppState::from_parts(
        Arc::new(config),
        Arc::new(StaticPipelineFactory::default()),
        Arc::clone(&runtime),
    );
    (app::build_router(state), runtime)
}

fn compact_job() -> Value {
    let hash = format!("0x{}", "11".repeat(32));
    let value = json!({
        "schema": "raiko2-etna-host-request-v1",
        "statement": {
            "l1_chain_id": "0x7e7e", "l2_chain_id": "0x28c59",
            "inbox": format!("0x{}", "22".repeat(20)), "generation": "0x0",
            "parent_hash": hash, "parent_comet_hash": hash, "config_hash": hash,
            "input": {"parent_height": "0x2", "last_height": "0x3",
                "last_block_hash": hash, "last_comet_hash": hash,
                "last_state_root": hash, "l1_reference_block_number": "0x10"},
            "l1_reference_block_hash": hash,
            "blob_hashes": ["0x010657f37554c781402a22917dee2f75def7ab966d7b770905398eba3c444014"],
            "cut_leaves": []
        },
        "original_blobs": [format!("0x{}", "00".repeat(131_072))],
        "expected_statement_hash": hash
    });
    let mut job: EtnaHostRequest = serde_json::from_value(value).expect("typed compact fixture");
    job.statement.config_hash = operator_profile(0x44).policy().chain.config_hash();
    job.expected_statement_hash = job
        .statement
        .as_statement()
        .try_digest()
        .expect("statement digest");
    job.validate(64).expect("fixture is structurally valid");
    serde_json::to_value(job).expect("compact fixture JSON")
}

fn proposal() -> Value {
    json!({"proof_type":"sgx", "proposals":[{
        "proposal_id":3, "l1_inclusion_block_number":16,
        "l2_block_number_start":3, "l2_block_number_end":3,
        "last_anchor_block_number":15
    }]})
}

async fn post(app: Router, path: &str, body: String, key: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::post(path).header("content-type", "application/json");
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    let response = app
        .oneshot(request.body(Body::from(body)).expect("request"))
        .await
        .expect("dispatch");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("response bytes");
    let payload = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&bytes)}));
    (status, payload)
}

#[tokio::test]
async fn independent_etna_rejects_unzen_shape_without_registering_task() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let (status, response) = post(app, "/v4/proof/etna", proposal().to_string(), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(
        response["error"], "invalid_request",
        "enabled schema: {response}"
    );
    assert!(engine.plans.lock().expect("plans").is_empty());
    assert_eq!(
        runtime.list_tasks().await.expect("tasks"),
        [] as [raiko2_runtime::RuntimeTaskRecord; 0]
    );
    assert_eq!(
        runtime.list_proof_artifacts().await.expect("artifacts"),
        [] as [raiko2_runtime::ProofArtifactRecord; 0]
    );
}

#[tokio::test]
async fn independent_unzen_rejects_etna_shape_without_registering_task() {
    let (app, runtime) = empty_service(false);
    let (status, response) = post(
        app,
        "/v4/proof/proposal",
        json!({"proof_type":"sgx", "job":compact_job()}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy envelope: {response}");
    assert_eq!(response["status"], "error");
    assert_eq!(response["error"], "invalid_request");
    assert!(runtime.list_tasks().await.expect("tasks").is_empty());
}

#[tokio::test]
async fn independent_etna_auth_precedes_malformed_and_oversized_body() {
    for body in ["{".to_owned(), " ".repeat((2 << 20) + 1)] {
        for key in [None, Some("incorrect-test-key")] {
            let (app, runtime) = empty_service(true);
            let (status, response) = post(app, "/v4/proof/etna", body.clone(), key).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{response}");
            assert!(runtime.list_tasks().await.expect("tasks").is_empty());
            assert!(
                runtime
                    .list_proof_artifacts()
                    .await
                    .expect("artifacts")
                    .is_empty()
            );
        }
    }
}

#[tokio::test]
async fn independent_unzen_auth_precedes_malformed_body() {
    let (app, runtime) = empty_service(true);
    let (status, response) = post(app, "/v4/proof/proposal", "{".into(), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{response}");
    assert!(runtime.list_tasks().await.expect("tasks").is_empty());
}

#[tokio::test]
async fn independent_etna_rejects_request_selected_profile_and_fork_label() {
    for (field, value) in [
        ("fork", json!("unzen")),
        ("l1_rpc", json!("http://127.0.0.1:1")),
        ("sgx_url", json!("http://127.0.0.1:1")),
    ] {
        let runtime = memory_runtime();
        let engine = Arc::new(CapturingEngine::default());
        let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
        let mut request = json!({"proof_type":"sgx", "job":compact_job()});
        request[field] = value;
        let (status, response) = post(app, "/v4/proof/etna", request.to_string(), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {response}");
        assert_eq!(response["error"], "invalid_request", "{response}");
        assert!(
            response["message"]
                .as_str()
                .is_some_and(|message| message.contains(field)),
            "{response}"
        );
        assert!(engine.plans.lock().expect("plans").is_empty());
        assert_eq!(
            runtime.list_tasks().await.expect("tasks"),
            [] as [raiko2_runtime::RuntimeTaskRecord; 0]
        );
        assert_eq!(
            runtime.list_proof_artifacts().await.expect("artifacts"),
            [] as [raiko2_runtime::ProofArtifactRecord; 0]
        );
    }
}

#[tokio::test]
async fn independent_legacy_proposal_limit_remains_one_mib() {
    let (app, runtime) = empty_service(false);
    let mut body = proposal().to_string();
    body.push_str(&" ".repeat((1 << 20) + 1 - body.len()));
    let (status, response) = post(app, "/v4/proof/proposal", body, None).await;
    assert_eq!(status, StatusCode::OK, "legacy envelope: {response}");
    assert_eq!(response["status"], "error");
    assert_eq!(response["error"], "invalid_request");
    assert!(
        response["message"]
            .as_str()
            .is_some_and(|text| text.contains("body") || text.contains("buffer")),
        "{response}"
    );
    assert!(runtime.list_tasks().await.expect("tasks").is_empty());
}

type TestFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

#[derive(Default)]
struct CapturingEngine {
    plans: std::sync::Mutex<Vec<raiko2_engine::EngineExecutionPlan>>,
}

impl super::state::EngineHandle for CapturingEngine {
    fn get_status(
        &self,
        _: raiko2_engine::EngineTaskId,
    ) -> TestFuture<'_, Result<Option<super::state::EngineStatusView>, raiko2_queue::TaskStoreError>>
    {
        Box::pin(async {
            Ok(Some(super::state::EngineStatusView {
                status: super::state::ProofStatus::Pending,
                proof: None,
                error: None,
                extra_data: None,
            }))
        })
    }
    fn get_task_state(
        &self,
        _: raiko2_engine::EngineTaskId,
    ) -> TestFuture<
        '_,
        Result<Option<super::state::EngineQueueTaskView>, raiko2_queue::TaskStoreError>,
    > {
        Box::pin(async { Ok(None) })
    }
    fn has_active_execution(
        &self,
        _: raiko2_queue::RootOwner,
    ) -> TestFuture<'_, Result<bool, raiko2_queue::TaskStoreError>> {
        Box::pin(async { Ok(!self.plans.lock().expect("plans").is_empty()) })
    }
    fn attach_execution_plan(
        &self,
        _: raiko2_queue::RootOwner,
        plan: raiko2_engine::EngineExecutionPlan,
    ) -> TestFuture<'_, Result<raiko2_queue::AttachOutcome, raiko2_queue::TaskStoreError>> {
        Box::pin(async move {
            assert!(
                plan.proposals.is_empty(),
                "Etna has no fabricated proposal nodes"
            );
            assert!(plan.aggregate.is_none());
            assert!(plan.etna.is_some());
            self.plans.lock().expect("plans").push(plan);
            Ok(raiko2_queue::AttachOutcome::Attached)
        })
    }
    fn detach_execution(
        &self,
        _: raiko2_queue::RootOwner,
        mode: raiko2_queue::DetachMode,
    ) -> TestFuture<
        '_,
        Result<
            raiko2_queue::DetachOutcome<raiko2_engine::EngineTaskKey>,
            raiko2_queue::TaskStoreError,
        >,
    > {
        Box::pin(async move { Ok(raiko2_queue::DetachOutcome::not_attached(mode)) })
    }
}

fn operator_profile(child: u8) -> crate::config::EtnaProverConfig {
    serde_json::from_value(json!({
        "inbox":format!("0x{}", "22".repeat(20)),
        "staking":format!("0x{}", "33".repeat(20)), "unsettled_limit":64,
        "sgx_verifier":format!("0x{}", format!("{child:02x}").repeat(20)),
        "sgx_url":"http://127.0.0.1:1", "comet_rpc":"http://127.0.0.1:1",
    }))
    .expect("operator Etna config")
}

fn configured_service(
    runtime: Arc<RuntimeManager>,
    engine: Arc<CapturingEngine>,
    child: u8,
) -> Router {
    let mut config = Config::default();
    config.rpc.pairs = vec![
        serde_json::from_value(json!({
            "network":"taiko_dev", "l1_network":"taiko_dev_l1",
            "l1_rpc":"http://127.0.0.1:1", "l2_rpc":"http://127.0.0.1:1"
        }))
        .expect("configured pair"),
    ];
    config.prover.etna = Some(operator_profile(child));
    let mut factory = StaticPipelineFactory::default();
    factory.insert(
        "taiko_dev/taiko_dev_l1",
        raiko2_pipeline::PipelineKey::EtnaSgx,
        engine,
    );
    app::build_router(AppState::from_parts(
        Arc::new(config),
        Arc::new(factory),
        runtime,
    ))
}

fn memory_runtime() -> Arc<RuntimeManager> {
    Arc::new(
        RuntimeManager::new_memory("independent-tests".into(), uuid::Uuid::new_v4().to_string())
            .expect("runtime"),
    )
}

async fn get(app: Router, task: &str) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::get(format!("/v4/tasks/{task}"))
                .body(Body::empty())
                .expect("GET"),
        )
        .await
        .expect("dispatch");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    (status, serde_json::from_slice(&bytes).expect("GET JSON"))
}

#[tokio::test]
async fn independent_etna_input_is_not_a_completed_proof_and_duplicate_is_idempotent() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let job = compact_job();
    let request = json!({"proof_type":"sgx", "job":job}).to_string();
    let (status, first) = post(app.clone(), "/v4/proof/etna", request.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let task = first["data"]["task_id"].as_str().expect("task ID");
    assert_eq!(first["data"]["etna"]["parent"], 2);
    assert_eq!(first["data"]["etna"]["last"], 3);
    assert_eq!(first["data"]["proposals"], json!([]));
    assert!(first.get("proposal_id_start").is_none());
    let plan = engine.plans.lock().expect("plans")[0].clone();
    let identity = plan.etna.expect("Etna plan");
    let key = raiko2_pipeline::PipelineKey::EtnaSgx;
    let input = runtime
        .read_proof_artifact_bytes(
            "taiko_dev/taiko_dev_l1",
            key,
            key.route(),
            &identity.input_ref(),
        )
        .await
        .expect("read input")
        .expect("durable input");
    assert_eq!(
        serde_json::from_slice::<Value>(&input.bytes).expect("saved JSON"),
        job
    );
    assert_eq!(
        alloy_primitives::keccak256(&input.bytes),
        identity.input_hash
    );
    let (_, polled) = get(app.clone(), task).await;
    assert_ne!(
        polled["data"]["status"], "completed",
        "input must never become output: {polled}"
    );
    assert!(polled["data"]["proof"].is_null());
    assert!(polled["data"]["etna"]["signed_input"].is_null());
    let (status, second) = post(app, "/v4/proof/etna", request, None).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["data"]["task_id"], task);
    assert_eq!(engine.plans.lock().expect("plans").len(), 1);
    assert_eq!(runtime.list_tasks().await.expect("tasks").len(), 1);
}

#[tokio::test]
async fn independent_etna_six_blob_request_exceeds_legacy_cap_but_is_accepted() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let mut job: EtnaHostRequest = serde_json::from_value(compact_job()).expect("job");
    job.original_blobs = vec![job.original_blobs[0].clone(); 6];
    job.statement.blob_hashes = vec![job.statement.blob_hashes[0]; 6];
    job.expected_statement_hash = job.statement.as_statement().try_digest().expect("digest");
    job.validate(64).expect("six blob job");
    let request = json!({"proof_type":"sgx", "job":job}).to_string();
    assert!(request.len() > 1 << 20 && request.len() < 2 << 20);
    let (status, response) = post(app, "/v4/proof/etna", request, None).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(engine.plans.lock().expect("plans").len(), 1);
}

#[tokio::test]
async fn independent_etna_oversize_authenticated_input_never_registers() {
    let runtime = memory_runtime();
    let app = configured_service(
        Arc::clone(&runtime),
        Arc::new(CapturingEngine::default()),
        0x44,
    );
    let mut body = json!({"proof_type":"sgx", "job":compact_job()}).to_string();
    body.push_str(&" ".repeat((2 << 20) + 1 - body.len()));
    let (status, response) = post(app, "/v4/proof/etna", body, None).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{response}");
    assert!(runtime.list_tasks().await.expect("tasks").is_empty());
    assert!(
        runtime
            .list_proof_artifacts()
            .await
            .expect("artifacts")
            .is_empty()
    );
}

#[tokio::test]
async fn independent_etna_unsupported_proof_types_never_attach_or_register() {
    for proof_type in ["native", "sp1", "risc0", "sgxgeth"] {
        let runtime = memory_runtime();
        let engine = Arc::new(CapturingEngine::default());
        let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
        let (status, response) = post(
            app,
            "/v4/proof/etna",
            json!({"proof_type":proof_type, "job":compact_job()}).to_string(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{proof_type}: {response}");
        assert_eq!(response["error"], "unsupported_proof_type", "{response}");
        assert!(engine.plans.lock().expect("plans").is_empty());
        assert!(runtime.list_tasks().await.expect("tasks").is_empty());
    }
}

#[tokio::test]
async fn independent_etna_reconstruction_repairs_projection_without_input_as_output() {
    let runtime = memory_runtime();
    let first_engine = Arc::new(CapturingEngine::default());
    let first = configured_service(Arc::clone(&runtime), Arc::clone(&first_engine), 0x44);
    let request = json!({"proof_type":"sgx", "job":compact_job()}).to_string();
    let (status, admitted) = post(first, "/v4/proof/etna", request.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let task = admitted["data"]["task_id"].as_str().expect("task ID");
    let replacement_engine = Arc::new(CapturingEngine::default());
    let reconstructed =
        configured_service(Arc::clone(&runtime), Arc::clone(&replacement_engine), 0x44);
    let (status, pending) = get(reconstructed.clone(), task).await;
    assert_eq!(status, StatusCode::OK, "{pending}");
    assert_ne!(pending["data"]["status"], "completed", "{pending}");
    assert!(pending["data"]["proof"].is_null());
    let (status, repaired) = post(reconstructed, "/v4/proof/etna", request, None).await;
    assert_eq!(status, StatusCode::OK, "{repaired}");
    assert_eq!(repaired["data"]["task_id"], task);
    assert_eq!(replacement_engine.plans.lock().expect("plans").len(), 1);
    assert_eq!(runtime.list_tasks().await.expect("tasks").len(), 1);
}

#[tokio::test]
async fn independent_etna_identity_binds_actual_blob_bytes_and_operator_child() {
    let runtime = memory_runtime();
    let first_engine = Arc::new(CapturingEngine::default());
    let first = configured_service(Arc::clone(&runtime), Arc::clone(&first_engine), 0x44);
    let job = compact_job();
    let (status, baseline) = post(
        first.clone(),
        "/v4/proof/etna",
        json!({"proof_type":"sgx", "job":job}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{baseline}");
    let mut changed = job.clone();
    let mut blob = changed["original_blobs"][0]
        .as_str()
        .expect("blob")
        .to_owned();
    blob.replace_range(3..4, "1");
    changed["original_blobs"][0] = json!(blob);
    let (status, changed_blob) = post(
        first,
        "/v4/proof/etna",
        json!({"proof_type":"sgx", "job":changed}).to_string(),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "admission only; KZG binding is preflight: {changed_blob}"
    );
    assert_ne!(changed_blob["data"]["task_id"], baseline["data"]["task_id"]);
    let child_engine = Arc::new(CapturingEngine::default());
    let changed_child = configured_service(Arc::clone(&runtime), Arc::clone(&child_engine), 0x55);
    let (status, child) = post(
        changed_child,
        "/v4/proof/etna",
        json!({"proof_type":"sgx", "job":job}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{child}");
    assert_ne!(child["data"]["task_id"], baseline["data"]["task_id"]);
    assert_eq!(runtime.list_tasks().await.expect("tasks").len(), 3);
}

#[tokio::test]
async fn independent_etna_rejects_legacy_cursor_fields_before_admission() {
    for (path, field) in [
        ("/statement", "forced_inclusion_head_before"),
        ("/statement/input", "forced_inclusion_head"),
    ] {
        let runtime = memory_runtime();
        let engine = Arc::new(CapturingEngine::default());
        let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
        let mut job = compact_job();
        job.pointer_mut(path).expect("job field")[field] = json!("0x0");
        let (status, response) = post(
            app,
            "/v4/proof/etna",
            json!({"proof_type":"sgx", "job":job}).to_string(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {response}");
        assert_eq!(response["error"], "invalid_request", "{response}");
        assert!(
            response["message"]
                .as_str()
                .is_some_and(|s| s.contains(field)),
            "{response}"
        );
        assert!(engine.plans.lock().expect("plans").is_empty());
        assert!(runtime.list_tasks().await.expect("tasks").is_empty());
    }
}

#[tokio::test]
async fn independent_etna_configured_profile_rejects_rehashed_wrong_chain_or_inbox() {
    for field in ["l1_chain_id", "l2_chain_id", "inbox"] {
        let runtime = memory_runtime();
        let engine = Arc::new(CapturingEngine::default());
        let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
        let mut value = compact_job();
        match field {
            "inbox" => value["statement"][field] = json!(format!("0x{}", "aa".repeat(20))),
            _ => value["statement"][field] = json!("0x1"),
        }
        let mut job: EtnaHostRequest = serde_json::from_value(value).expect("typed mutation");
        job.expected_statement_hash = job
            .statement
            .as_statement()
            .try_digest()
            .expect("fresh digest");
        job.validate(64)
            .expect("shape and digest valid; profile must reject independently");
        let (status, response) = post(
            app,
            "/v4/proof/etna",
            json!({"proof_type":"sgx", "job":job}).to_string(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {response}");
        assert!(
            response["message"]
                .as_str()
                .is_some_and(|text| text.contains("profile")),
            "{field}: {response}"
        );
        assert!(engine.plans.lock().expect("plans").is_empty());
        assert!(runtime.list_tasks().await.expect("tasks").is_empty());
    }
}

#[tokio::test]
async fn etna_capacity_survives_an_interrupted_poll_and_exact_repost() -> anyhow::Result<()> {
    use super::state::RuntimeObserver;
    use raiko2_engine::{
        EngineObserver, EngineTaskId, EngineTaskKey, ProposalStage, TaskFailure, tasks::EngineTask,
    };

    for (failure, limited) in [
        (
            TaskFailure::EtnaResourceLimit("RESOURCE_LIMIT".into()),
            true,
        ),
        (TaskFailure::Other("RESOURCE_LIMIT".into()), false),
    ] {
        let store = Arc::new(raiko2_runtime::test_support::MemoryProofArtifactStore::new(
            "etna".into(),
            uuid::Uuid::new_v4().to_string(),
        )?);
        let runtime = Arc::new(RuntimeManager::with_store(store.clone()));
        let engine = Arc::new(CapturingEngine::default());
        let service = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
        let body = json!({"proof_type":"sgx", "job":compact_job()}).to_string();
        let (status, admitted) = post(service, "/v4/proof/etna", body.clone(), None).await;
        assert_eq!(status, StatusCode::OK, "{admitted}");
        let task_id = admitted["data"]["task_id"].as_str().unwrap();
        let request = engine.plans.lock().unwrap()[0].etna.clone().unwrap();
        let digest = request.statement_hash;
        let id = EngineTaskId::new(EngineTaskKey::Etna {
            request: request.clone(),
        });
        let task = EngineTask::Etna {
            request,
            stage: Some(ProposalStage::Prove),
        };
        let observer = RuntimeObserver::new(
            Arc::clone(&runtime),
            "taiko_dev/taiko_dev_l1".to_owned(),
            raiko2_pipeline::PipelineKey::EtnaSgx.route(),
        );
        let permit = observer.acquire_task_execution_permit(&id, &task).await?;
        let terminal = observer
            .acquire_terminal_failure_permit(&id, &task, &permit)
            .await?;
        drop(
            observer
                .on_task_failed(&id, &task, &failure, terminal)
                .await?,
        );
        drop(permit);
        drop(observer);
        drop(runtime);

        // Only persisted task metadata survives the host restart.
        let restarted = Arc::new(RuntimeManager::with_store(store));
        restarted.initialize().await?;
        let fresh_engine = Arc::new(CapturingEngine::default());
        let service = configured_service(restarted, Arc::clone(&fresh_engine), 0x44);
        let (status, poll) = get(service.clone(), task_id).await;
        assert_eq!(status, StatusCode::OK, "{poll}");
        assert_eq!(poll["data"]["status"], "failed");
        assert_eq!(
            poll["data"]["etna"]["expected_statement_hash"],
            json!(digest)
        );
        // The client may have missed the GET and reattached with another POST.
        let (status, retry) = post(service.clone(), "/v4/proof/etna", body, None).await;
        assert_eq!(status, StatusCode::OK, "{retry}");
        assert_eq!(retry["data"]["task_id"], task_id);
        if limited {
            assert_eq!(poll["data"]["etna"]["error_code"], "resource_limit");
            assert_eq!(retry["data"]["status"], "failed");
            let (_, recovered) = get(service, task_id).await;
            assert_eq!(recovered["data"]["etna"], poll["data"]["etna"]);
            assert!(fresh_engine.plans.lock().unwrap().is_empty());
        } else {
            assert!(poll["data"]["etna"].get("error_code").is_none());
            assert_ne!(retry["data"]["status"], "failed");
            assert_eq!(fresh_engine.plans.lock().unwrap().len(), 1);
        }
    }
    Ok(())
}

#[tokio::test]
async fn independent_etna_failed_exact_resubmit_recovers_and_fences_old_owner() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let request = json!({"proof_type":"sgx", "job":compact_job()}).to_string();
    let (status, admitted) = post(app.clone(), "/v4/proof/etna", request.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let task = admitted["data"]["task_id"].as_str().expect("task ID");
    let original = runtime
        .get_task(task)
        .await
        .expect("get task")
        .expect("record");
    let request_identity = engine.plans.lock().expect("plans")[0]
        .etna
        .clone()
        .expect("Etna request");
    assert_eq!(
        runtime
            .fail_task_if_unchanged(&original, "test provider unavailable".into())
            .await
            .expect("fail task"),
        raiko2_runtime::RuntimeMutationOutcome::Applied
    );
    engine.plans.lock().expect("plans").clear();
    let (status, retried) = post(app, "/v4/proof/etna", request, None).await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["data"]["task_id"], task);
    assert_ne!(retried["data"]["status"], "failed", "{retried}");
    let replacement = runtime
        .get_task(task)
        .await
        .expect("get replacement")
        .expect("record");
    assert_ne!(replacement.incarnation_id, original.incarnation_id);
    assert_eq!(engine.plans.lock().expect("plans").len(), 1);
    let proof_ref = super::task_metadata::etna_proof_ref(&request_identity);
    let key = raiko2_pipeline::PipelineKey::EtnaSgx;
    assert!(
        runtime
            .publish_active_proof_artifact_bytes(
                "taiko_dev/taiko_dev_l1",
                key,
                key.route(),
                &proof_ref,
                original.incarnation_id,
                b"stale test output"
            )
            .await
            .is_err(),
        "old incarnation cannot publish under new root"
    );
}

#[tokio::test]
async fn independent_etna_cancelled_root_cannot_publish_or_silently_restart() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let request = json!({"proof_type":"sgx", "job":compact_job()}).to_string();
    let (status, admitted) = post(app.clone(), "/v4/proof/etna", request.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let task = admitted["data"]["task_id"].as_str().expect("task ID");
    let record = runtime.get_task(task).await.expect("task").expect("record");
    let identity = engine.plans.lock().expect("plans")[0]
        .etna
        .clone()
        .expect("identity");
    assert_eq!(
        runtime
            .cancel_task_if_current(&record.lifetime(), None)
            .await
            .expect("cancel"),
        raiko2_runtime::RuntimeMutationOutcome::Applied
    );
    let key = raiko2_pipeline::PipelineKey::EtnaSgx;
    assert!(
        runtime
            .publish_active_proof_artifact_bytes(
                "taiko_dev/taiko_dev_l1",
                key,
                key.route(),
                &super::task_metadata::etna_proof_ref(&identity),
                record.incarnation_id,
                b"late test output"
            )
            .await
            .is_err()
    );
    let (status, polled) = get(app.clone(), task).await;
    assert_eq!(status, StatusCode::OK, "{polled}");
    assert_eq!(polled["data"]["status"], "cancelled", "{polled}");
    assert!(polled["data"]["proof"].is_null());
    let (status, resubmitted) = post(app, "/v4/proof/etna", request, None).await;
    assert_eq!(status, StatusCode::OK, "{resubmitted}");
    assert_eq!(resubmitted["data"]["status"], "cancelled", "{resubmitted}");
    assert_eq!(
        engine.plans.lock().expect("plans").len(),
        1,
        "cancelled root must not reattach"
    );
}

#[tokio::test]
async fn independent_typed_etna_input_does_not_weaken_canonical_proof_or_owner_guards() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let job = compact_job();
    let bytes = serde_json::to_vec(&job).expect("compact bytes");
    let (status, admitted) = post(
        app.clone(),
        "/v4/proof/etna",
        json!({"proof_type":"sgx", "job":job}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let task = admitted["data"]["task_id"].as_str().expect("task ID");
    let record = runtime.get_task(task).await.expect("task").expect("record");
    let identity = engine.plans.lock().expect("plans")[0]
        .etna
        .clone()
        .expect("identity");
    let key = raiko2_pipeline::PipelineKey::EtnaSgx;
    let proof_ref = super::task_metadata::etna_proof_ref(&identity);
    let error = runtime
        .publish_active_proof_artifact_bytes(
            "taiko_dev/taiko_dev_l1",
            key,
            key.route(),
            &proof_ref,
            record.incarnation_id,
            &bytes,
        )
        .await
        .expect_err("compact input is not a canonical proof");
    assert!(format!("{error:#}").contains("proof"), "{error:#}");
    assert!(
        runtime
            .get_proof_artifact("taiko_dev/taiko_dev_l1", key, key.route(), &proof_ref)
            .await
            .expect("proof registration")
            .is_none()
    );
    assert!(
        runtime
            .publish_active_etna_input_bytes(
                "taiko_dev/taiko_dev_l1",
                &proof_ref,
                record.incarnation_id,
                &bytes
            )
            .await
            .is_err(),
        "typed input must never target a proof output reference"
    );
    let (_, pending) = get(app.clone(), task).await;
    assert_ne!(pending["data"]["status"], "completed", "{pending}");
    assert!(pending["data"]["proof"].is_null());
    assert_eq!(
        runtime
            .cancel_task_if_current(&record.lifetime(), None)
            .await
            .expect("cancel"),
        raiko2_runtime::RuntimeMutationOutcome::Applied
    );
    assert!(
        runtime
            .publish_active_etna_input_bytes(
                "taiko_dev/taiko_dev_l1",
                &identity.input_ref(),
                record.incarnation_id,
                &bytes
            )
            .await
            .is_err(),
        "cancelled owner cannot publish even identical valid input"
    );
}

#[tokio::test]
async fn independent_etna_crash_after_raw_input_write_reclaims_typed_input_on_repost() {
    let source = memory_runtime();
    let source_engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&source), Arc::clone(&source_engine), 0x44);
    let request = json!({"proof_type":"sgx", "job":compact_job()}).to_string();
    let (status, admitted) = post(app, "/v4/proof/etna", request.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let task = admitted["data"]["task_id"].as_str().expect("task ID");
    let record = source.get_task(task).await.expect("task").expect("record");
    let identity = source_engine.plans.lock().expect("plans")[0]
        .etna
        .clone()
        .expect("identity");
    let key = raiko2_pipeline::PipelineKey::EtnaSgx;
    let input_ref = identity.input_ref();
    let bytes = source
        .read_proof_artifact_bytes("taiko_dev/taiko_dev_l1", key, key.route(), &input_ref)
        .await
        .expect("read input")
        .expect("input")
        .bytes;

    // Reconstruct only durable state at the real publication crash window: owned
    // intent and immutable object exist, but canonical activation never ran.
    let restarted = Arc::new(
        RuntimeManager::new_memory(
            source.environment().to_owned(),
            source.namespace().to_owned(),
        )
        .expect("restart store"),
    );
    restarted
        .upsert_task(&record)
        .await
        .expect("restore durable root");
    assert!(
        restarted
            .checkpoint_pending_proof_publication(
                "taiko_dev/taiko_dev_l1",
                key,
                key.route(),
                &input_ref,
                &[record.incarnation_id],
                &bytes
            )
            .await
            .expect("checkpoint input intent")
    );
    restarted
        .publish_proof_artifact_bytes(
            "taiko_dev/taiko_dev_l1",
            key,
            key.route(),
            &input_ref,
            &bytes,
        )
        .await
        .expect("object write before canonical activation");
    assert!(
        restarted
            .get_proof_artifact("taiko_dev/taiko_dev_l1", key, key.route(), &input_ref)
            .await
            .expect("registration")
            .is_none()
    );
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&restarted), Arc::clone(&engine), 0x44);
    let (_, before) = get(app.clone(), task).await;
    assert_ne!(
        before["data"]["status"], "completed",
        "raw input is not proof: {before}"
    );
    assert!(before["data"]["proof"].is_null());
    let (status, repaired) = post(app.clone(), "/v4/proof/etna", request, None).await;
    assert_eq!(status, StatusCode::OK, "{repaired}");
    assert_eq!(repaired["data"]["task_id"], task);
    assert_eq!(engine.plans.lock().expect("plans").len(), 1);
    let registration = restarted
        .get_proof_artifact("taiko_dev/taiko_dev_l1", key, key.route(), &input_ref)
        .await
        .expect("registration")
        .expect("typed activation repaired");
    assert!(
        restarted
            .proof_artifact_descriptor_is_current(
                "taiko_dev/taiko_dev_l1",
                key,
                key.route(),
                &input_ref,
                &registration.descriptor()
            )
            .await
            .expect("descriptor")
    );
    assert_eq!(
        restarted
            .read_proof_artifact_bytes("taiko_dev/taiko_dev_l1", key, key.route(), &input_ref)
            .await
            .expect("object")
            .expect("present")
            .bytes,
        bytes
    );
    let (_, after) = get(app, task).await;
    assert_ne!(after["data"]["status"], "completed", "{after}");
    assert!(after["data"]["proof"].is_null());
}

#[tokio::test]
async fn independent_explicit_native_override_rejects_etna_without_reclassifying_pair_as_unzen() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let mut config = Config::default();
    config.rpc.pairs = vec![
        serde_json::from_value(json!({
            "network":"taiko_dev", "l1_network":"taiko_dev_l1",
            "l1_rpc":"http://127.0.0.1:1", "l2_rpc":"http://127.0.0.1:1"
        }))
        .expect("devnet pair"),
    ];
    config.prover.etna = Some(operator_profile(0x44));
    assert!(
        config.prover.enabled_etna().is_some(),
        "file-only Etna stays enabled"
    );
    config
        .prover
        .apply_routes_override(&"native/local".parse().expect("native override"));
    assert!(config.prover.enabled_etna().is_none());
    assert!(
        config.prover.etna.is_some(),
        "retain trusted fork designation"
    );
    let mut factory = StaticPipelineFactory::default();
    // Even an accidentally retained engine must not bypass the operator's override.
    factory.insert(
        "taiko_dev/taiko_dev_l1",
        raiko2_pipeline::PipelineKey::EtnaSgx,
        engine.clone(),
    );
    let app = app::build_router(AppState::from_parts(
        Arc::new(config),
        Arc::new(factory),
        Arc::clone(&runtime),
    ));
    let (status, response) = post(
        app.clone(),
        "/v4/proof/etna",
        json!({"proof_type":"sgx", "job":compact_job()}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["status"], "error");
    assert_eq!(response["error"], "unsupported_proof_type");
    let mut legacy = proposal();
    legacy["proof_type"] = json!("native");
    let (status, response) = post(app, "/v4/proof/proposal", legacy.to_string(), None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "preserve legacy error envelope: {response}"
    );
    assert_eq!(response["status"], "error");
    assert!(
        response["message"]
            .as_str()
            .is_some_and(|text| text.contains("Etna")),
        "pair must still reject legacy derivation: {response}"
    );
    assert!(engine.plans.lock().expect("plans").is_empty());
    assert!(runtime.list_tasks().await.expect("tasks").is_empty());
    assert!(
        runtime
            .list_proof_artifacts()
            .await
            .expect("artifacts")
            .is_empty()
    );
}

#[tokio::test]
async fn independent_rehashed_wrong_deployment_commitment_is_rejected_before_persistence() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let mut job: EtnaHostRequest = serde_json::from_value(compact_job()).expect("job");
    job.statement.config_hash = alloy_primitives::B256::repeat_byte(0x91);
    job.expected_statement_hash = job
        .statement
        .as_statement()
        .try_digest()
        .expect("new digest");
    job.validate(64)
        .expect("shape and digest valid; operator commitment must reject");
    let (status, response) = post(
        app,
        "/v4/proof/etna",
        json!({"proof_type":"sgx", "job":job}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert!(
        response["message"]
            .as_str()
            .is_some_and(|text| text.contains("configuration hash")),
        "{response}"
    );
    assert!(engine.plans.lock().expect("plans").is_empty());
    assert!(runtime.list_tasks().await.expect("tasks").is_empty());
    assert!(
        runtime
            .list_proof_artifacts()
            .await
            .expect("artifacts")
            .is_empty()
    );
}

#[test]
fn independent_etna_startup_accepts_only_protocol_unsettled_limit_bounds() {
    for (limit, valid) in [
        (0, false),
        (1, true),
        (262_144, true),
        (262_145, false),
        (u64::MAX, false),
    ] {
        let mut prover = Config::default().prover;
        let mut profile = operator_profile(0x44);
        profile.unsettled_limit = limit;
        prover.etna = Some(profile);
        let result = prover.validate();
        assert_eq!(result.is_ok(), valid, "limit={limit}: {result:?}");
    }
}

/// First data frame is observable, then optional trailers can remain pending forever.
fn guarded_body(stalled: bool, forbid_poll: bool) -> (Body, Arc<std::sync::atomic::AtomicUsize>) {
    use http_body_util::BodyExt as _;
    let polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = Arc::clone(&polls);
    let body = Body::from("{").map_frame(move |frame| {
        observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(
            !forbid_poll,
            "disabled/ACL rejection consumed a request body"
        );
        frame
    });
    let body = if stalled {
        Body::new(body.with_trailers(std::future::pending()))
    } else {
        Body::new(body)
    };
    (body, polls)
}

async fn post_guarded_body(app: Router, body: Body, key: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::post("/v4/proof/etna").header("content-type", "application/json");
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        app.oneshot(request.body(body).expect("request")),
    )
    .await
    .expect("guard must answer without waiting for the stalled request body")
    .expect("dispatch");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("response");
    (
        status,
        serde_json::from_slice(&bytes).expect("API error envelope"),
    )
}

#[tokio::test]
async fn independent_disabled_etna_router_keeps_acl_and_rate_limit_before_body_and_guard() {
    for native_override in [false, true] {
        let mut config = Config::default();
        if native_override {
            config.prover.etna = Some(operator_profile(0x44));
            config
                .prover
                .apply_routes_override(&"native/local".parse().expect("native override"));
        }
        assert!(config.prover.enabled_etna().is_none());
        config.server.acl.keys = vec![
            ServerAclKey {
                id: "submit-test-key".to_owned(),
                key: "test-only-submit-key".to_owned(),
                allow: vec![ServerAclFeature::ProverSubmit],
                rate_limit_per_minute: Some(1),
            },
            ServerAclKey {
                id: "clear-test-key".to_owned(),
                key: "test-only-clear-key".to_owned(),
                allow: vec![ServerAclFeature::ProverClear],
                rate_limit_per_minute: Some(1),
            },
        ];
        let runtime = memory_runtime();
        let engine = Arc::new(CapturingEngine::default());
        let mut factory = StaticPipelineFactory::default();
        // A stale retained engine cannot bypass a disabled operator profile.
        factory.insert(
            "taiko_dev/taiko_dev_l1",
            raiko2_pipeline::PipelineKey::EtnaSgx,
            engine.clone(),
        );
        let app = app::build_router(AppState::from_parts(
            Arc::new(config),
            Arc::new(factory),
            Arc::clone(&runtime),
        ));
        for (key, expected, error) in [
            (None, StatusCode::UNAUTHORIZED, "unauthorized"),
            (
                Some("incorrect-test-key"),
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            ),
            (
                Some("test-only-clear-key"),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                Some("test-only-submit-key"),
                StatusCode::BAD_REQUEST,
                "unsupported_proof_type",
            ),
            (
                Some("test-only-submit-key"),
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
            ),
        ] {
            let (body, polls) = guarded_body(true, true);
            let (status, response) = post_guarded_body(app.clone(), body, key).await;
            assert_eq!(status, expected, "override={native_override}: {response}");
            assert_eq!(response["error"], error, "{response}");
            assert_eq!(polls.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        assert!(engine.plans.lock().expect("plans").is_empty());
        assert_eq!(
            runtime.list_tasks().await.expect("tasks"),
            [] as [raiko2_runtime::RuntimeTaskRecord; 0]
        );
        assert_eq!(
            runtime.list_proof_artifacts().await.expect("artifacts"),
            [] as [raiko2_runtime::ProofArtifactRecord; 0]
        );
    }
}

#[tokio::test]
async fn independent_enabled_etna_router_still_polls_and_rejects_malformed_body() {
    let runtime = memory_runtime();
    let engine = Arc::new(CapturingEngine::default());
    let app = configured_service(Arc::clone(&runtime), Arc::clone(&engine), 0x44);
    let (body, polls) = guarded_body(false, false);
    let (status, response) = post_guarded_body(app, body, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["error"], "invalid_request", "{response}");
    assert!(polls.load(std::sync::atomic::Ordering::SeqCst) > 0);
    assert!(engine.plans.lock().expect("plans").is_empty());
    assert_eq!(
        runtime.list_tasks().await.expect("tasks"),
        [] as [raiko2_runtime::RuntimeTaskRecord; 0]
    );
    assert_eq!(
        runtime.list_proof_artifacts().await.expect("artifacts"),
        [] as [raiko2_runtime::ProofArtifactRecord; 0]
    );
}
