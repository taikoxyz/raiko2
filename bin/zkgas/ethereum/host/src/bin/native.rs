//! Validate and optionally quote one witnessed Ethereum block.
use clap::Parser;

fn main() {
    let args = ethereum_workload_host::native::NativeArgs::parse();
    if let Err(error) = ethereum_workload_host::native::run(args) {
        eprintln!("native replay failed: {error}");
        std::process::exit(2);
    }
}
