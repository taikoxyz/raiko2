use std::{error::Error, fs, time::Instant};

use sp1_sdk::{
    SP1Stdin,
    blocking::{LightProver, Prover},
};

fn main() -> Result<(), Box<dyn Error>> {
    let [
        _,
        elf_path,
        packet_path,
        mode,
        origin_height,
        max_blocks,
        report_path,
    ] = std::env::args()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "usage: runner ELF PACKET MODE ORIGIN_HEIGHT MAX_BLOCKS REPORT")?;
    let elf = fs::read(elf_path)?;
    let packet = fs::read(packet_path)?;
    let mut stdin = SP1Stdin::new();
    stdin.write(&mode.parse::<u8>()?);
    stdin.write(&origin_height.parse::<u64>()?);
    stdin.write(&max_blocks.parse::<u64>()?);
    stdin.write_slice(&packet);

    let prover = LightProver::new();
    let start = Instant::now();
    let (values, report) = prover
        .execute(elf.into(), stdin)
        .calculate_gas(true)
        .run()?;
    let elapsed_ms = start.elapsed().as_millis();
    let public_values = values
        .as_slice()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let result = serde_json::json!({
        "exit_code": report.exit_code,
        "public_values": public_values,
        "gas": report.gas(),
        "instructions": report.total_instruction_count(),
        "syscalls": report.total_syscall_count(),
        "touched_memory_addresses": report.touched_memory_addresses,
        "cycles": report.cycle_tracker,
        "invocations": report.invocation_tracker,
        "sdk_execute_elapsed_ms": elapsed_ms,
        "sdk_execution_report": report,
    });
    fs::write(report_path, serde_json::to_vec_pretty(&result)?)?;
    Ok(())
}
