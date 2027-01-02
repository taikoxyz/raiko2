use crate::config::{Config, RunnerKind};
use crate::server::state::{AppState, RemoteClients};
use alloy::providers::{Provider as AlloyProvider, ProviderBuilder};
use alloy_signer_local::PrivateKeySigner;
use anyhow::{Context, Result, anyhow, bail};
use raiko2_pipeline::PipelineKey;
use raiko2_primitives::ProofType;
use raiko2_prover::sp1_config::{ExecutionMode as Sp1ExecutionMode, Sp1Config};
use raiko2_provider::rpc::build_rpc_client;
use serde::Serialize;
use url::Url;

#[derive(Debug, Serialize)]
pub struct ReadyCheck {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ReadyCheck {
    const fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    fn err(err: &anyhow::Error) -> Self {
        Self {
            ok: false,
            error: Some(format_error_chain(err)),
        }
    }
}

fn format_error_chain(err: &anyhow::Error) -> String {
    let mut chain = err.chain();
    let Some(root) = chain.next() else {
        return String::new();
    };

    let mut message = root.to_string();
    for source in chain {
        let source = source.to_string();
        if !source.is_empty() {
            message.push_str(": ");
            message.push_str(&source);
        }
    }
    message
}

#[derive(Debug, Serialize)]
pub struct ReadyResponse {
    pub status: &'static str,
    /// Legacy field name retained for compatibility; this covers configured L1/L2 RPC readiness.
    pub reth: ReadyCheck,
    pub runtime: ReadyCheck,
    pub queue: ReadyCheck,
    pub prover: ReadyCheck,
    /// Responsiveness of the accelerator proving backends: the remote SGX/SGXGETH TEE runtimes and,
    /// in `cuda` builds, the local NVIDIA GPUs used by RISC0/SP1 local proving.
    pub accelerator: ReadyCheck,
    /// Liveness of the proving worker pool.
    pub workers: ReadyCheck,
}

pub async fn evaluate_readiness(state: &AppState) -> ReadyResponse {
    let reth = match check_rpc_pairs(&state.config).await {
        Ok(()) => ReadyCheck::ok(),
        Err(err) => ReadyCheck::err(&err),
    };

    let runtime = match state.runtime.check_readiness().await {
        Ok(()) => ReadyCheck::ok(),
        Err(err) => ReadyCheck::err(&err),
    };

    let queue_max_age = std::time::Duration::from_millis(
        state
            .config
            .queue
            .maintenance_interval_ms
            .saturating_mul(3)
            .max(1_000),
    );
    let queue = if state.pipelines.queue_maintenance_ready(queue_max_age) {
        ReadyCheck::ok()
    } else {
        ReadyCheck::err(&anyhow::anyhow!(
            "queue maintenance has not completed within {}ms",
            queue_max_age.as_millis()
        ))
    };

    let prover = match check_prover(&state.config) {
        Ok(()) => ReadyCheck::ok(),
        Err(err) => ReadyCheck::err(&err),
    };

    let accelerator = match check_accelerator_health(&state.config, &state.remote_clients).await {
        Ok(()) => ReadyCheck::ok(),
        Err(err) => ReadyCheck::err(&err),
    };

    let workers = if state.pipelines.workers_healthy() {
        ReadyCheck::ok()
    } else {
        ReadyCheck::err(&anyhow!("proving workers are not alive"))
    };

    readiness_response(reth, runtime, queue, prover, accelerator, workers)
}

const fn readiness_response(
    reth: ReadyCheck,
    runtime: ReadyCheck,
    queue: ReadyCheck,
    prover: ReadyCheck,
    accelerator: ReadyCheck,
    workers: ReadyCheck,
) -> ReadyResponse {
    let status = if reth.ok && runtime.ok && queue.ok && prover.ok && accelerator.ok && workers.ok {
        "ok"
    } else {
        "error"
    };
    ReadyResponse {
        status,
        reth,
        runtime,
        queue,
        prover,
        accelerator,
        workers,
    }
}

pub async fn ensure_startup_ready(config: &Config) -> Result<()> {
    check_rpc_pairs(config)
        .await
        .context("reth readiness failed")?;
    check_prover(config).context("prover readiness failed")?;
    Ok(())
}

async fn check_rpc_pairs(config: &Config) -> Result<()> {
    let client_config = &config.rpc.client;
    for pair in config.rpc.resolved_pairs()? {
        check_rpc_chain_id(
            "l1",
            &pair.key,
            &pair.l1_rpc,
            pair.l1_chain_id(),
            client_config,
        )
        .await?;
        check_rpc_chain_id(
            "l2",
            &pair.key,
            &pair.l2_rpc,
            pair.l2_chain_id(),
            client_config,
        )
        .await?;
        if pair.l2_witness_rpc != pair.l2_rpc {
            check_rpc_chain_id(
                "l2_witness",
                &pair.key,
                &pair.l2_witness_rpc,
                pair.l2_chain_id(),
                client_config,
            )
            .await?;
        }
    }
    Ok(())
}

async fn check_rpc_chain_id(
    kind: &str,
    pair_key: &str,
    rpc_url: &str,
    expected_chain_id: u64,
    client_config: &raiko2_provider::RpcClientConfig,
) -> Result<()> {
    let rpc_client = build_rpc_client(rpc_url, client_config)
        .with_context(|| format!("failed to build {kind} RPC client for {pair_key}"))?;
    let provider = ProviderBuilder::new().connect_client(rpc_client);
    let chain_id = provider
        .get_chain_id()
        .await
        .with_context(|| format!("{kind} eth_chainId failed for {pair_key}"))?;
    if chain_id != expected_chain_id {
        bail!(
            "{kind} chain_id mismatch for {pair_key}: expected {expected_chain_id}, got {chain_id}"
        );
    }
    Ok(())
}

fn check_prover(config: &Config) -> Result<()> {
    config
        .prover
        .validate()
        .context("configured proving capabilities are invalid")?;

    if config.prover.is_enabled(ProofType::Sp1)
        || config.prover.etna_lane(PipelineKey::EtnaSp1).is_some()
    {
        check_sp1_capability(config).context("sp1 capability is invalid")?;
    }

    Ok(())
}

/// Probe the responsiveness of every enabled GPU/accelerator proving backend.
///
/// For each enabled remote TEE prover (SGX/SGXGETH), reached over HTTP via its configured
/// `base_url`, this performs the `/health` probe that the TEE runtime already exposes. In `cuda`
/// builds it also checks that the NVIDIA devices used by local RISC0/SP1 proving are visible.
/// Backends that are not enabled are skipped, so a pure CPU/local configuration reports ready.
async fn check_accelerator_health(config: &Config, clients: &RemoteClients) -> Result<()> {
    for (proof_type, key) in [
        (ProofType::Sgx, PipelineKey::ShastaSgx),
        (ProofType::SgxGeth, PipelineKey::ShastaSgxGeth),
    ] {
        if !config.prover.is_enabled(proof_type) {
            continue;
        }
        clients
            .get(&key)
            .with_context(|| format!("missing {proof_type} client"))?
            .health_check()
            .await
            .with_context(|| format!("{proof_type} accelerator backend is not responsive"))?;
    }
    if config.prover.etna_lane(PipelineKey::EtnaSgx).is_some() {
        clients
            .get(&PipelineKey::EtnaSgx)
            .context("missing Etna SGX client")?
            .etna_capability_check()
            .await
            .context("Etna SGX backend capability check failed")?;
    }
    #[cfg(feature = "cuda")]
    check_local_cuda_devices(config)
        .await
        .context("local CUDA proving devices are not available")?;
    Ok(())
}

/// NVIDIA devices the enabled local GPU provers need. Default when no local GPU proving is enabled.
///
/// In `cuda` builds RISC0 local proving runs in-process on the first device CUDA exposes to raiko2
/// (after `CUDA_VISIBLE_DEVICES`). SP1 local proving runs `sp1-gpu-server` with
/// `CUDA_VISIBLE_DEVICES=<sp1.cuda_device_id>` (default 0), which overrides the parent's setting,
/// so that id indexes the host's devices. Any enabled SP1 local runner counts, whatever the
/// configured `prover`/`mode`: request overrides may switch mock to local and execute to prove.
#[derive(Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
struct GpuRequirements {
    risc0: bool,
    sp1_device: Option<u32>,
}

#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
fn gpu_requirements(config: &Config) -> GpuRequirements {
    let risc0 = matches!(
        config.prover.runner(ProofType::Risc0),
        Some(RunnerKind::Local)
    ) && !config.prover.risc0.mock;
    let sp1_gpu = sp1_runs_on(config, RunnerKind::Local);
    GpuRequirements {
        risc0,
        sp1_device: sp1_gpu.then(|| config.prover.sp1.cuda_device_id.unwrap_or(0)),
    }
}

/// One `nvidia-smi --query-gpu=index,uuid --format=csv,noheader` row.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
struct NvidiaGpu {
    index: u32,
    uuid: String,
}

#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
fn parse_nvidia_gpus(stdout: &str) -> Result<Vec<NvidiaGpu>> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (index, uuid) = line
                .split_once(',')
                .ok_or_else(|| anyhow!("unexpected nvidia-smi row {line:?}"))?;
            Ok(NvidiaGpu {
                index: index
                    .trim()
                    .parse()
                    .with_context(|| format!("unexpected nvidia-smi index in {line:?}"))?,
                uuid: uuid.trim().to_string(),
            })
        })
        .collect()
}

