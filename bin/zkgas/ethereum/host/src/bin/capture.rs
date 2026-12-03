//! Capture a pinned Ethereum block as a canonical witnessed input.
use clap::Parser;

#[tokio::main(worker_threads = 2)]
async fn main() {
    let args = ethereum_workload_host::capture::CaptureArgs::parse();
    if let Err(error) = ethereum_workload_host::capture::run(args).await {
        eprintln!("capture failed: {error}");
        std::process::exit(2);
    }
}
