//! Test-only RISC Zero guest: runs zk gas harness vectors through alethia-reth's production
//! `TaikoEvmFactory` on riscv32 and commits every frame result and charge. Executed, never proven.
#![no_main]
risc0_zkvm::guest::entry!(main);

use raiko2_zk_gas_conformance::harness::{run_cases, GuestCase};
use risc0_zkvm::guest::env;

fn main() {
    let cases: Vec<GuestCase> = env::read();
    let output = run_cases(&cases).unwrap_or_else(|err| panic!("{err}"));
    env::commit(&output);
}