/// Host device indices CUDA exposes to this process after `CUDA_VISIBLE_DEVICES`, in CUDA order.
/// `Dockerfile.cuda` sets `CUDA_DEVICE_ORDER=PCI_BUS_ID`, so CUDA indices equal `nvidia-smi`'s.
///
/// Follows CUDA's rules: unset exposes every device; entries are indices or unique prefixes of
/// `GPU-` UUIDs; the first invalid, ambiguous, or repeated entry hides it and every later entry,
/// so `-1` or an empty value exposes none. MIG instances are not supported: `nvidia-smi` lists
/// only parent GPU UUIDs here, so a `MIG-` entry counts as invalid and readiness fails closed.
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
fn cuda_visible_devices(gpus: &[NvidiaGpu], cuda_visible_devices: Option<&str>) -> Vec<u32> {
    let Some(visible) = cuda_visible_devices else {
        return gpus.iter().map(|gpu| gpu.index).collect();
    };
    let mut selected: Vec<u32> = Vec::new();
    for entry in visible.split(',').map(str::trim) {
        let index = if entry.starts_with("GPU-") {
            let mut matches = gpus.iter().filter(|gpu| gpu.uuid.starts_with(entry));
            match (matches.next(), matches.next()) {
                (Some(gpu), None) => Some(gpu.index),
                _ => None,
            }
        } else {
            entry
                .parse::<u32>()
                .ok()
                .filter(|index| gpus.iter().any(|gpu| gpu.index == *index))
        };
        match index {
            Some(index) if !selected.contains(&index) => selected.push(index),
            _ => break,
        }
    }
    selected
}

