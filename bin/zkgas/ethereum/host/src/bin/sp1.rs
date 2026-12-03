//! Execute an independent Ethereum benchmark ELF with SP1 on CPU.
use clap::Parser;

fn main() {
    let args = ethereum_workload_host::sp1::Sp1Args::parse();
    if let Err(error) = ethereum_workload_host::sp1::run(args) {
        eprintln!("SP1 execution failed: {error}");
        std::process::exit(2);
    }
}
