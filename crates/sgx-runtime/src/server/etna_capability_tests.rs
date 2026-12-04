//! Non-proving capability checks against the actual fork-scoped `MethodRouter`.
use super::*;
use crate::etna::independent_tests::NoSignProvider;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header::ALLOW},
};
use std::sync::atomic::Ordering;
use tower::util::ServiceExt;

fn capability_state(fork: &str, provider: &NoSignProvider) -> SgxProver<NoSignProvider> {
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

fn capability_get() -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri("/prove/etna")
        .body(Body::empty())
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn independent_idle_capability_is_405_with_post_and_releases_gate_without_signing() {
    let provider = NoSignProvider::default();
    let gate = Arc::new(Semaphore::new(1));
    let app = router_with_etna_gate(capability_state("EtNa", &provider), gate.clone());
    for _ in 0..2 {
        let response = app.clone().oneshot(capability_get()).await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        let allowed = response
            .headers()
            .get(ALLOW)
            .expect("405 must advertise POST")
            .to_str()
            .unwrap();
        assert!(
            allowed.split(',').any(|method| method.trim() == "POST"),
            "{allowed}"
        );
        assert_eq!(
            gate.available_permits(),
            1,
            "fallback GET cannot retain admission"
        );
    }
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn independent_occupied_capability_is_canonical_busy_then_returns_to_idle() {
    let provider = NoSignProvider::default();
    let gate = Arc::new(Semaphore::new(1));
    let held = gate.clone().acquire_owned().await.unwrap();
    let app = router_with_etna_gate(capability_state("etna", &provider), gate.clone());
    let response = tokio::time::timeout(
        Duration::from_secs(1),
        app.clone().oneshot(capability_get()),
    )
    .await
    .expect("capability probe cannot queue behind proof")
    .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["schema"], "raiko2-proof-v1");
    assert_eq!(body["status"], "error");
    assert_eq!(body["error"]["code"], "PROVER_BUSY");
    assert!(body.get("result").is_none_or(serde_json::Value::is_null));
    assert_eq!(gate.available_permits(), 0);
    drop(held);
    let response = app.oneshot(capability_get()).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(gate.available_permits(), 1);
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn independent_shasta_get_has_no_etna_capability_without_signing() {
    let provider = NoSignProvider::default();
    let response = router(capability_state("shasta", &provider))
        .oneshot(capability_get())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(!response.headers().contains_key(ALLOW));
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}
