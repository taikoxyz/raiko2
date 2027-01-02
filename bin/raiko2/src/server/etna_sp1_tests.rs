//! The SP1 lane of `/v4/proof/etna`. Nothing here leaves this process.

use std::sync::{Arc, Mutex};

use alloy_primitives::{Address, B256};
use axum::{Router, http::StatusCode};
use raiko2_engine::{
    EngineExecutionPlan, EngineObserver, EngineTaskId, EngineTaskKey, EngineTaskSuccess,
    EtnaTaskRequest, ProposalStage, TaskFailure, tasks::EngineTask,
};
use raiko2_pipeline::{PipelineKey, PipelineRoute, PipelineStage};
use raiko2_primitives::Proof;
use raiko2_prover::{
    NetworkProverBackend, ProverProgress, Sp1FulfillmentStrategy, Sp1NetworkMode,
    Sp1NetworkSubmissionProgress, SubmissionCheckpointPermit, sp1_config::ProverMode,
};
use raiko2_runtime::{
    ProofArtifactDeleteResult, ProofArtifactKey, ProofArtifactObject, RunnerStatus, RuntimeManager,
    RuntimeTaskRecord, test_support::MemoryProofArtifactStore,
};
use serde_json::{Value, json};

use super::{
    AppState, app,
    etna_independent_tests::{compact_job, get, get_path, memory_runtime, operator_config, post},
    state::{
        BoxFuture, EngineHandle, EngineQueueTaskState, EngineQueueTaskView, EngineStatusView,
        ProofStatus, RuntimeObserver, StaticPipelineFactory, idle_engine_methods,
    },
    task_metadata::{TaskMetadata, etna_proof_ref},
};
use crate::config::{Config, ServerAclFeature, ServerAclKey};

const PAIR: &str = "taiko_dev/taiko_dev_l1";

/// Records attached plans and reports the queue state that a test sets.
struct LaneEngine {
    policy_hash: B256,
    plans: Mutex<Vec<EngineExecutionPlan>>,
    range: Mutex<Option<ProofStatus>>,
    wrapper: Mutex<Option<ProofStatus>>,
}

impl LaneEngine {
    fn new(policy_hash: u8) -> Arc<Self> {
        Arc::new(Self {
            policy_hash: B256::repeat_byte(policy_hash),
            plans: Mutex::default(),
            range: Mutex::default(),
            wrapper: Mutex::default(),
        })
    }

    fn plans(&self) -> Vec<EngineExecutionPlan> {
        self.plans.lock().unwrap().clone()
    }

    fn set_queue(&self, range: ProofStatus, wrapper: ProofStatus) {
        *self.range.lock().unwrap() = Some(range);
        *self.wrapper.lock().unwrap() = Some(wrapper);
    }
}

impl EngineHandle for LaneEngine {
    idle_engine_methods!(detach_execution);

    fn get_task_state(
        &self,
        id: EngineTaskId,
    ) -> BoxFuture<'_, Result<Option<EngineQueueTaskView>, raiko2_queue::TaskStoreError>> {
        let state = match id.0 {
            EngineTaskKey::Etna { .. } => EngineQueueTaskState::Running,
            _ => EngineQueueTaskState::Pending,
        };
        Box::pin(async move { Ok(Some(EngineQueueTaskView { state })) })
    }

    fn etna_policy_hash(&self) -> Option<B256> {
        Some(self.policy_hash)
    }

    fn get_status(
        &self,
        id: EngineTaskId,
    ) -> BoxFuture<'_, Result<Option<EngineStatusView>, raiko2_queue::TaskStoreError>> {
        let status = match id.0 {
            EngineTaskKey::Etna { .. } => &self.range,
            _ => &self.wrapper,
        };
        let status = status.lock().unwrap().clone();
        Box::pin(async move {
            Ok(status.map(|status| EngineStatusView {
                error: matches!(status, ProofStatus::Failed)
                    .then(|| "dependency failed".to_owned()),
                status,
                proof: None,
                extra_data: None,
            }))
        })
    }

    fn has_active_execution(
        &self,
        _: raiko2_queue::RootOwner,
    ) -> BoxFuture<'_, Result<bool, raiko2_queue::TaskStoreError>> {
        Box::pin(async { Ok(!self.plans().is_empty()) })
    }

    fn attach_execution_plan(
        &self,
        _: raiko2_queue::RootOwner,
        plan: EngineExecutionPlan,
    ) -> BoxFuture<'_, Result<raiko2_queue::AttachOutcome, raiko2_queue::TaskStoreError>> {
        Box::pin(async move {
            self.plans.lock().unwrap().push(plan);
            Ok(raiko2_queue::AttachOutcome::Attached)
        })
    }
}

fn sp1_config(prover: ProverMode) -> Config {
    let mut config = operator_config(0x44);
    config.prover.etna.as_mut().unwrap().sp1_verifier = Some(Address::repeat_byte(0x55));
    config.prover.sp1.config.prover = prover;
    config
}

/// Both engines are always registered, so only the configuration can refuse a lane.
struct Service {
    app: Router,
    sgx: Arc<LaneEngine>,
    sp1: Arc<LaneEngine>,
}

