//! Native Shasta GuestInput replay with optional Unzen reserve collection.
use anyhow::Result;
use clap::{Parser, ValueEnum};
use raiko2_unzen_guard::{ExecutionProfile, GuardCollectionMode, collect_proposal_guard_receipts};
use std::path::PathBuf;
use zkgas::{
    MAX_GUEST_INPUT_BYTES, decode_canonical_guest_input, executable_identity, read_bounded_file,
    sha256_hex, validate_new_file_destination, write_new_file,
};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Collector {
    Disabled,
    ReservesOnly,
}

#[derive(Parser)]
#[command(about = "Replay a canonical Shasta GuestInput and report committed Unzen scores")]
struct Args {
    #[arg(long)]
    input_bincode: PathBuf,
    #[arg(long, value_enum)]
    collector: Collector,
    /// Explicit admission profile: legacy-unzen or evm-gas-only.
    #[arg(long)]
    execution_profile: ExecutionProfile,
    /// Publish the completed JSON at a fresh filename.
    #[arg(long)]
    output: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();
    validate_new_file_destination(&args.output)?;
    let bytes = read_bounded_file(&args.input_bincode, MAX_GUEST_INPUT_BYTES)?;
    let input = decode_canonical_guest_input(&bytes)?;
    let input_sha256 = sha256_hex(&bytes);
    let canonical_byte_length = bytes.len();
    drop(bytes);
    let mode = match args.collector {
        Collector::Disabled => GuardCollectionMode::Disabled,
        Collector::ReservesOnly => GuardCollectionMode::ReservesOnly,
    };
    let replay = collect_proposal_guard_receipts(&input, mode, args.execution_profile)?;
    let report = serde_json::json!({
        "schema_version": 1,
        "implementation": "standalone-unzen-guard",
        "scope": "node_committed",
        "unit": "sp1_pgu_equivalent",
        "kind": "native_collector_experiment",
        "executable": executable_identity()?,
        "guest_input_sha256": input_sha256,
        "canonical_guest_input_bytes": canonical_byte_length,
        "observations": {
            "collector": replay.collector,
            "execution_profile": replay.execution_profile,
            "public_output": replay.public_output,
            "native_elapsed_ns": replay.native_elapsed_ns,
            "blocks": replay.blocks,
        },
        "profiles": replay.profiles,
    });
    let mut bytes = serde_json::to_vec(&report)?;
    bytes.push(b'\n');
    write_new_file(&args.output, &bytes, 64 * 1024 * 1024)
}
