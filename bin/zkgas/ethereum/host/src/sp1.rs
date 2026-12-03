//! CPU execution against an explicit pinned Ethereum benchmark ELF.
use std::{path::PathBuf, time::Instant};

use anyhow::{Context, Result, anyhow, ensure};
use clap::Parser;
use ethereum_workload_core::{encode_result, validate_ethereum_block};
use serde_json::{Value, json};
use sp1_sdk::blocking::{Prover, ProverClient, SP1Stdin};

use crate::report::{InputArgs, envelope, publish};

#[derive(Parser)]
#[command(about = "Measure one Ethereum Mainnet input with a pinned SP1 program on CPU")]
pub struct Sp1Args {
    #[command(flatten)]
    input: InputArgs,
    #[arg(long)]
    elf: PathBuf,
    #[arg(long)]
    elf_sha256: String,
    #[arg(long, default_value_t = 1_000_000_000_000, value_parser = clap::value_parser!(u64).range(1..))]
    max_cycles: u64,
    #[arg(long)]
    output: PathBuf,
}

fn options_report(mut core: Value, max_cycles: u64) -> Result<Value> {
    // SDK 6.8.1 represents presets as a HashSet and reads core limits from the environment.
    let presets = core["retained_events_presets"]
        .as_array_mut()
        .context("SDK retained events unavailable")?;
    ensure!(
        presets.iter().all(Value::is_string),
        "unknown SDK retained event"
    );
    presets.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    // SDK's node constructs SP1ExecutorConfig separately at execute-time. Record its two
    // numeric environment controls; null selects the pinned SDK default.
    let worker_setting = |name| -> Result<Option<usize>> {
        std::env::var_os(name)
            .map(|value| {
                let setting: usize = value
                    .to_str()
                    .context("invalid SP1 worker setting")?
                    .parse()
                    .context("invalid SP1 worker setting")?;
                ensure!(setting > 0, "SP1 worker setting must be positive");
                Ok(setting)
            })
            .transpose()
    };
    let mut opts = json!({
        "core": core,
        "max_cycles": max_cycles, "calculate_gas":true, "deferred_proof_verification":true,
        "worker_number_of_gas_executors": worker_setting("SP1_WORKER_NUMBER_OF_GAS_EXECUTORS")?,
        "worker_gas_executor_buffer_size": worker_setting("SP1_WORKER_GAS_EXECUTOR_BUFFER_SIZE")?,
    });
    opts.sort_all_objects();
    Ok(opts)
}

fn opaque_stdin(bytes: Vec<u8>) -> SP1Stdin {
    let mut stdin = SP1Stdin::new();
    stdin.write_vec(bytes);
    stdin
}

fn verify_public(actual: &[u8], expected: &[u8]) -> Result<()> {
    ensure!(
        actual == expected,
        "SP1 public bytes differ from validated native result"
    );
    Ok(())
}

pub fn run(args: Sp1Args) -> Result<()> {
    zkgas::validate_new_file_destination(&args.output)?;
    let (bytes, input) = args.input.load()?;
    let elf = zkgas::read_bounded_file(&args.elf, 128 * 1024 * 1024)?;
    ensure!(
        zkgas::sha256_hex(&elf) == args.elf_sha256,
        "ELF SHA-256 mismatch"
    );
    let result = validate_ethereum_block(input, args.input.expected_block_hash)?;
    let expected = encode_result(&result)?;
    let mut report = envelope("ethereum-block-sp1", &args.input.input_sha256, bytes.len())?;
    let core = Default::default();
    let opts = options_report(serde_json::to_value(&core)?, args.max_cycles)?;
    let opts_sha256 = zkgas::sha256_hex(&serde_json::to_vec(&opts)?);
    let cpu = ProverClient::builder().cpu().core_opts(core).build();
    let request = cpu
        .execute(elf.into(), opaque_stdin(bytes))
        .calculate_gas(true)
        .deferred_proof_verification(true)
        .cycle_limit(args.max_cycles);
    let start = Instant::now();
    let (public, measurement) = request
        .run()
        .map_err(|error| anyhow!("SP1 CPU execution failed: {error}"))?;
    let wall_time_ms = u64::try_from(start.elapsed().as_millis())?;
    ensure!(
        measurement.exit_code == 0,
        "SP1 guest exit code {}",
        measurement.exit_code
    );
    verify_public(public.as_slice(), &expected)?;
    let gas = measurement
        .gas()
        .context("SP1 execution report lacks prover gas")?;
    report["program"] = json!({
        "elf_sha256":args.elf_sha256, "sdk_version":"6.8.1",
        "executor_opts_sha256":opts_sha256, "measurement_policy":"sp1-sdk-6.8.1-executionreport-gas",
    });
    report["executor_opts"] = opts;
    report["mode"] = json!("execute");
    report["exit_code"] = json!(measurement.exit_code);
    report["primary_workload_metric"] = json!({"label":"prover_gas", "count":gas});
    report["result"] = json!(result);
    report["public_values"] = json!(format!("0x{}", hex::encode(public.as_slice())));
    report["wall_time_ms"] = json!(wall_time_ms);
    report["instructions"] = json!(measurement.total_instruction_count());
    report["syscalls"] = json!(measurement.total_syscall_count());
    publish(&args.output, &report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_receives_one_opaque_buffer_and_commits_every_expected_byte() {
        assert_eq!(opaque_stdin(vec![1, 2, 3]).buffer, vec![vec![1, 2, 3]]);
        assert!(verify_public(&[0, 2], &[1, 2]).is_err());
        assert!(verify_public(&[1, 2, 0], &[1, 2]).is_err());
    }

    #[test]
    fn options_bind_limits_and_are_independent_of_hashset_order() {
        let opts = |events: [&str; 2], cycles| {
            options_report(json!({"retained_events_presets":events}), cycles).unwrap()
        };
        assert_eq!(opts(["a", "b"], 1), opts(["b", "a"], 1));
        assert_ne!(opts(["a", "b"], 1), opts(["a", "b"], 2));
    }
}
