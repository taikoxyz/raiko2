//! Prepare and validate one caller-selected Etna range using read-only network sources.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, EtnaBlockExecutionWitness, etna_devnet_config,
    verify_range_input_acceptance,
};
use raiko2_primitives::ProofType;
use raiko2_prover::{
    gaiko2::{Gaiko2Config, Gaiko2Prover},
    remote_prover::{
        EtnaHostSources, prepare_etna_request,
        protocol::{EtnaHostRequest, RAIKO2_ETNA_MAX_REQUEST_BYTES, Raiko2EtnaRequest},
    },
};
use raiko2_provider::{
    NetworkProvider, RpcClientConfig,
    etna::{EtnaCometProvider, EtnaL1Provider, history::BeaconHistoryProvider},
};
use url::Url;

/// Operator endpoints and policy are independent of the caller's immutable job.
#[derive(Debug, Parser)]
struct Cli {
    /// Existing compact `EtnaHostRequest` JSON containing the exact range, Q and blobs.
    #[arg(long)]
    request: PathBuf,
    /// Fresh output file for the complete verified backend request.
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    l1_rpc: Url,
    #[arg(long)]
    l2_rpc: Url,
    #[arg(long)]
    comet_rpc: Url,
    #[arg(long)]
    beacon_rpc: Url,
    #[arg(long)]
    l1_chain_id: u64,
    #[arg(long)]
    inbox: Address,
    #[arg(long)]
    staking: Address,
    #[arg(long)]
    unsettled_limit: u64,
    /// Concrete SGX child verifier, independent of the Inbox's outer composition.
    #[arg(long)]
    sgx_verifier: Address,
    #[arg(long, default_value_t = 64)]
    max_blocks: usize,
    #[arg(long, default_value_t = 30)]
    rpc_timeout_seconds: u64,
    #[arg(long, default_value_t = 600)]
    prepare_timeout_seconds: u64,
    #[arg(long, default_value_t = 64 * 1024 * 1024)]
    max_rpc_response_bytes: usize,
    /// Optional bounded log lookback for unavailable historical fallback-key getters.
    #[arg(long, default_value_t = 0)]
    max_fallback_log_blocks: u64,
    /// Optional SGX service; both SGX flags are required to submit after native validation.
    #[arg(long, requires = "proof_output")]
    sgx_url: Option<Url>,
    /// Fresh public Proof JSON output, written only after successful SGX response validation.
    #[arg(long, requires = "sgx_url")]
    proof_output: Option<PathBuf>,
}

impl Cli {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.l1_chain_id > 0
                && !self.inbox.is_zero()
                && !self.staking.is_zero()
                && !self.sgx_verifier.is_zero()
                && self.unsettled_limit > 0
                && self.max_blocks > 0
                && self.rpc_timeout_seconds > 0
                && self.prepare_timeout_seconds > 0
                && self.max_rpc_response_bytes > 0,
            "operator policy and resource limits must be nonzero"
        );
        ensure!(!self.output.exists(), "request output already exists");
        if let Some(path) = &self.proof_output {
            ensure!(!path.exists(), "proof output already exists");
        }
        Ok(())
    }
}

struct BoundedJson {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for BoundedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Etna backend packet exceeds byte limit",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_fresh(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .context("create fresh output file")?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn verify_native(
    request: Raiko2EtnaRequest,
    policy: &EtnaAcceptancePolicy,
) -> Result<Raiko2EtnaRequest> {
    let payload = &request.payload;
    let first = payload.input.range.blocks.first().context("empty range")?;
    let config = etna_devnet_config(policy.chain.l2_chain_id, first.execution_header.timestamp)?;
    let witnesses = payload
        .executions
        .iter()
        .map(|resource| EtnaBlockExecutionWitness {
            witness: &resource.witness,
            ancestor_headers: &resource.ancestor_headers,
        })
        .collect::<Vec<_>>();
    let digest = verify_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        &witnesses,
        &payload.shared_state_nodes,
        &config,
        policy,
    )
    .context("complete native Etna acceptance failed")?;
    ensure!(
        digest == payload.expected_statement_hash,
        "native result differs from the immutable caller job"
    );
    Ok(request)
}

