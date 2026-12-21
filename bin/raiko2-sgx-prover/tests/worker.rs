//! Exercise the supervisor's real launch path against the native worker CLI.
use std::{path::Path, time::Duration};

use raiko2_sgx_ipc::{
    Operation,
    config::{GlobalOpts, RuntimeMode, ServeOpts, resolve_service_config},
    exchange,
};
use raiko2_sgx_service::{connect, launch};
use tokio::{io::AsyncWriteExt, net::TcpListener, time::timeout};

#[tokio::test]
async fn worker_recovers_from_job_errors_and_exits_on_partial_frames() {
    timeout(Duration::from_secs(15), async {
        let dir = Path::new(env!("CARGO_BIN_EXE_raiko2-sgx-prover"))
            .parent()
            .unwrap();
        let opts = GlobalOpts {
            mode: RuntimeMode::Native,
            ..GlobalOpts::default()
        };
        let config = resolve_service_config(&opts, &ServeOpts::default()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut child = launch(dir, &opts, &config, listener.local_addr().unwrap().port()).unwrap();
        let mut stream = connect(listener, opts.mode, &config).await.unwrap();
        let bad = exchange(&mut stream, Operation::Shasta, 1, b"{")
            .await
            .unwrap();
        assert_eq!(bad.status, 400);
        let disabled = exchange(&mut stream, Operation::Etna, 2, b"{}")
            .await
            .unwrap();
        assert_eq!(disabled.status, 400);
        assert!(
            String::from_utf8(disabled.body)
                .unwrap()
                .contains("Etna is disabled")
        );
        stream.write_all(b"RS").await.unwrap();
        stream.shutdown().await.unwrap();
        assert!(!child.wait().await.unwrap().success());
    })
    .await
    .expect("native worker timed out");
}
