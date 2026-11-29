//! Native same-input collector comparison without guest execution or SP1 estimation.

use std::{
    fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::PathBuf, process::ExitCode,
};

use alethia_reth_evm::zk_gas::pricing::{UnzenGuardInput, UnzenGuardProfile};
use anyhow::{Context, Result, ensure};
use bincode::Options;
use clap::{Parser, ValueEnum};
use raiko2_primitives_shasta::GuestInput;
use raiko2_zkgas_trace::{
    ExecutionProfile,
    guard_experiment::{GuardCollectionMode, collect_proposal_guard_receipts},
};
use zkgas::{
    identity::{canonical_json, executable_identity, sha256_hex},
    output::AtomicFileWriter,
};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Collector {
    Disabled,
    FullShadow,
    ReservesOnly,
}

impl From<Collector> for GuardCollectionMode {
    fn from(value: Collector) -> Self {
        match value {
            Collector::Disabled => Self::Disabled,
            Collector::FullShadow => Self::FullShadow,
            Collector::ReservesOnly => Self::ReservesOnly,
        }
    }
}

#[derive(Debug, Parser)]
#[command(about = "Native offline collector experiment; no guest program or proving")]
struct Args {
    #[arg(long)]
    input_bincode: PathBuf,
    #[arg(long, value_enum)]
    collector: Collector,
    /// Admission is independent of the collector; select it explicitly for reproducibility.
    #[arg(long)]
    execution_profile: ExecutionProfile,
    /// Each timing run needs a distinct immutable output path.
    #[arg(long)]
    output: PathBuf,
}

fn run(args: Args) -> Result<()> {
    const MAX_INPUT: u64 = 512 * 1024 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(&args.input_bincode)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_INPUT,
        "input must be a bounded regular file"
    );
    let mut bytes = Vec::new();
    file.take(MAX_INPUT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_INPUT, "input byte limit exceeded");
    let input: GuestInput = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .with_limit(MAX_INPUT)
        .deserialize(&bytes)
        .context("decode current-format GuestInput")?;
    let canonical = bincode::serialize(&input)?;
    let input_sha256 = sha256_hex(&canonical);
    let canonical_byte_length = canonical.len();
    drop(canonical);
    drop(bytes);
    let observations =
        collect_proposal_guard_receipts(&input, args.collector.into(), args.execution_profile)?;
    let mut profiles = Vec::new();
    if !matches!(args.collector, Collector::Disabled) {
        for (name, profile) in [
            ("linear-key", UnzenGuardProfile::LinearKey),
            ("pair-aware", UnzenGuardProfile::PairAware),
        ] {
            let mut blocks = Vec::new();
            let mut total = 0_u128;
            for block in &observations.blocks {
                let reserves = block
                    .reserves
                    .context("missing observed committed reserves")?;
                let quote = profile.quote_block(UnzenGuardInput {
                    raw_unzen: block.raw_unzen,
                    reserves,
                })?;
                total = total
                    .checked_add(u128::from(quote.total_pgu_equivalent))
                    .context("proposal sum overflow")?;
                blocks.push(quote);
            }
            profiles.push(serde_json::json!({"profile":name,"blocks":blocks,"sum_of_block_pgu_equivalent":total.to_string()}));
        }
    }
    let report = serde_json::json!({
        "schema_version":1,
        "scope":"node_committed",
        "unit":"sp1_pgu_equivalent",
        "kind":"native_collector_experiment",
        "evidence_scope":"Frozen shape conversion and reserves; native timing is neither SP1 PGU nor GPU proof time.",
        "executable":executable_identity()?,
        "guest_input_sha256":input_sha256,
        "canonical_guest_input_bytes":canonical_byte_length,
        "observations":observations,
        "profiles":profiles,
    });
    let mut output = AtomicFileWriter::new(&args.output, 64 * 1024 * 1024)?;
    output.append(&canonical_json(&report)?)?;
    output.append(b"\n")?;
    output.commit()?;
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
