//! Launch the packaged worker and check its announcement before serving.
use std::path::Path;

use anyhow::{Context, Result};
use raiko2_sgx_ipc::{
    check_hello,
    config::{GlobalOpts, RuntimeMode, ServiceConfig},
};
use tokio::{
    net::{TcpListener, TcpStream},
    process::{Child, Command},
};

/// Spawn a worker alongside the service, with the resolved operator settings.
///
/// # Errors
/// Returns an error if the executable cannot be started.
pub fn launch(dir: &Path, global: &GlobalOpts, config: &ServiceConfig, port: u16) -> Result<Child> {
    let mut cmd = match global.mode {
        RuntimeMode::Tee => {
            let mut command = Command::new("gramine-sgx");
            command
                .current_dir(dir)
                .args(["raiko2-sgx-prover", "--mode", "tee"]);
            command
        }
        RuntimeMode::Native => {
            let mut command = Command::new(dir.join("raiko2-sgx-prover"));
            command.args(["--mode", "native"]);
            command
        }
    };
    cmd.arg("--config-dir")
        .arg(&global.config_dir)
        .arg("--secret-dir")
        .arg(&global.secret_dir)
        .arg("worker")
        .arg("--port")
        .arg(port.to_string())
        .arg("--fork")
        .arg(&config.fork)
        .arg("--listen-addr")
        .arg(&config.listen_addr)
        .arg("--instance-id")
        .arg(config.instance_id.to_string())
        .arg("--etna-max-blocks")
        .arg(config.etna_max_blocks.to_string())
        .kill_on_drop(true)
        .spawn()
        .context("start SGX worker")
}

/// Consume the listener and accept exactly one compatible worker.
///
/// # Errors
/// Fails on transport or configuration disagreement.
pub async fn connect(
    ipc: TcpListener,
    mode: RuntimeMode,
    config: &ServiceConfig,
) -> Result<TcpStream> {
    let (mut stream, _) = ipc.accept().await?;
    drop(ipc);
    stream.set_nodelay(true)?;
    check_hello(&mut stream, mode, config).await?;
    Ok(stream)
}