fn read_job(path: &Path, max_blocks: usize) -> Result<EtnaHostRequest> {
    let mut input = Vec::new();
    File::open(path)?
        .take(RAIKO2_ETNA_MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() <= RAIKO2_ETNA_MAX_REQUEST_BYTES,
        "caller input exceeds the Etna request byte limit"
    );
    let job: EtnaHostRequest =
        serde_json::from_slice(&input).context("decode compact caller job")?;
    job.validate(max_blocks)?;
    Ok(job)
}

async fn run(cli: Cli) -> Result<()> {
    cli.validate()?;
    let job = read_job(&cli.request, cli.max_blocks)?;
    let timeout = Duration::from_secs(cli.rpc_timeout_seconds);
    let rpc_config = RpcClientConfig {
        timeout_ms: cli.rpc_timeout_seconds.saturating_mul(1_000),
        concurrency_limit: 4,
        ..RpcClientConfig::default()
    };
    let l2 = NetworkProvider::new_etna_pair_with_config(
        cli.l1_rpc.as_str(),
        cli.l2_rpc.as_str(),
        &rpc_config,
        cli.max_rpc_response_bytes,
    )?;
    let comet = EtnaCometProvider::new(cli.comet_rpc, timeout, cli.max_rpc_response_bytes)?;
    let l1 = EtnaL1Provider::new(
        cli.l1_rpc,
        timeout,
        cli.max_rpc_response_bytes,
        cli.max_fallback_log_blocks,
    )?;
    let history = BeaconHistoryProvider::new(cli.beacon_rpc, timeout, cli.max_rpc_response_bytes)?;
    let sources = EtnaHostSources {
        l2: &l2,
        comet: &comet,
        l1: &l1,
        history: &history,
    };
    let policy = EtnaAcceptancePolicy::devnet(
        U256::from(cli.l1_chain_id),
        cli.inbox,
        cli.staking,
        cli.unsettled_limit,
        cli.max_blocks,
    );
    let started = Instant::now();
    let request = tokio::time::timeout(
        Duration::from_secs(cli.prepare_timeout_seconds),
        prepare_etna_request(&job, &sources, &policy, cli.sgx_verifier),
    )
    .await
    .context("Etna preparation deadline elapsed")??;
    let mut encoded = BoundedJson {
        bytes: Vec::new(),
        limit: RAIKO2_ETNA_MAX_REQUEST_BYTES,
    };
    serde_json::to_writer(&mut encoded, &request).context("encode bounded backend packet")?;
    // Strict MPT/execution replay in debug builds needs more than the default thread stack.
    let request = std::thread::Builder::new()
        .name("etna-native-preflight".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || verify_native(request, &policy))?
        .join()
        .map_err(|_| anyhow::anyhow!("native preflight worker panicked"))??;
    write_fresh(&cli.output, &encoded.bytes)?;
    let mut sgx_submitted = false;
    if let (Some(url), Some(output)) = (cli.sgx_url, &cli.proof_output) {
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: url.to_string(),
                timeout_ms: cli.prepare_timeout_seconds.saturating_mul(1_000),
            },
            ProofType::Sgx,
        )?;
        let proof = prover.prove_etna_request(&request, cli.max_blocks).await?;
        write_fresh(output, &serde_json::to_vec(&proof)?)?;
        sgx_submitted = true;
    }
    println!(
        "{}",
        serde_json::json!({
            "status": "etna_host_prepared",
            "native_verified": true,
            "sgx_submitted": sgx_submitted,
            "p": job.statement.input.parent_height,
            "h": job.statement.input.last_height,
            "Q": job.statement.input.l1_reference_block_number,
            "digest": job.expected_statement_hash,
            "blocks": request.payload.input.range.blocks.len(),
            "request_bytes": encoded.bytes.len(),
            "elapsed_ms": started.elapsed().as_millis(),
            "output": cli.output,
            "proof_output": cli.proof_output,
        })
    );
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(cli))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_accepts_the_exact_byte_limit() {
        let mut output = BoundedJson {
            bytes: Vec::new(),
            limit: 3,
        };
        output.write_all(b"abc").unwrap();
        assert_eq!(output.bytes, b"abc");
    }

    #[test]
    fn oversized_write_preserves_the_previously_accepted_prefix() {
        let mut output = BoundedJson {
            bytes: Vec::new(),
            limit: 3,
        };
        output.write_all(b"ab").unwrap();
        let error = output.write_all(b"cd").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(output.bytes, b"ab");
    }
}