#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
fn check_gpu_requirements(
    requirements: &GpuRequirements,
    gpus: &[NvidiaGpu],
    cuda_visible_devices_env: Option<&str>,
) -> Result<()> {
    // RISC0 runs in-process on the first device CUDA exposes to raiko2.
    let risc0_device = if requirements.risc0 {
        let Some(device) = cuda_visible_devices(gpus, cuda_visible_devices_env)
            .first()
            .copied()
        else {
            bail!(
                "RISC0 local GPU proving sees no CUDA device ({} on the host, CUDA_VISIBLE_DEVICES={})",
                gpus.len(),
                cuda_visible_devices_env.unwrap_or("<unset>")
            );
        };
        Some(device)
    } else {
        None
    };
    if let Some(device_id) = requirements.sp1_device {
        if !gpus.iter().any(|gpu| gpu.index == device_id) {
            bail!(
                "SP1 local GPU proving uses CUDA device {device_id}, but nvidia-smi reports {} device(s)",
                gpus.len()
            );
        }
        // sp1-gpu-server's memory pool never returns memory, so sharing a GPU with RISC0 runs
        // RISC0 out of memory after the first SP1 proof.
        if risc0_device == Some(device_id) {
            bail!(
                "RISC0 and SP1 local GPU proving both use CUDA device {device_id}; set \
                 prover.sp1.cuda_device_id to another device or move RISC0 with CUDA_VISIBLE_DEVICES"
            );
        }
    }
    Ok(())
}