fn service(runtime: &Arc<RuntimeManager>, config: Config) -> Service {
    let (sgx, sp1) = (LaneEngine::new(0x51), LaneEngine::new(0x52));
    let mut factory = StaticPipelineFactory::default();
    factory.insert(PAIR, PipelineKey::EtnaSgx, sgx.clone());
    factory.insert(PAIR, PipelineKey::EtnaSp1, sp1.clone());
    let state = AppState::from_parts(Arc::new(config), Arc::new(factory), Arc::clone(runtime));
    Service {
        app: app::build_router(state),
        sgx,
        sp1,
    }
}

async fn submit(app: &Router, proof_type: &str) -> (StatusCode, Value) {
    let body = json!({"proof_type": proof_type, "job": compact_job()}).to_string();
    post(app.clone(), "/v4/proof/etna", body, None).await
}

async fn submit_ok(app: &Router, proof_type: &str) -> Value {
    let (status, response) = submit(app, proof_type).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    response["data"].clone()
}

fn route(prover: ProverMode) -> PipelineRoute {
    sp1_config(prover)
        .prover
        .etna_lane(PipelineKey::EtnaSp1)
        .unwrap()
}

/// One admitted SP1 job and the observer that its engine would use.
struct Job {
    runtime: Arc<RuntimeManager>,
    service: Service,
    observer: RuntimeObserver,
    task_id: String,
    range: (EngineTaskId, EngineTask),
    wrapper: (EngineTaskId, EngineTask),
    identity: EtnaTaskRequest,
}

impl Job {
    async fn admit(runtime: Arc<RuntimeManager>, prover: ProverMode) -> Self {
        let service = service(&runtime, sp1_config(prover));
        let admitted = submit_ok(&service.app, "sp1").await;
        let [plan] = <[_; 1]>::try_from(service.sp1.plans()).unwrap();
        let identity = plan.etna.unwrap();
        let aggregate = plan.aggregate.unwrap();
        let pipeline = PipelineKey::EtnaSp1;
        Self {
            observer: RuntimeObserver::new(Arc::clone(&runtime), PAIR.to_owned(), route(prover)),
            task_id: admitted["task_id"].as_str().unwrap().to_owned(),
            range: (
                identity.task_id(pipeline),
                EngineTask::Etna {
                    request: identity.clone(),
                    stage: Some(ProposalStage::Prove),
                },
            ),
            wrapper: (
                EngineTaskId::new(EngineTaskKey::Aggregate {
                    pipeline,
                    request: aggregate.request.clone(),
                }),
                EngineTask::Aggregate {
                    request: aggregate.request,
                    inputs: aggregate.inputs,
                },
            ),
            runtime,
            service,
            identity,
        }
    }

    async fn record(&self) -> RuntimeTaskRecord {
        self.runtime.get_task(&self.task_id).await.unwrap().unwrap()
    }

    async fn poll(&self) -> Value {
        let (status, response) = get(self.service.app.clone(), &self.task_id).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        response["data"].clone()
    }

    async fn submitted(&self, (id, task): &(EngineTaskId, EngineTask), request_id: &str) {
        let execution = self
            .observer
            .acquire_task_execution_permit(id, task)
            .await
            .unwrap();
        let checkpoint = SubmissionCheckpointPermit::tracked(
            self.runtime.acquire_submission_checkpoint_permit().unwrap(),
        );
        let progress = ProverProgress::Sp1NetworkSubmission(progress(request_id));
        self.observer
            .on_task_progress(id, task, &progress, &checkpoint, &execution)
            .await
            .unwrap();
    }

    async fn checkpoint(&self, (id, task): &(EngineTaskId, EngineTask)) -> Option<String> {
        let backend = NetworkProverBackend::Sp1;
        self.observer
            .load_pending_proof_checkpoint(id, task, backend)
            .await
            .unwrap()
            .map(|checkpoint| {
                let progress: Sp1NetworkSubmissionProgress =
                    checkpoint.decode_payload_for(backend).unwrap();
                progress.provider_request_id
            })
    }

    async fn succeed(&self, (id, task): &(EngineTaskId, EngineTask), proof: Proof) {
        let execution = self
            .observer
            .acquire_task_execution_permit(id, task)
            .await
            .unwrap();
        let completion = self
            .observer
            .checkpoint_completed_proof(id, task, &proof, &execution)
            .await
            .unwrap();
        let success = EngineTaskSuccess::Proof {
            stage: PipelineStage::Prove,
            proof,
        };
        self.observer
            .on_task_succeeded(id, task, &success, Some(&completion), &execution)
            .await
            .unwrap();
    }

    async fn read(&self, proof_ref: &str) -> Option<ProofArtifactObject> {
        let record = self.record().await;
        self.runtime
            .read_proof_artifact_bytes(PAIR, record.pipeline_key, record.route, proof_ref)
            .await
            .unwrap()
    }

