//! HTTP front end for a single supervised SGX proving worker.

mod http;

use std::{net::Ipv4Addr, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use raiko2_sgx_ipc::{
    config::{GlobalOpts, RuntimeMode, ServeOpts, ServiceConfig, resolve_service_config},
    exchange,
};
use raiko2_sgx_service::{connect, launch};
use tokio::{
    net::{TcpListener, TcpStream},
    process::Child,
    signal::unix::{SignalKind, signal},
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use tracing::info;

const STARTUP: Duration = Duration::from_secs(120);
const EXECUTION: Duration = Duration::from_secs(600);
const DRAIN: Duration = Duration::from_secs(30);

#[derive(Parser)]
struct App {
    #[command(flatten)]
    global: GlobalOpts,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Start the worker and expose the prover API.
    Serve(ServeOpts),
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(false)
        .init();
    let App {
        global,
        command: Action::Serve(opts),
    } = App::parse();
    let config = resolve_service_config(&global, &opts)?;
    let ipc = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = ipc.local_addr()?.port();
    let executable = std::env::current_exe()?;
    let dir = executable
        .parent()
        .context("missing executable directory")?;
    let mut child = launch(dir, &global, &config, port)?;
    let result = supervise(&mut child, ipc, global.mode, &config).await;
    // Closing the stream normally releases the worker. A blocked worker must
    // not outlive its parent or be reused after an ambiguous response.
    if result.is_err() || timeout(Duration::from_secs(3), child.wait()).await.is_err() {
        child.kill().await.context("reap SGX worker")?;
    }
    result
}

async fn supervise(
    child: &mut Child,
    ipc: TcpListener,
    mode: RuntimeMode,
    config: &ServiceConfig,
) -> Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut stream = tokio::select! {
        status = child.wait() => bail!("worker exited during startup: {}", status?),
        ready = timeout(STARTUP, connect(ipc, mode, config)) => ready.context("worker startup timeout")??,
        _ = term.recv() => return Ok(()),
        _ = interrupt.recv() => return Ok(()),
    };

    let listener = TcpListener::bind(&config.listen_addr)
        .await
        .context("bind SGX HTTP service")?;
    info!(listen = %listener.local_addr()?, fork = %config.fork, instance_id = config.instance_id, "SGX worker ready");
    let (dispatch, jobs) = mpsc::channel(1);
    let router = http::router(config.fork.eq_ignore_ascii_case("etna"), dispatch);
    let (stop, shutdown) = oneshot::channel();
    let server = axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = shutdown.await;
        })
        .into_future();
    tokio::pin!(server);
    let (drain, stopping) = oneshot::channel();
    let mut run = Box::pin(forward(&mut stream, jobs, stopping));
    let result = tokio::select! {
        status = child.wait() => Err(anyhow::anyhow!("worker exited: {}", status?)),
        done = &mut run => done,
        done = &mut server => return done.context("SGX HTTP server stopped"),
        _ = term.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
    };
    let _ = stop.send(());
    if result.is_ok() {
        let _ = drain.send(());
        // Keep polling HTTP during the grace period so the running response can flush.
        timeout(DRAIN, async {
            tokio::try_join!(
                async { (&mut server).await.map_err(anyhow::Error::from) },
                &mut run
            )
        })
        .await
        .context("worker drain timeout")??;
    } else {
        // Fail active and pending HTTP requests before exiting.
        drop(run);
        let _ = timeout(Duration::from_secs(2), &mut server).await;
    }
    result
}

async fn forward(
    stream: &mut TcpStream,
    mut jobs: mpsc::Receiver<http::Job>,
    mut stop: oneshot::Receiver<()>,
) -> Result<()> {
    let mut id = 0_u64;
    let mut probe = [0];
    loop {
        let job = tokio::select! {
            biased;
            _ = &mut stop => return Ok(()),
            ready = stream.peek(&mut probe) => {
                ensure!(ready? != 0, "worker disconnected");
                bail!("unsolicited worker reply");
            }
            next = jobs.recv() => next.context("HTTP dispatch closed")?,
        };
        if job.reply.is_closed() {
            continue;
        }
        id = id
            .checked_add(1)
            .context("worker request counter exhausted")?;
        let started = Instant::now();
        // Always finish the exchange, even after a caller disconnect. A timeout
        // or protocol error makes the session unusable and ends the process.
        let reply = timeout(EXECUTION, exchange(stream, job.op, id, &job.body))
            .await
            .context("worker execution timeout")??;
        info!(id, op = ?job.op, status = reply.status, elapsed_ms = started.elapsed().as_millis(), "worker reply");
        let _ = job.reply.send(reply);
    }
}
