//! Independent response-stream controls; no prover POST, enclave or signing.
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct StopServer(tokio::task::JoinHandle<()>);
impl Drop for StopServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn chunked_backend(body: Vec<u8>, stall: bool) -> (String, StopServer) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let byte = socket.read_u8().await.unwrap();
            request.push(byte);
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
            assert!(request.len() < 8192);
        }
        assert!(request.starts_with(b"GET /prove/etna HTTP/1.1\r\n"));
        socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.unwrap();
        for chunk in body.chunks(37) {
            socket
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await
                .unwrap();
            socket.write_all(chunk).await.unwrap();
            socket.write_all(b"\r\n").await.unwrap();
        }
        if stall {
            tokio::time::sleep(Duration::from_secs(30)).await;
        } else {
            let _ = socket.write_all(b"0\r\n\r\n").await;
        }
    });
    (url, StopServer(task))
}

#[tokio::test]
async fn independent_chunked_busy_body_accepts_exact_limit_and_rejects_one_byte_more() {
    let valid = br#"{"schema":"raiko2-proof-v1","status":"error","error":{"code":"PROVER_BUSY","message":"occupied"}}"#;
    for (length, expected) in [(4096, true), (4097, false)] {
        let mut body = valid.to_vec();
        body.resize(length, b' ');
        let (base_url, _server) = chunked_backend(body, false).await;
        let prover = Gaiko2Prover::new_for_proof_type(
            &super::super::Gaiko2Config {
                base_url,
                timeout_ms: 60_000,
                tls: super::super::Gaiko2TlsConfig::default(),
            },
            raiko2_primitives::ProofType::Sgx,
        )
        .unwrap();
        let result = prover.etna_capability_check().await;
        assert_eq!(result.is_ok(), expected, "chunked {length}: {result:?}");
    }
}

#[tokio::test]
async fn independent_busy_response_stream_cannot_outlive_the_capability_deadline() {
    let (base_url, _server) = chunked_backend(b"{".to_vec(), true).await;
    let prover = Gaiko2Prover::new_for_proof_type(
        &super::super::Gaiko2Config {
            base_url,
            timeout_ms: 60_000,
            tls: super::super::Gaiko2TlsConfig::default(),
        },
        raiko2_primitives::ProofType::Sgx,
    )
    .unwrap();
    let start = tokio::time::Instant::now();
    let error = tokio::time::timeout(Duration::from_millis(6500), prover.etna_capability_check())
        .await
        .expect("capability body must retain the five-second request timeout")
        .unwrap_err();
    assert!(start.elapsed() >= Duration::from_secs(4));
    assert!(
        error.to_string().contains("capability probe failed"),
        "{error}"
    );
}