    /// Deletes the stored object and keeps its registration, as a bucket lifecycle rule does.
    async fn remove(&self, proof_ref: &str) {
        let record = self.record().await;
        let object = self.read(proof_ref).await.unwrap();
        let removed = self
            .runtime
            .delete_proof_artifact(
                PAIR,
                record.pipeline_key,
                record.route,
                proof_ref,
                object.generation,
                &object.content_hash,
            )
            .await
            .unwrap();
        assert_eq!(removed, ProofArtifactDeleteResult::Removed);
        assert!(self.read(proof_ref).await.is_none());
    }

    async fn fail(&self, (id, task): &(EngineTaskId, EngineTask), failure: TaskFailure) {
        let execution = self
            .observer
            .acquire_task_execution_permit(id, task)
            .await
            .unwrap();
        let terminal = self
            .observer
            .acquire_terminal_failure_permit(id, task, &execution)
            .await
            .unwrap();
        self.observer
            .on_task_failed(id, task, &failure, terminal)
            .await
            .unwrap();
        assert_eq!(self.record().await.runner_status, RunnerStatus::Failed);
    }
}

fn progress(request_id: &str) -> Sp1NetworkSubmissionProgress {
    Sp1NetworkSubmissionProgress {
        attempt: 1,
        provider_request_id: request_id.to_owned(),
        submitted_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        network_mode: Sp1NetworkMode::Reserved,
        fulfillment_strategy: Sp1FulfillmentStrategy::Reserved,
        skip_simulation: true,
        cycle_limit: 1_000_000,
        timeout_secs: 3_600,
        max_price_per_pgu: None,
        auction_timeout_secs: None,
    }
}