/// `nvidia-smi` devices, cached briefly so frequent `/ready` probes do not spawn a process each.
#[cfg(feature = "cuda")]
async fn nvidia_gpus() -> Result<Vec<NvidiaGpu>> {
    use std::sync::LazyLock;
    use std::time::{Duration, Instant};

    const NVIDIA_SMI_TIMEOUT: Duration = Duration::from_secs(10);
    const CACHE_TTL: Duration = Duration::from_secs(5);
    type Cached = Option<(Instant, std::result::Result<Vec<NvidiaGpu>, String>)>;
    static CACHE: LazyLock<tokio::sync::Mutex<Cached>> =
        LazyLock::new(|| tokio::sync::Mutex::new(None));

    let mut cache = CACHE.lock().await;
    if let Some((at, result)) = cache.as_ref()
        && at.elapsed() < CACHE_TTL
    {
        return result.clone().map_err(|err| anyhow!(err));
    }
    let result = async {
        let output = tokio::time::timeout(
            NVIDIA_SMI_TIMEOUT,
            tokio::process::Command::new("nvidia-smi")
                .args(["--query-gpu=index,uuid", "--format=csv,noheader"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .context("nvidia-smi timed out")?
        .context("failed to run nvidia-smi")?;
        if !output.status.success() {
            bail!(
                "nvidia-smi exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_nvidia_gpus(&String::from_utf8_lossy(&output.stdout))
    }
    .await
    .map_err(|err| format_error_chain(&err));
    *cache = Some((Instant::now(), result.clone()));
    result.map_err(|err| anyhow!(err))
}

#[cfg(feature = "cuda")]
async fn check_local_cuda_devices(config: &Config) -> Result<()> {
    let requirements = gpu_requirements(config);
    if requirements == GpuRequirements::default() {
        return Ok(());
    }
    let gpus = nvidia_gpus().await?;
    let cuda_visible_devices_env = std::env::var("CUDA_VISIBLE_DEVICES").ok();
    check_gpu_requirements(&requirements, &gpus, cuda_visible_devices_env.as_deref())?;
    // An sp1-gpu-server that failed, hung, or died stays unready until it is replaced.
    if let Some(message) = describe_cuda_failures(&raiko2_prover::sp1::cuda_device_failures()) {
        bail!(message);
    }
    Ok(())
}

/// Summarizes SP1 CUDA servers that are down, or `None` when every started server is healthy.
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
fn describe_cuda_failures(failures: &[(u32, String)]) -> Option<String> {
    if failures.is_empty() {
        return None;
    }
    let devices = failures
        .iter()
        .map(|(device_id, failure)| format!("device {device_id}: {failure}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some(format!("sp1-gpu-server unavailable ({devices})"))
}

fn sp1_network_credentials_required(config: &Config) -> bool {
    sp1_runs_on(config, RunnerKind::Network)
}

/// Whether proposal requests or the Etna SP1 lane prove with this runner.
fn sp1_runs_on(config: &Config, runner: RunnerKind) -> bool {
    let etna = config.prover.etna_lane(PipelineKey::EtnaSp1);
    config.prover.runner(ProofType::Sp1) == Some(runner)
        || etna.is_some_and(|route| route.runner == runner)
}

fn check_sp1_capability(config: &Config) -> Result<()> {
    check_sp1_prover(config)
}

fn check_sp1_prover(config: &Config) -> Result<()> {
    let sp1 = &config.prover.sp1;

    if sp1_network_credentials_required(config) {
        let pairs = config.rpc.resolved_pairs()?;
        // Proposal requests always use the first pair.
        let proposals = pairs
            .first()
            .filter(|_| config.prover.is_enabled(ProofType::Sp1));
        let etna = config
            .prover
            .enabled_etna()
            .filter(|_| config.prover.etna_lane(PipelineKey::EtnaSp1).is_some())
            .and_then(|etna| pairs.iter().find(|pair| etna.serves(pair)));
        for pair in proposals.into_iter().chain(etna) {
            if matches!(sp1.mode, Sp1ExecutionMode::Prove)
                && sp1.verify
                && sp1_effective_pair_config(sp1, pair).remote_verify.is_none()
            {
                bail!(
                    "sp1 network verification is not enabled for network pair {}",
                    pair.key
                );
            }
        }
        let private_key = std::env::var("NETWORK_PRIVATE_KEY")
            .context("NETWORK_PRIVATE_KEY must be set for sp1.prover=network")?;
        let _: PrivateKeySigner = private_key
            .parse()
            .context("NETWORK_PRIVATE_KEY is invalid")?;
    }

    if let Some(rpc_url) = sp1.rpc_url.as_deref() {
        Url::parse(rpc_url).context("sp1.rpc_url is not a valid URL")?;
    }

    Ok(())
}

fn sp1_effective_pair_config(
    global: &Sp1Config,
    pair: &crate::config::ResolvedNetworkPair,
) -> Sp1Config {
    pair.sp1_system()
        .map_or_else(|| global.clone(), |system| system.applied_to(global))
}

#[cfg(test)]
mod tests {
    use super::{
        GpuRequirements, NvidiaGpu, ReadyCheck, check_gpu_requirements, check_prover,
        cuda_visible_devices, describe_cuda_failures, format_error_chain, gpu_requirements,
        parse_nvidia_gpus, readiness_response, sp1_effective_pair_config,
        sp1_network_credentials_required,
    };
    use crate::config::Config;
    use raiko2_prover::sp1_config::{
        ExecutionMode as Sp1ExecutionMode, ProverMode as Sp1ProverMode, Sp1RemoteVerifyConfig,
    };

    fn set_routes(config: &mut Config, routes: &str) {
        config
            .prover
            .apply_routes_override(&routes.parse().expect("valid prover routes"));
    }

    #[tokio::test]
    async fn ready_uses_startup_identity_after_secret_rotation() -> anyhow::Result<()> {
        use crate::server::{
            AppState, app,
            state::{StaticPipelineFactory, build_remote_clients, enabled_pipeline_registrations},
        };
        use axum::{Json, Router, body::Body, http::Request, routing::post};
        use raiko2_runtime::RuntimeManager;
        use serde_json::{Value, json};
        use std::{fs, sync::Arc};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        use tokio_rustls::{
            TlsAcceptor,
            rustls::{
                self, RootCertStore, ServerConfig, pki_types::PrivatePkcs8KeyDer,
                server::WebPkiClientVerifier,
            },
        };
        use tower::ServiceExt;

        let mut config = Config::default();
        set_routes(&mut config, "sgx/remote");
        let pair = config.rpc.resolved_pairs()?.remove(0);
        let endpoints = &mut config.rpc.pairs[0];
        for (url, id) in [
            (&mut endpoints.l1_rpc, pair.l1_chain_id()),
            (&mut endpoints.l2_rpc, pair.l2_chain_id()),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            *url = Some(format!("http://{}", listener.local_addr()?));
            let router = Router::new().route(
                "/",
                post(move |Json(req): Json<Value>| async move {
                    Json(json!({"jsonrpc":"2.0", "id":req["id"], "result":format!("0x{id:x}")}))
                }),
            );
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        }

        let server = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let client = rcgen::generate_simple_self_signed(vec!["client.example".into()])?;
        let dir = tempfile::tempdir()?;
        let cert = dir.path().join("client.crt");
        let key = dir.path().join("client.key");
        let ca = dir.path().join("server-ca.crt");
        fs::write(&cert, client.cert.pem())?;
        fs::write(&key, client.key_pair.serialize_pem())?;
        fs::write(&ca, server.cert.pem())?;
        let mut roots = RootCertStore::empty();
        roots.add(client.cert.der().clone())?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .build()?;
        let tls = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![server.cert.der().clone()],
                PrivatePkcs8KeyDer::from(server.key_pair.serialize_der()).into(),
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        config.prover.sgx.base_url = format!("https://{}", listener.local_addr()?);
        config.prover.sgx.tls = raiko2_prover::gaiko2::Gaiko2TlsConfig {
            client_certificate_path: Some(cert),
            client_private_key_path: Some(key),
            server_ca_certificate_path: Some(ca),
        };
        let service = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = acceptor.accept(socket).await.unwrap();
            let mut request = [0_u8; 12];
            socket.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, b"GET /health ");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            socket.flush().await.unwrap();
        });
        // Exercise startup client loading without linking local prover kernels into fixture tests.
        config.validate()?;
        let lanes = enabled_pipeline_registrations(&config)?;
        let clients = build_remote_clients(&config, &lanes)?;
        let state = AppState::with_clients(
            Arc::new(config),
            Arc::new(StaticPipelineFactory::default()),
            Arc::new(RuntimeManager::new("raiko2-ready-mtls")?),
            clients,
        );
        dir.close()?;
        let response = app::build_router(state.clone())
            .oneshot(Request::get("/ready").body(Body::empty())?)
            .await?;
        let body: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 16384).await?)?;
        assert_eq!(body["accelerator"]["ok"], true, "{body}");
        tokio::time::timeout(std::time::Duration::from_secs(10), service).await??;
        state.shutdown().await;
        Ok(())
    }

    fn etna_config(sgx_url: &str) -> Config {
        let mut config = Config::default();
        config.prover.etna = Some(
            serde_json::from_value(serde_json::json!({
                "inbox": "0x2222222222222222222222222222222222222222",
                "staking": "0x3333333333333333333333333333333333333333",
                "unsettled_limit": 64,
                "sgx_verifier": "0x4444444444444444444444444444444444444444",
                "sgx_url": sgx_url,
                "comet_rpc": "http://127.0.0.1:1",
            }))
            .unwrap(),
        );
        config
    }

    #[tokio::test]
    async fn etna_followup_readiness_rejects_a_healthy_shasta_only_backend() {
        use axum::{Router, routing::get};

        let router = Router::new().route("/health", get(|| async { "ok" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = etna_config(&base_url);
        let clients = crate::server::state::build_remote_clients(&config, &[]).unwrap();
        let result = super::check_accelerator_health(&config, &clients).await;
        server.abort();
        assert!(
            result.is_err(),
            "generic health cannot establish Etna capability"
        );
    }

    /// An Etna config that serves only SP1 ranges. Proposals do not use SP1.
    fn etna_sp1_config(route: &str) -> Config {
        let mut config = etna_config("http://127.0.0.1:1");
        config.prover.etna.as_mut().unwrap().sp1_verifier =
            Some(alloy_primitives::Address::repeat_byte(0x55));
        set_routes(&mut config, route);
        config.prover.sp1.enabled = false;
        config
    }

    #[tokio::test]
    async fn etna_sp1_lane_does_not_need_the_sgx_service() {
        let config = etna_sp1_config("sp1/network");
        let clients = crate::server::state::build_remote_clients(&config, &[]).unwrap();
        assert!(clients.is_empty());
        super::check_accelerator_health(&config, &clients)
            .await
            .unwrap();
    }

    #[test]
    fn etna_sp1_lane_needs_what_its_runner_needs() {
        let network = etna_sp1_config("sp1/network");
        assert!(sp1_network_credentials_required(&network));
        assert_eq!(gpu_requirements(&network), GpuRequirements::default());

        let local = etna_sp1_config("sp1/local");
        assert!(!sp1_network_credentials_required(&local));
        assert_eq!(gpu_requirements(&local).sp1_device, Some(0));

        let mut off = etna_sp1_config("sp1/network");
        off.prover.etna.as_mut().unwrap().sp1_verifier = None;
        assert!(!sp1_network_credentials_required(&off));
    }

    fn failed_check(message: &str) -> ReadyCheck {
        ReadyCheck {
            ok: false,
            error: Some(message.to_string()),
        }
    }

    #[test]
    fn readiness_ok_only_when_every_check_passes() {
        let response = readiness_response(
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
        );
        assert_eq!(response.status, "ok");
        assert!(response.accelerator.ok);
        assert!(response.workers.ok);
    }

    #[test]
    fn readiness_errors_when_accelerator_backend_is_down() {
        let response = readiness_response(
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            failed_check("sgx accelerator backend is not responsive"),
            ReadyCheck::ok(),
        );
        assert_eq!(response.status, "error");
        assert!(!response.accelerator.ok);
        assert!(response.workers.ok);
    }

    #[test]
    fn readiness_errors_when_workers_are_down() {
        let response = readiness_response(
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            ReadyCheck::ok(),
            failed_check("proving workers are not alive"),
        );
        assert_eq!(response.status, "error");
        assert!(response.accelerator.ok);
        assert!(!response.workers.ok);
    }

    #[test]
    fn sp1_effective_pair_config_honors_global_remote_verify() {
        let mut config = Config::default();
        config.prover.sp1.remote_verify = Some(Sp1RemoteVerifyConfig {
            rpc_url: "https://global-verifier.example.com".to_string(),
            verifier_address: "0x0000000000000000000000000000000000000001".to_string(),
        });
        let pair = config
            .rpc
            .resolved_pairs()
            .expect("resolve default pair")
            .remove(0);

        let effective = sp1_effective_pair_config(&config.prover.sp1, &pair);

        assert_eq!(
            effective
                .remote_verify
                .expect("global remote verifier")
                .rpc_url,
            "https://global-verifier.example.com"
        );
    }

    #[test]
    fn sp1_effective_pair_config_uses_pair_remote_verify_when_present() {
        let mut config = Config::default();
        config.prover.sp1.remote_verify = Some(Sp1RemoteVerifyConfig {
            rpc_url: "https://global-verifier.example.com".to_string(),
            verifier_address: "0x0000000000000000000000000000000000000001".to_string(),
        });
        let mut pair = config
            .rpc
            .resolved_pairs()
            .expect("resolve default pair")
            .remove(0);
        pair.sp1_verifier_rpc_url = Some("https://pair-verifier.example.com".to_string());
        pair.sp1_verifier_address = Some("0x0000000000000000000000000000000000000002".to_string());

        let effective = sp1_effective_pair_config(&config.prover.sp1, &pair);

        assert_eq!(
            effective
                .remote_verify
                .expect("pair remote verifier")
                .rpc_url,
            "https://pair-verifier.example.com"
        );
    }

    #[test]
    fn combined_sgx_and_sp1_still_checks_sp1() {
        let mut config = Config::default();
        set_routes(&mut config, "sp1/network,sgx/remote");
        config.prover.sgx.base_url = "http://127.0.0.1:9090".to_string();

        config
            .prover
            .validate()
            .expect("base prover validation must pass");

        let err = check_prover(&config)
            .expect_err("missing SP1 network verification must fail readiness");
        assert!(
            format_error_chain(&err)
                .contains("sp1 network verification is not enabled for network pair")
        );
    }

    #[test]
    fn sp1_local_skips_network_credentials() {
        let mut config = Config::default();
        set_routes(&mut config, "sp1/local");
        config.prover.sp1.prover = Sp1ProverMode::Local;

        assert!(!sp1_network_credentials_required(&config));
        check_prover(&config).expect("sp1/local must not require network credentials");
    }

    #[test]
    fn sp1_network_credentials_follow_sp1_prover_mode() {
        let mut config = Config::default();
        set_routes(&mut config, "native/local");
        config.prover.sp1.prover = Sp1ProverMode::Network;
        assert!(!sp1_network_credentials_required(&config));

        set_routes(&mut config, "sp1/local");
        assert!(!sp1_network_credentials_required(&config));

        set_routes(&mut config, "sp1/network");
        assert!(sp1_network_credentials_required(&config));
    }

    fn gpus(count: u32) -> Vec<NvidiaGpu> {
        (0..count)
            .map(|index| NvidiaGpu {
                index,
                uuid: format!("GPU-{index}aaaaaaa-0000-0000-0000-000000000000"),
            })
            .collect()
    }

    #[test]
    fn gpus_not_required_without_local_zk_proving() {
        let mut config = Config::default();
        set_routes(&mut config, "sp1/network,sgx/remote");

        assert_eq!(gpu_requirements(&config), GpuRequirements::default());
    }

    #[test]
    fn gpus_not_required_for_mock_risc0_or_network_sp1() {
        let mut config = Config::default();
        set_routes(&mut config, "risc0/local,sp1/network");
        config.prover.risc0.mock = true;

        assert_eq!(gpu_requirements(&config), GpuRequirements::default());
    }

    #[test]
    fn sp1_local_runner_needs_a_gpu_even_when_configured_for_execute_or_mock() {
        // Request overrides may switch a local SP1 runner from execute to prove, or mock to local.
        for (prover, mode) in [
            (Sp1ProverMode::Local, Sp1ExecutionMode::Execute),
            (Sp1ProverMode::Mock, Sp1ExecutionMode::Prove),
        ] {
            let mut config = Config::default();
            set_routes(&mut config, "risc0/local,sp1/local");
            config.prover.risc0.mock = false;
            config.prover.sp1.prover = prover;
            config.prover.sp1.mode = mode;

            assert_eq!(
                gpu_requirements(&config),
                GpuRequirements {
                    risc0: true,
                    sp1_device: Some(0),
                },
                "{prover:?}/{mode:?}"
            );
            // Default placement puts both on device 0, which readiness rejects.
            let requirements = gpu_requirements(&config);
            assert!(check_gpu_requirements(&requirements, &gpus(2), None).is_err());
        }
    }

    #[test]
    fn gpu_requirements_cover_risc0_and_configured_sp1_device() {
        let mut config = Config::default();
        set_routes(&mut config, "risc0/local,sp1/local");
        config.prover.risc0.mock = false;
        config.prover.sp1.prover = Sp1ProverMode::Local;
        config.prover.sp1.mode = Sp1ExecutionMode::Prove;
        config.prover.sp1.cuda_device_id = Some(1);

        assert_eq!(
            gpu_requirements(&config),
            GpuRequirements {
                risc0: true,
                sp1_device: Some(1),
            }
        );
    }

    #[test]
    fn nvidia_smi_rows_parse_index_and_uuid() {
        let parsed = parse_nvidia_gpus("0, GPU-abc\n1, GPU-def\n\n").expect("valid rows");

        assert_eq!(
            parsed,
            vec![
                NvidiaGpu {
                    index: 0,
                    uuid: "GPU-abc".to_string()
                },
                NvidiaGpu {
                    index: 1,
                    uuid: "GPU-def".to_string()
                },
            ]
        );
        assert!(parse_nvidia_gpus("garbage").is_err());
    }

    #[test]
    fn cuda_visible_devices_follow_cuda_rules() {
        let host = gpus(2);

        assert_eq!(cuda_visible_devices(&host, None), vec![0, 1]);
        assert_eq!(cuda_visible_devices(&host, Some("1")), vec![1]);
        assert_eq!(cuda_visible_devices(&host, Some("1,0")), vec![1, 0]);
        assert_eq!(cuda_visible_devices(&host, Some("GPU-1aaa")), vec![1]);
        assert!(cuda_visible_devices(&host, Some("-1")).is_empty());
        assert!(cuda_visible_devices(&host, Some("")).is_empty());
        assert!(cuda_visible_devices(&host, Some("2,0")).is_empty());
        assert_eq!(cuda_visible_devices(&host, Some("0,7,1")), vec![0]);
        assert_eq!(cuda_visible_devices(&host, Some("0,0")), vec![0]);
    }

    #[test]
    fn ambiguous_uuid_prefix_hides_the_entry() {
        let host = vec![
            NvidiaGpu {
                index: 0,
                uuid: "GPU-aaaa1111".to_string(),
            },
            NvidiaGpu {
                index: 1,
                uuid: "GPU-aaaa2222".to_string(),
            },
        ];

        assert!(cuda_visible_devices(&host, Some("GPU-aaaa")).is_empty());
        assert_eq!(cuda_visible_devices(&host, Some("GPU-aaaa2")), vec![1]);
    }

    #[test]
    fn gpu_check_rejects_hidden_missing_or_shared_devices() {
        let both = GpuRequirements {
            risc0: true,
            sp1_device: Some(1),
        };

        assert!(check_gpu_requirements(&both, &gpus(2), None).is_ok());
        let hidden = check_gpu_requirements(&both, &gpus(2), Some("-1"))
            .expect_err("RISC0 needs a visible device")
            .to_string();
        assert!(hidden.contains("RISC0"), "{hidden}");
        let missing = check_gpu_requirements(&both, &gpus(1), None)
            .expect_err("SP1 device 1 needs two devices")
            .to_string();
        assert!(missing.contains("SP1"), "{missing}");
        // RISC0 moved onto device 1 collides with SP1.
        let shared = check_gpu_requirements(&both, &gpus(2), Some("1"))
            .expect_err("RISC0 and SP1 must not share a GPU")
            .to_string();
        assert!(shared.contains("both use CUDA device 1"), "{shared}");
        let default_ids = GpuRequirements {
            risc0: true,
            sp1_device: Some(0),
        };
        assert!(check_gpu_requirements(&default_ids, &gpus(2), None).is_err());
        // SP1's server ignores the parent's CUDA_VISIBLE_DEVICES, so only RISC0 is affected.
        let sp1_only = GpuRequirements {
            risc0: false,
            sp1_device: Some(1),
        };
        assert!(check_gpu_requirements(&sp1_only, &gpus(2), Some("-1")).is_ok());
    }

    #[test]
    fn cuda_failures_are_reported_per_device() {
        assert_eq!(describe_cuda_failures(&[]), None);
        assert_eq!(
            describe_cuda_failures(&[
                (0, "socket closed".to_string()),
                (1, "start failed".to_string()),
            ])
            .as_deref(),
            Some("sp1-gpu-server unavailable (device 0: socket closed; device 1: start failed)")
        );
    }

    // NETWORK_PRIVATE_KEY is checked after the verifier, so it can be unset here.
    fn verifier_error(config: &Config) -> Option<String> {
        check_prover(config)
            .err()
            .map(|err| format_error_chain(&err))
            .filter(|error| error.contains("sp1 network verification is not enabled"))
    }

    #[test]
    fn the_example_config_has_an_sp1_verifier() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        let config = Config::from_file(path.as_ref()).expect("parse config.example.toml");
        assert_eq!(verifier_error(&config), None);
    }

    #[test]
    fn only_the_pair_that_serves_proposals_needs_an_sp1_verifier() {
        let mut config = Config::default();
        set_routes(&mut config, "sp1/network");
        let mut other = config.rpc.pairs[0].clone();
        other.network = "taiko_dev".to_string();
        other.l1_network = "taiko_dev_l1".to_string();
        config.rpc.pairs[0].sp1_verifier_rpc_url = Some("https://verifier.example.com".to_string());
        config.rpc.pairs[0].sp1_verifier_address =
            Some("0x0000000000000000000000000000000000000001".to_string());
        config.rpc.pairs.push(other);

        assert_eq!(verifier_error(&config), None);

        config.rpc.pairs.reverse();
        let error = verifier_error(&config).expect("the first pair has no verifier");
        assert!(error.contains("taiko_dev/taiko_dev_l1"), "{error}");
    }

    #[cfg(all(feature = "etna-host", feature = "host"))]
    #[test]
    fn the_etna_sp1_lane_needs_a_verifier_on_its_own_pair() {
        let mut config = etna_sp1_config("sp1/network");
        let mut etna = config.rpc.pairs[0].clone();
        etna.network = "taiko_dev".to_string();
        etna.l1_network = "taiko_dev_l1".to_string();
        config.rpc.pairs.push(etna);
        let error = verifier_error(&config).expect("the Etna pair has no verifier");
        assert!(error.contains("taiko_dev/taiko_dev_l1"), "{error}");

        let etna = &mut config.rpc.pairs[1];
        etna.sp1_verifier_rpc_url = Some("https://verifier.example.com".to_string());
        etna.sp1_verifier_address = Some("0x0000000000000000000000000000000000000001".to_string());
        assert_eq!(verifier_error(&config), None);

        // Proposals use the first pair, so both pairs count once both are enabled.
        config.prover.sp1.enabled = true;
        let error = verifier_error(&config).expect("the first pair has no verifier");
        assert!(!error.contains("taiko_dev/taiko_dev_l1"), "{error}");
    }
}
