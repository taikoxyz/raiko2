//! Prepare and validate one caller-selected Etna range using read-only network sources.

use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use raiko2_guest_common::etna::EtnaAcceptancePolicy;
use raiko2_primitives::ProofType;
use raiko2_prover::{
    gaiko2::{Gaiko2Config, Gaiko2Prover},
    remote_prover::{
        ETNA_NATIVE_STACK_BYTES, EtnaHostSources, prepare_etna_request, prepare_etna_sp1_request,
        protocol::{EtnaHostRequest, RAIKO2_ETNA_MAX_COMPACT_BYTES},
        verify_native_etna_request,
    },
};
use raiko2_provider::{
    NetworkProvider, RpcClientConfig,
    etna::{EtnaCometProvider, EtnaL1Provider},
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
    /// Dedicated execution witness endpoint. Defaults to --l2-rpc.
    #[arg(long)]
    l2_witness_rpc: Option<Url>,
    #[arg(long)]
    comet_rpc: Url,
    #[arg(long)]
    l1_chain_id: u64,
    #[arg(long)]
    inbox: Address,
    #[arg(long)]
    staking: Address,
    #[arg(long)]
    unsettled_limit: u64,
    /// Concrete SGX child verifier, independent of the Inbox's outer composition.
    #[arg(long, required_unless_present = "sp1")]
    sgx_verifier: Option<Address>,
    /// Prepare an offline SP1 packet for this child verifier, with up to 512 MiB total.
    #[arg(long, value_name = "VERIFIER", conflicts_with_all = ["sgx_verifier", "sgx_url", "proof_output"])]
    sp1: Option<Address>,
    #[arg(long, default_value_t = 64)]
    max_blocks: usize,
    #[arg(long, default_value_t = 30)]
    rpc_timeout_seconds: u64,
    #[arg(long, default_value_t = 600)]
    prepare_timeout_seconds: u64,
    #[arg(long, default_value_t = 160 * 1024 * 1024)]
    max_rpc_response_bytes: usize,
    /// Historical fallback-key log lookback in L1 blocks. Omit to search to genesis, 0 to disable.
    #[arg(long)]
    max_fallback_log_blocks: Option<u64>,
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
                && self
                    .sgx_verifier
                    .or(self.sp1)
                    .is_some_and(|addr| !addr.is_zero())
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

fn read_job(path: &Path, max_blocks: usize) -> Result<EtnaHostRequest> {
    let mut input = Vec::new();
    File::open(path)?
        .take(RAIKO2_ETNA_MAX_COMPACT_BYTES as u64 + 1)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() <= RAIKO2_ETNA_MAX_COMPACT_BYTES,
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
    let l2 = NetworkProvider::new_etna_pair_with_witness_rpc(
        cli.l1_rpc.as_str(),
        cli.l2_rpc.as_str(),
        cli.l2_witness_rpc.as_ref().unwrap_or(&cli.l2_rpc).as_str(),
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
    let sources = EtnaHostSources {
        l2: &l2,
        comet: &comet,
        l1: &l1,
    };
    let policy = EtnaAcceptancePolicy::devnet(
        U256::from(cli.l1_chain_id),
        u64::try_from(job.statement.l2_chain_id).context("Etna L2 chain ID exceeds uint64")?,
        cli.inbox,
        cli.staking,
        cli.unsettled_limit,
        cli.max_blocks,
    );
    let started = Instant::now();
    let (request, encoded) =
        tokio::time::timeout(Duration::from_secs(cli.prepare_timeout_seconds), async {
            if let Some(verifier) = cli.sp1 {
                return Ok::<_, anyhow::Error>(
                    prepare_etna_sp1_request(&job, &sources, &policy, verifier).await?,
                );
            }
            let verifier = cli.sgx_verifier.context("missing SGX child verifier")?;
            let request = prepare_etna_request(&job, &sources, &policy, verifier).await?;
            let encoded = request.encode().context("encode bounded backend packet")?;
            Ok((request, encoded))
        })
        .await
        .context("Etna preparation deadline elapsed")??;
    // Strict MPT/execution replay in debug builds needs more than the default thread stack.
    let request = std::thread::Builder::new()
        .name("etna-native-preflight".to_owned())
        .stack_size(ETNA_NATIVE_STACK_BYTES)
        .spawn(move || {
            verify_native_etna_request(&request, &policy)?;
            Ok::<_, raiko2_primitives::RaikoError>(request)
        })?
        .join()
        .map_err(|_| anyhow::anyhow!("native preflight worker panicked"))??;
    write_fresh(&cli.output, &encoded)?;
    let mut sgx_submitted = false;
    if let (Some(url), Some(output)) = (cli.sgx_url, &cli.proof_output) {
        let prover = Gaiko2Prover::new_for_proof_type(
            &Gaiko2Config {
                base_url: url.to_string(),
                timeout_ms: cli.prepare_timeout_seconds.saturating_mul(1_000),
                tls: raiko2_prover::gaiko2::Gaiko2TlsConfig::default(),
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
            "request_bytes": encoded.len(),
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
    fn offline_sp1_cannot_submit_large_packets_to_sgx() {
        let address = "0x1111111111111111111111111111111111111111";
        let base = [
            "prepare",
            "--request",
            "job.json",
            "--output",
            "out.bin",
            "--l1-rpc",
            "http://localhost:1",
            "--l2-rpc",
            "http://localhost:2",
            "--comet-rpc",
            "http://localhost:3",
            "--l1-chain-id",
            "1",
            "--inbox",
            address,
            "--staking",
            address,
            "--unsettled-limit",
            "1",
        ];
        let parse =
            |args: &[&str]| Cli::try_parse_from(base.into_iter().chain(args.iter().copied()));
        assert!(parse(&[]).is_err());
        assert!(parse(&["--sgx-verifier", address]).unwrap().sp1.is_none());
        let sp1 = parse(&["--sp1", address, "--l2-witness-rpc", "http://localhost:4"]).unwrap();
        assert!(sp1.sgx_verifier.is_none());
        assert_eq!(sp1.l2_witness_rpc.unwrap().port(), Some(4));
        assert!(parse(&["--sp1", address, "--sgx-verifier", address]).is_err());
        assert!(
            parse(&[
                "--sp1",
                address,
                "--sgx-url",
                "http://localhost:5",
                "--proof-output",
                "proof.json"
            ])
            .is_err()
        );
    }
}