fn range_proof() -> Proof {
    Proof {
        input: Some(B256::repeat_byte(0x21)),
        quote: Some(r#"{"Compressed":{}}"#.to_owned()),
        uuid: Some("range-program".to_owned()),
        ..Proof::default()
    }
}

fn wrapper_proof() -> Proof {
    Proof {
        proof: Some("0x5150".to_owned()),
        input: Some(B256::repeat_byte(0x22)),
        ..Proof::default()
    }
}

/// A configuration that starts, with a pair that can check network proofs.
fn startup_config(prover: ProverMode) -> Config {
    let mut config = sp1_config(prover);
    config.prover.native.enabled = false;
    config.rpc.pairs[0].sp1_verifier_rpc_url = Some("http://127.0.0.1:1".to_owned());
    config.rpc.pairs[0].sp1_verifier_address = Some(Address::repeat_byte(0x66).to_string());
    config
}

#[cfg(feature = "host")]
#[test]
fn startup_refuses_an_sp1_lane_that_cannot_land() {
    use raiko2_prover::sp1_config::ExecutionMode;

    type Change = fn(&mut Config);
    let refusals: [(&str, Change); 9] = [
        ("prover.etna.sp1_verifier must be nonzero", |config| {
            config.prover.etna.as_mut().unwrap().sp1_verifier = Some(Address::ZERO);
        }),
        ("prover.sp1.rpc_url is invalid", |config| {
            config.prover.sp1.config.rpc_url = Some("not a URL".to_owned());
        }),
        ("requires prover.sp1.mode=prove", |config| {
            config.prover.sp1.config.prover = ProverMode::Local;
            config.prover.sp1.config.mode = ExecutionMode::Execute;
        }),
        ("requires prover.sp1.verify=true", |config| {
            config.prover.sp1.config.verify = false;
        }),
        ("a mock proof cannot land", |config| {
            config.prover.sp1.config.prover = ProverMode::Mock;
        }),
        ("max_blocks to be at most 120", |config| {
            config.prover.etna.as_mut().unwrap().max_blocks = 121;
        }),
        (
            "requires sp1_verifier_rpc_url and sp1_verifier_address for taiko_dev/taiko_dev_l1",
            |config| {
                config.rpc.pairs[0].sp1_verifier_rpc_url = None;
                config.rpc.pairs[0].sp1_verifier_address = None;
            },
        ),
        ("sp1_verifier_address must be set", |config| {
            config.rpc.pairs[0].sp1_verifier_address = None;
        }),
        ("sp1_verifier_address must not be the zero", |config| {
            config.rpc.pairs[0].sp1_verifier_address = Some(Address::ZERO.to_string());
        }),
    ];
    for prover in [ProverMode::Network, ProverMode::Local] {
        let config = startup_config(prover);
        assert!(!config.prover.sp1.enabled);
        config.validate().unwrap();
    }
    for (expected, change) in refusals {
        let mut config = startup_config(ProverMode::Network);
        change(&mut config);
        let error = format!("{:#}", config.validate().unwrap_err());
        assert!(error.contains(expected), "{expected}: {error}");

        // The same settings are not checked while the lane is off.
        config.prover.etna.as_mut().unwrap().sp1_verifier = None;
        config.validate().unwrap();
    }

    let mut config = startup_config(ProverMode::Local);
    config.rpc.pairs[0].sp1_verifier_rpc_url = None;
    config.rpc.pairs[0].sp1_verifier_address = None;
    config.prover.etna.as_mut().unwrap().max_blocks = 120;
    config.validate().unwrap();
}

#[cfg(not(feature = "host"))]
#[test]
fn startup_refuses_an_sp1_lane_without_the_host_feature() {
    let error = startup_config(ProverMode::Network).validate().unwrap_err();
    let error = format!("{error:#}");
    assert!(
        error.contains("requires building raiko2 with host"),
        "{error}"
    );
}

#[tokio::test]
async fn config_and_routes_override_select_the_lanes() {
    for (sp1_verifier, routes, sgx, sp1) in [
        (false, None, true, None),
        (true, None, true, Some("sp1/local")),
        (true, Some("sp1/network"), false, Some("sp1/network")),
        (true, Some("sp1/local"), false, Some("sp1/local")),
        (
            true,
            Some("sp1/network,sgx/remote"),
            true,
            Some("sp1/network"),
        ),
        (true, Some("sgx/remote"), true, None),
        (true, Some("native/local"), false, None),
        (false, Some("sp1/local"), false, None),
    ] {
        let case = format!("sp1_verifier={sp1_verifier} routes={routes:?}");
        let mut config = sp1_config(ProverMode::Local);
        if !sp1_verifier {
            config.prover.etna.as_mut().unwrap().sp1_verifier = None;
        }
        if let Some(routes) = routes {
            config
                .prover
                .apply_routes_override(&routes.parse().unwrap());
        }
        let runtime = memory_runtime();
        let service = service(&runtime, config);
        for (proof_type, route) in [("sgx", sgx.then_some("sgx/remote")), ("sp1", sp1)] {
            let (status, response) = submit(&service.app, proof_type).await;
            if let Some(route) = route {
                assert_eq!(status, StatusCode::OK, "{case} {proof_type}: {response}");
                assert_eq!(response["data"]["route"], route, "{case}");
            } else {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {response}");
                assert_eq!(response["error"], "unsupported_proof_type", "{case}");
            }
        }
        let admitted = usize::from(sgx) + usize::from(sp1.is_some());
        assert_eq!(runtime.list_tasks().await.unwrap().len(), admitted);
    }
}

#[tokio::test]
async fn both_lanes_serve_one_pair_and_keep_their_tasks_apart() {
    let runtime = memory_runtime();
    let mut config = sp1_config(ProverMode::Network);
    config.server.acl.keys.push(ServerAclKey {
        id: "clear".to_owned(),
        key: "clear-key".to_owned(),
        allow: vec![ServerAclFeature::ProverClear],
        rate_limit_per_minute: None,
    });
    let service = service(&runtime, config);
    let sgx = submit_ok(&service.app, "sgx").await;
    let sp1 = submit_ok(&service.app, "sp1").await;
    assert_ne!(sgx["task_id"], sp1["task_id"]);
    assert_eq!(sgx["aggregate"], Value::Null);
    assert_eq!(sgx["prover_type"], Value::Null);
    assert_eq!(sp1["prover_type"], "network");
    assert_eq!(sp1["etna"]["last"], 3);

    let [plan] = <[_; 1]>::try_from(service.sgx.plans()).unwrap();
    assert!(plan.aggregate.is_none());
    let [plan] = <[_; 1]>::try_from(service.sp1.plans()).unwrap();
    let (range, aggregate) = (plan.etna.unwrap(), plan.aggregate.unwrap());
    assert_eq!(range.policy_hash, service.sp1.policy_hash);
    assert!(aggregate.request.proposal_ids.is_empty());
    let [input] = aggregate.inputs.as_slice() else {
        panic!("the wrapper reads exactly one range");
    };
    assert_eq!(*input.dependency, range.task_id(PipelineKey::EtnaSp1));
    assert_eq!(input.artifact.proof_ref, etna_proof_ref(&range));

    for (proof_type, waiting_wrappers) in [("sgx", 0), ("sp1", 1)] {
        let path = format!("/v4/prover/status?proof_type={proof_type}");
        let (_, status) = get_path(service.app.clone(), &path).await;
        let tasks = &status["data"]["tasks"];
        assert_eq!(tasks["running"], 1, "{proof_type}: {status}");
        assert_eq!(tasks["pending"], waiting_wrappers, "{proof_type}: {status}");
    }
    let clear = json!({"proof_type": "sp1"}).to_string();
    let (_, cleared) = post(
        service.app.clone(),
        "/v4/prover/clear",
        clear,
        Some("clear-key"),
    )
    .await;
    assert_eq!(cleared["data"]["cancelled"], 1, "{cleared}");
    for (task, expected) in [(&sgx, "pending"), (&sp1, "cancelled")] {
        let (_, polled) = get(service.app.clone(), task["task_id"].as_str().unwrap()).await;
        assert_eq!(polled["data"]["status"], expected, "{polled}");
    }
}

#[tokio::test]
async fn repost_keeps_a_paid_request_unless_it_is_abandoned() {
    let paid = "0xpaid";
    let other = || TaskFailure::Other("rpc down".to_owned());
    for (name, network_request, failure, kept) in [
        ("range progress", Some(false), other(), true),
        ("wrapper progress", Some(true), other(), true),
        (
            "abandoned",
            Some(false),
            TaskFailure::EtnaSubmissionAbandoned("unfulfillable".to_owned()),
            false,
        ),
        ("no progress", None, other(), false),
    ] {
        let job = Job::admit(memory_runtime(), ProverMode::Network).await;
        let original = job.record().await;
        let stage = match network_request {
            Some(true) => {
                job.succeed(&job.range, range_proof()).await;
                &job.wrapper
            }
            _ => &job.range,
        };
        if network_request.is_some() {
            job.submitted(stage, paid).await;
        }
        job.fail(stage, failure).await;
        assert_eq!(job.poll().await["status"], "failed", "{name}");

        let retried = submit_ok(&job.service.app, "sp1").await;
        assert_eq!(retried["task_id"], job.task_id, "{name}");
        assert_ne!(retried["status"], "failed", "{name}: {retried}");
        let current = job.record().await;
        assert_ne!(current.incarnation_id, original.incarnation_id, "{name}");
        let plans = job.service.sp1.plans();
        assert_eq!(plans.len(), 2, "{name}");
        assert_eq!(format!("{:?}", plans[0]), format!("{:?}", plans[1]));
        let stored = job.checkpoint(stage).await;
        assert_eq!(stored.as_deref(), kept.then_some(paid), "{name}");
    }
}

#[tokio::test]
async fn abandoned_request_does_not_drop_the_request_of_the_other_stage() {
    for range_abandoned in [false, true] {
        let job = Job::admit(memory_runtime(), ProverMode::Network).await;
        job.submitted(&job.range, "0xrange").await;
        job.succeed(&job.range, range_proof()).await;
        job.submitted(&job.wrapper, "0xwrapper").await;
        let abandoned = if range_abandoned {
            // The range runs again because its proof was lost while the wrapper was waiting.
            job.fail(&job.wrapper, TaskFailure::Other("rpc down".to_owned()))
                .await;
            let range_ref = job.record().await.artifact_refs[1].clone();
            job.remove(&range_ref).await;
            submit_ok(&job.service.app, "sp1").await;
            &job.range
        } else {
            &job.wrapper
        };
        let failure = TaskFailure::EtnaSubmissionAbandoned("unfulfillable".to_owned());
        job.fail(abandoned, failure).await;

        submit_ok(&job.service.app, "sp1").await;
        let kept = [
            job.checkpoint(&job.range).await,
            job.checkpoint(&job.wrapper).await,
        ];
        let expected = if range_abandoned {
            [None, Some("0xwrapper".to_owned())]
        } else {
            [Some("0xrange".to_owned()), None]
        };
        assert_eq!(kept, expected);
    }
}

#[tokio::test]
async fn repost_keeps_a_paid_request_when_stored_objects_are_gone() {
    for (name, wrapping, lost) in [
        ("range", false, vec!["input"]),
        ("wrapper", true, vec!["input"]),
        ("wrapper and range", true, vec!["input", "range"]),
    ] {
        let job = Job::admit(memory_runtime(), ProverMode::Network).await;
        let original = job.record().await;
        let input_ref = job.identity.input_ref();
        let stage = if wrapping {
            job.succeed(&job.range, range_proof()).await;
            &job.wrapper
        } else {
            &job.range
        };
        job.submitted(stage, "0xpaid").await;
        job.fail(stage, TaskFailure::Other("rpc down".to_owned()))
            .await;
        for object in lost {
            job.remove(match object {
                "input" => &input_ref,
                _ => &original.artifact_refs[1],
            })
            .await;
        }

        let retried = submit_ok(&job.service.app, "sp1").await;
        assert_ne!(retried["status"], "failed", "{name}: {retried}");
        assert_eq!(job.service.sp1.plans().len(), 2, "{name}");
        assert_eq!(
            job.checkpoint(stage).await.as_deref(),
            Some("0xpaid"),
            "{name}"
        );
        assert!(job.read(&input_ref).await.is_some(), "{name}");
        job.succeed(&job.range, range_proof()).await;
        assert!(job.read(&original.artifact_refs[1]).await.is_some());
    }
}

#[tokio::test]
async fn repost_recovers_when_the_bucket_lost_proof_contents() {
    let store = Arc::new(
        MemoryProofArtifactStore::new("etna".into(), uuid::Uuid::new_v4().to_string()).unwrap(),
    );
    let runtime = Arc::new(RuntimeManager::with_store(store.clone()));
    let job = Job::admit(runtime, ProverMode::Network).await;
    job.submitted(&job.range, "0xrange").await;
    job.succeed(&job.range, range_proof()).await;
    job.submitted(&job.wrapper, "0xwrapper").await;
    job.succeed(&job.wrapper, wrapper_proof()).await;
    let completed = job.record().await;
    assert_eq!(completed.runner_status, RunnerStatus::Completed);
    for proof_ref in &completed.artifact_refs {
        store.lose_content(&ProofArtifactKey {
            network_pair: PAIR.to_owned(),
            pipeline_key: completed.pipeline_key,
            route: completed.route,
            proof_ref: proof_ref.clone(),
        });
    }

    let retried = submit_ok(&job.service.app, "sp1").await;
    assert_ne!(retried["status"], "completed", "{retried}");
    assert_eq!(job.service.sp1.plans().len(), 2);
    for (stage, paid) in [(&job.range, "0xrange"), (&job.wrapper, "0xwrapper")] {
        assert_eq!(job.checkpoint(stage).await.as_deref(), Some(paid));
    }
    let range = Proof {
        quote: Some(r#"{"Compressed":{"other":1}}"#.to_owned()),
        ..range_proof()
    };
    let wrapper = Proof {
        proof: Some("0x5151".to_owned()),
        ..wrapper_proof()
    };
    job.succeed(&job.range, range).await;
    job.succeed(&job.wrapper, wrapper).await;
    let done = submit_ok(&job.service.app, "sp1").await;
    assert_eq!(done["status"], "completed", "{done}");
    assert_eq!(done["proof"], "0x5151");
}

#[tokio::test]
async fn lost_proof_contents_do_not_block_a_route_change() {
    let store = Arc::new(
        MemoryProofArtifactStore::new("etna".into(), uuid::Uuid::new_v4().to_string()).unwrap(),
    );
    let runtime = Arc::new(RuntimeManager::with_store(store.clone()));
    let job = Job::admit(runtime, ProverMode::Network).await;
    job.succeed(&job.range, range_proof()).await;
    job.succeed(&job.wrapper, wrapper_proof()).await;
    let completed = job.record().await;
    store.lose_content(&ProofArtifactKey {
        network_pair: PAIR.to_owned(),
        pipeline_key: completed.pipeline_key,
        route: completed.route,
        proof_ref: completed.artifact_refs[0].clone(),
    });

    let local = service(&job.runtime, sp1_config(ProverMode::Local));
    let moved = submit_ok(&local.app, "sp1").await;
    assert_eq!(moved["route"], "sp1/local");
    assert_ne!(moved["status"], "completed", "{moved}");
    assert_eq!(local.sp1.plans().len(), 1);
}

#[tokio::test]
async fn repost_keeps_a_resource_limit_even_after_a_paid_request() {
    let job = Job::admit(memory_runtime(), ProverMode::Network).await;
    let original = job.record().await;
    job.submitted(&job.range, "0xlimit").await;
    let failure = TaskFailure::EtnaResourceLimit("gas limit exceeded".to_owned());
    job.fail(&job.range, failure).await;
    let retried = submit_ok(&job.service.app, "sp1").await;
    assert_eq!(retried["status"], "failed");
    assert_eq!(retried["error"], "gas limit exceeded");
    assert_eq!(retried["etna"]["error_code"], "resource_limit");
    assert_eq!(job.record().await.incarnation_id, original.incarnation_id);
    assert_eq!(job.service.sp1.plans().len(), 1);
}

#[tokio::test]
async fn repost_after_a_route_change_replaces_the_root() {
    for failed in [false, true] {
        let job = Job::admit(memory_runtime(), ProverMode::Network).await;
        let original = job.record().await;
        job.submitted(&job.range, "0xnetwork").await;
        if failed {
            job.fail(&job.range, TaskFailure::Other("rpc down".to_owned()))
                .await;
        }
        let local = service(&job.runtime, sp1_config(ProverMode::Local));
        let moved = submit_ok(&local.app, "sp1").await;
        assert_eq!(moved["task_id"], job.task_id);
        assert_eq!(moved["route"], "sp1/local");
        assert_eq!(moved["prover_type"], "local");
        assert_ne!(moved["status"], "failed");

        let record = job.record().await;
        assert_ne!(record.incarnation_id, original.incarnation_id);
        let metadata = TaskMetadata::decode_for_record(&record).unwrap();
        assert!(!metadata.has_remote_submission_progress());
        let [plan] = <[_; 1]>::try_from(local.sp1.plans()).unwrap();
        let artifact = &plan.aggregate.unwrap().inputs[0].artifact;
        assert_eq!(artifact.route, route(ProverMode::Local));
        let input = job
            .runtime
            .read_proof_artifact_bytes(
                PAIR,
                PipelineKey::EtnaSp1,
                artifact.route,
                &job.identity.input_ref(),
            )
            .await
            .unwrap();
        assert!(input.is_some(), "the new route needs its own input");
    }
}

#[tokio::test]
async fn range_checkpoint_survives_a_restart_and_only_the_wrapper_completes_the_root() {
    let store = Arc::new(
        MemoryProofArtifactStore::new("etna".into(), uuid::Uuid::new_v4().to_string()).unwrap(),
    );
    let runtime = Arc::new(RuntimeManager::with_store(store.clone()));
    let job = Job::admit(runtime, ProverMode::Network).await;
    job.submitted(&job.range, "0xrange").await;
    assert_eq!(job.checkpoint(&job.wrapper).await, None);

    let restarted = Arc::new(RuntimeManager::with_store(store));
    restarted.initialize().await.unwrap();
    let job = Job::admit(restarted, ProverMode::Network).await;
    assert_eq!(
        job.checkpoint(&job.range).await.as_deref(),
        Some("0xrange"),
        "the restarted host must continue the paid range"
    );

    job.succeed(&job.range, range_proof()).await;
    let record = job.record().await;
    assert_ne!(record.runner_status, RunnerStatus::Completed);
    assert_eq!(record.proof_uri, None);
    let polled = job.poll().await;
    assert_ne!(polled["status"], "completed", "{polled}");
    assert_eq!(polled["proof"], Value::Null);

    job.submitted(&job.wrapper, "0xwrapper").await;
    assert_eq!(
        job.checkpoint(&job.wrapper).await.as_deref(),
        Some("0xwrapper")
    );
    job.succeed(&job.wrapper, wrapper_proof()).await;
    assert_eq!(job.record().await.runner_status, RunnerStatus::Completed);

    // A readable proof is final, whatever the current route is.
    for prover in [ProverMode::Network, ProverMode::Local] {
        let service = service(&job.runtime, sp1_config(prover));
        let completed = submit_ok(&service.app, "sp1").await;
        assert_eq!(completed["task_id"], job.task_id);
        assert_eq!(completed["status"], "completed");
        assert_eq!(completed["proof"], "0x5150");
        assert!(service.sp1.plans().is_empty());
    }
}

/// The fields that the lander and operators read.
fn summary(task: &Value) -> Value {
    json!({
        "status": task["status"],
        "proof": task["proof"],
        "error": task["error"],
        "proposals": task["proposals"],
        "aggregate": {
            "status": task["aggregate"]["status"],
            "proof": task["aggregate"]["proof"],
            "request": task["aggregate"]["runtime"]["provider_request_id"],
        },
        "signed_input": task["etna"].get("signed_input"),
        "error_code": task["etna"].get("error_code"),
    })
}

#[tokio::test]
async fn status_reports_every_phase() {
    let job = Job::admit(memory_runtime(), ProverMode::Network).await;
    let expected = |status: &str, aggregate: &str| {
        json!({
            "status": status,
            "proof": null,
            "error": null,
            "proposals": [],
            "aggregate": {"status": aggregate, "proof": null, "request": null},
            "signed_input": null,
            "error_code": null,
        })
    };
    job.service
        .sp1
        .set_queue(ProofStatus::Pending, ProofStatus::Pending);
    assert_eq!(summary(&job.poll().await), expected("pending", "pending"));

    job.service
        .sp1
        .set_queue(ProofStatus::Proving, ProofStatus::Pending);
    job.submitted(&job.range, "0xrange").await;
    assert_eq!(summary(&job.poll().await), expected("proving", "proving"));

    job.succeed(&job.range, range_proof()).await;
    job.service
        .sp1
        .set_queue(ProofStatus::Completed, ProofStatus::Proving);
    job.submitted(&job.wrapper, "0xwrapper").await;
    let mut wrapping = expected("proving", "proving");
    wrapping["aggregate"]["request"] = json!("0xwrapper");
    assert_eq!(summary(&job.poll().await), wrapping);

    job.succeed(&job.wrapper, wrapper_proof()).await;
    job.service
        .sp1
        .set_queue(ProofStatus::Completed, ProofStatus::Completed);
    let task = job.poll().await;
    let mut completed = expected("completed", "completed");
    completed["proof"] = json!("0x5150");
    completed["aggregate"]["proof"] = json!("0x5150");
    completed["aggregate"]["request"] = json!("0xwrapper");
    assert_eq!(summary(&task), completed);
    assert_eq!(task["proof_ref"], task["aggregate"]["task_id"]);
}

#[tokio::test]
async fn failed_range_reports_its_own_error() {
    for (failure, code) in [
        (TaskFailure::Other("witness is missing".to_owned()), None),
        (
            TaskFailure::EtnaResourceLimit("witness is missing".to_owned()),
            Some("resource_limit"),
        ),
    ] {
        let job = Job::admit(memory_runtime(), ProverMode::Local).await;
        job.fail(&job.range, failure).await;
        job.service
            .sp1
            .set_queue(ProofStatus::Failed, ProofStatus::Failed);
        let task = summary(&job.poll().await);
        assert_eq!(task["status"], "failed", "{task}");
        assert_eq!(task["error"], "witness is missing", "{task}");
        assert_eq!(task["error_code"], json!(code), "{task}");
    }
}

#[tokio::test]
async fn metadata_round_trips_and_rejects_a_foreign_wrapper() {
    let job = Job::admit(memory_runtime(), ProverMode::Network).await;
    job.submitted(&job.range, "0xrange").await;
    job.submitted(&job.wrapper, "0xwrapper").await;
    let record = job.record().await;
    let metadata = TaskMetadata::decode_for_record(&record).unwrap();
    assert_eq!(serde_json::to_value(&metadata).unwrap(), record.metadata);
    let range_ref = etna_proof_ref(&job.identity);
    let wrapper_ref = metadata.aggregate_task_id.unwrap();
    assert_eq!(
        record.artifact_refs,
        [wrapper_ref, range_ref, job.identity.input_ref()]
    );

    let wrapper = record.metadata["aggregate_request"].clone();
    for (pointer, value) in [
        ("/aggregate_requested", json!(false)),
        ("/aggregate_request/request_id", json!("request:0xother")),
        ("/aggregate_request/proposal_ids", json!([3])),
        ("/aggregate_request", Value::Null),
        ("/aggregate_task_id", json!("proof_0xother")),
        ("/runtime/proposals", json!({"proof_0xother": {}})),
    ] {
        let mut foreign = record.clone();
        *foreign.metadata.pointer_mut(pointer).unwrap() = value;
        assert!(
            TaskMetadata::decode_for_record(&foreign).is_err(),
            "{pointer}"
        );
    }

    let sgx = submit_ok(&job.service.app, "sgx").await;
    let mut sgx = job
        .runtime
        .get_task(sgx["task_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    TaskMetadata::decode_for_record(&sgx).unwrap();
    sgx.metadata["aggregate_requested"] = json!(true);
    sgx.metadata["aggregate_request"] = wrapper;
    assert!(TaskMetadata::decode_for_record(&sgx).is_err());
}

/// Real engines on a pair without any reachable RPC: only a stored range can get past preflight.
///
/// `AppState::new` also links the RISC0 prover in a `local-provers` build. CI builds that one
/// without the RISC0 kernels, so this test runs in the SP1-only build.
#[cfg(all(feature = "host", not(feature = "local-provers")))]
#[tokio::test]
async fn replaced_root_reuses_the_published_range() {
    for prover in [ProverMode::Local, ProverMode::Network] {
        let state = AppState::new(startup_config(prover)).await.unwrap();
        let policy = |key| {
            let engine = state.pipelines.get(PAIR, key).unwrap();
            engine.etna_policy_hash().unwrap()
        };
        assert_ne!(policy(PipelineKey::EtnaSgx), policy(PipelineKey::EtnaSp1));

        let app = app::build_router(state.clone());
        let task_id = submit_ok(&app, "sp1").await["task_id"].clone();
        let task_id = task_id.as_str().unwrap();
        let (failed, error) = wait_for_failure(&state, task_id).await;
        assert!(!error.contains("Etna range proof"), "{error}");
        let (_, polled) = get(app.clone(), task_id).await;
        assert_eq!(polled["data"]["error"], json!(error), "{polled}");

        let metadata = TaskMetadata::decode_for_record(&failed).unwrap();
        let artifact = raiko2_runtime::test_support::publish_proof(
            &state.runtime,
            PAIR,
            PipelineKey::EtnaSp1,
            route(prover),
            &etna_proof_ref(&metadata.etna.unwrap().request),
            &serde_json::to_vec(&range_proof()).unwrap(),
        )
        .await
        .unwrap();
        state.runtime.upsert_proof_artifact(artifact).await.unwrap();

        submit_ok(&app, "sp1").await;
        let (replaced, error) = wait_for_failure(&state, task_id).await;
        assert_ne!(replaced.incarnation_id, failed.incarnation_id);
        assert!(
            error.contains("Etna range proof belongs to another SP1 program"),
            "the stored range must reach the wrapper: {error}"
        );

        if prover == ProverMode::Network {
            lost_range_runs_again_before_its_paid_wrapper(&state, &app, replaced).await;
        }
        state.shutdown().await;
    }
}

#[cfg(all(feature = "host", not(feature = "local-provers")))]
async fn lost_range_runs_again_before_its_paid_wrapper(
    state: &AppState,
    app: &Router,
    mut failed: RuntimeTaskRecord,
) {
    let mut metadata = TaskMetadata::decode_for_record(&failed).unwrap();
    metadata
        .upsert_aggregate_sp1_network_runtime(&progress("0xwrapper"), failed.updated_at)
        .unwrap();
    failed.metadata = serde_json::to_value(&metadata).unwrap();
    state.runtime.upsert_task(&failed).await.unwrap();
    let range_ref = &failed.artifact_refs[1];
    let range = state
        .runtime
        .read_proof_artifact_bytes(PAIR, failed.pipeline_key, failed.route, range_ref)
        .await
        .unwrap()
        .unwrap();
    state
        .runtime
        .delete_proof_artifact(
            PAIR,
            failed.pipeline_key,
            failed.route,
            range_ref,
            range.generation,
            &range.content_hash,
        )
        .await
        .unwrap();

    submit_ok(app, "sp1").await;
    let (retried, error) = wait_for_failure(state, &failed.task_id).await;
    let runtime = &retried.metadata["runtime"];
    assert_eq!(runtime["active_stage"], "preflight", "{error}");
    assert_eq!(runtime["aggregate"]["provider_request_id"], "0xwrapper");
}

#[cfg(all(feature = "host", not(feature = "local-provers")))]
async fn wait_for_failure(state: &AppState, task_id: &str) -> (RuntimeTaskRecord, String) {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            let record = state.runtime.get_task(task_id).await.unwrap().unwrap();
            if record.runner_status == RunnerStatus::Failed {
                let error = record.error.clone().unwrap();
                return (record, error);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job must fail without reachable RPCs")
}
