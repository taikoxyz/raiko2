//! Regression controls for fork-scoped admission; no listener, enclave or signing material.
use super::*;
use crate::etna::independent_tests::NoSignProvider;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::sync::Semaphore;
use tower::util::ServiceExt;

fn state(fork: &str, provider: &NoSignProvider) -> SgxProver<NoSignProvider> {
    SgxProver {
        provider: provider.clone(),
        service_config: ServiceConfig {
            listen_addr: "127.0.0.1:0".to_owned(),
            fork: fork.to_owned(),
            instance_id: 7,
            etna_max_blocks: 100,
        },
    }
}

fn invalid_request(oversized: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/prove/etna")
        .header("content-type", "application/json");
    if oversized {
        request = request.header("content-length", "67108865");
    }
    request.body(Body::from("{")).unwrap()
}

#[tokio::test]
async fn shasta_has_no_etna_route_even_for_oversized_invalid_json() {
    let provider = NoSignProvider::default();
    for oversized in [false, true] {
        let response = router(state("shasta", &provider))
            .oneshot(invalid_request(oversized))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn etna_busy_rejects_before_body_parsing_and_health_stays_available() {
    let provider = NoSignProvider::default();
    let gate = Arc::new(Semaphore::new(1));
    let held = gate.clone().acquire_owned().await.unwrap();
    let app = router_with_etna_gate(state("etna", &provider), gate);
    for oversized in [false, true] {
        let response = tokio::time::timeout(
            Duration::from_secs(1),
            app.clone().oneshot(invalid_request(oversized)),
        )
        .await
        .expect("busy admission must not wait for capacity")
        .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(response["error"]["code"], "PROVER_BUSY");
    }
    let health = tokio::time::timeout(
        Duration::from_secs(1),
        app.clone().oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .expect("health cannot wait behind Etna admission")
    .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    drop(held);
    let response = app.oneshot(invalid_request(false)).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn etna_oversized_json_returns_413_without_signing() {
    let provider = NoSignProvider::default();
    let oversized = Request::builder()
        .method("POST")
        .uri("/prove/etna")
        .header("content-type", "application/json")
        .body(Body::from(vec![b' '; 64 * 1024 * 1024 + 1]))
        .unwrap();
    let response = router(state("etna", &provider))
        .oneshot(oversized)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["schema"], "raiko2-proof-v1");
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}
// Append inside server/etna_admission_independent_tests.rs; existing imports are sufficient.
struct AbortServer(tokio::task::JoinHandle<()>);

impl Drop for AbortServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn stalled_etna_body_times_out_and_releases_admission_without_signing() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let provider = NoSignProvider::default();
    let gate = Arc::new(Semaphore::new(1));
    let app = router_with_etna_admission(
        state("etna", &provider),
        gate.clone(),
        Duration::from_millis(50),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let serving = app.clone();
    let _cleanup = AbortServer(tokio::spawn(async move {
        axum::serve(listener, serving).await.unwrap();
    }));
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream.write_all(
        b"POST /prove/etna HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 10\r\nConnection: close\r\n\r\n",
    ).await.unwrap();
    // Keep the write side open and supply no body. EOF must not substitute for the deadline.
    let mut stream = stream.take(8192);
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(1), stream.read_to_end(&mut raw))
        .await
        .expect("body deadline must answer a stalled client")
        .unwrap();
    let response = String::from_utf8(raw).unwrap();
    assert!(response.starts_with("HTTP/1.1 408 "), "{response}");
    assert!(response.contains("BODY_TIMEOUT"), "{response}");
    assert_eq!(gate.available_permits(), 1);
    let response = app.oneshot(invalid_request(false)).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}
