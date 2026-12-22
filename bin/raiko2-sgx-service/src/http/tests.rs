use super::*;
use axum::body::{Body, to_bytes};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const ETNA: &str = "/prove/etna";
const SHASTA: &str = "/prove/shasta";
const AGGREGATE: &str = "/prove/shasta-aggregate";

fn app(etna: bool) -> (Router, mpsc::Receiver<Job>) {
    let (dispatch, worker) = mpsc::channel(8);
    (router(etna, dispatch), worker)
}

fn post_packet(path: &str, body: &'static str) -> Request {
    let media = if path == ETNA {
        "application/octet-stream"
    } else {
        "application/json"
    };
    Request::post(path)
        .header(header::CONTENT_TYPE, media)
        .body(Body::from(body))
        .unwrap()
}

async fn send(app: &Router, request: Request) -> Response {
    timeout(Duration::from_secs(2), app.clone().oneshot(request))
        .await
        .expect("request stalled")
        .unwrap()
}

async fn get_path(app: &Router, path: &str) -> Response {
    send(app, Request::get(path).body(Body::empty()).unwrap()).await
}

async fn assert_failure(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(error["schema"], "raiko2-proof-v1");
    assert_eq!(error["status"], "error");
    assert_eq!(error["error"]["code"], code);
    assert!(error["result"].is_null());
}

/// Poll through admission or queueing exactly once, leaving the HTTP future pending.
async fn pending(app: &Router, request: Request) -> impl Future<Output = Response> + use<> {
    let app = app.clone();
    let mut future = Box::pin(async move { send(&app, request).await });
    tokio::select! {
        biased;
        response = &mut future => panic!("unexpected early HTTP status {}", response.status()),
        () = std::future::ready(()) => {}
    }
    future
}

#[tokio::test]
async fn worker_owns_payload_parsing_and_response_serialization() {
    let (app, mut worker) = app(true);
    for (path, op, media) in [
        (SHASTA, Operation::Shasta, "application/json"),
        (
            AGGREGATE,
            Operation::Aggregate,
            "application/json; charset=utf-8",
        ),
        (SHASTA, Operation::Shasta, "application/vendor+json"),
        (ETNA, Operation::Etna, "application/octet-stream"),
    ] {
        let bytes = b" \r\n{\t\xff";
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, media)
            .body(Body::from(&bytes[..]))
            .unwrap();
        let response = pending(&app, request).await;
        let job = worker.try_recv().unwrap();
        assert_eq!(job.op, op);
        assert_eq!(job.body.as_ref(), bytes);
        let body = b"{ \"status\" : \"error\" }\n";
        assert!(
            job.reply
                .send(Reply {
                    status: 400,
                    body: body.to_vec()
                })
                .is_ok()
        );
        let response = response.await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(
            to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
            body
        );
    }
}

#[tokio::test]
async fn capability_tracks_profile_and_dispatched_job_after_disconnect() {
    let (disabled, _worker) = app(false);
    assert_eq!(
        get_path(&disabled, ETNA).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&disabled, post_packet(ETNA, "{")).await.status(),
        StatusCode::NOT_FOUND
    );

    let (app, mut worker) = app(true);
    let idle = get_path(&app, ETNA).await;
    assert_eq!(idle.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(idle.headers()[header::ALLOW], "POST");
    let pending = pending(&app, post_packet(ETNA, "{}")).await;
    let job = worker.try_recv().unwrap();
    drop(pending);
    assert!(job.reply.is_closed());
    assert_eq!(get_path(&app, "/health").await.status(), StatusCode::OK);
    assert_failure(
        get_path(&app, ETNA).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "PROVER_BUSY",
    )
    .await;
    // The busy response wins even over body admission errors.
    assert_failure(
        send(&app, Request::post(ETNA).body(Body::empty()).unwrap()).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "PROVER_BUSY",
    )
    .await;
    drop(job);
    assert_eq!(
        get_path(&app, ETNA).await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert!(worker.try_recv().is_err());
}

#[tokio::test]
async fn bounded_shasta_queue_preserves_etna_capacity_and_cancellation() {
    let (app, mut worker) = app(true);
    let _active = pending(&app, post_packet(SHASTA, "{}")).await;
    let job = worker.try_recv().unwrap();
    let mut queued = Vec::new();
    for _ in 1..SHASTA_SLOTS + SHASTA_WAITERS {
        queued.push(pending(&app, post_packet(AGGREGATE, "{}")).await);
    }
    assert_failure(
        send(&app, post_packet(SHASTA, "{}")).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "OVERLOADED",
    )
    .await;
    assert_eq!(
        get_path(&app, ETNA).await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let etna = pending(&app, post_packet(ETNA, "{}")).await;
    assert_failure(
        get_path(&app, ETNA).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "PROVER_BUSY",
    )
    .await;
    drop(etna);
    assert_eq!(
        get_path(&app, ETNA).await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    drop(queued);
    drop(job);
    let _new = pending(&app, post_packet(ETNA, "next")).await;
    let next = worker.try_recv().unwrap();
    assert_eq!(next.body, "next");
}

#[tokio::test]
async fn dead_worker_fails_active_and_queued_jobs_and_is_never_busy() {
    let (app, mut worker) = app(true);
    let active = pending(&app, post_packet(ETNA, "{}")).await;
    let _job = worker.try_recv().unwrap();
    let queued = pending(&app, post_packet(SHASTA, "{}")).await;
    drop(worker);
    for response in [
        active.await,
        queued.await,
        get_path(&app, ETNA).await,
        get_path(&app, "/health").await,
        send(&app, post_packet(ETNA, "{}")).await,
    ] {
        assert_failure(
            response,
            StatusCode::SERVICE_UNAVAILABLE,
            "WORKER_UNAVAILABLE",
        )
        .await;
    }
}

#[tokio::test]
async fn admission_checks_media_type_declared_and_actual_lengths() {
    let (app, mut worker) = app(true);
    for (path, media) in [
        (SHASTA, "text/json"),
        (SHASTA, "application/octet-stream"),
        (AGGREGATE, "application/octet-stream"),
        (ETNA, "application/json"),
        (ETNA, "application/vendor+json"),
    ] {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, media)
            .body(Body::from("{}"))
            .unwrap();
        assert_failure(
            send(&app, request).await,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_MEDIA_TYPE",
        )
        .await;
    }
    let mut request = post_packet(ETNA, "{}");
    request.headers_mut().insert(
        header::CONTENT_LENGTH,
        (Operation::Etna.max_bytes() + 1).into(),
    );
    assert_failure(
        send(&app, request).await,
        StatusCode::PAYLOAD_TOO_LARGE,
        "INVALID_REQUEST",
    )
    .await;
    let mut request = post_packet(ETNA, "12345");
    request
        .headers_mut()
        .insert(header::CONTENT_LENGTH, "1".parse().unwrap());
    assert_eq!(
        read_body(request, Operation::Etna, 4, BODY_TIMEOUT)
            .await
            .unwrap_err()
            .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert!(worker.try_recv().is_err());
}

#[tokio::test]
async fn stalled_upload_releases_etna_slot_then_chunked_upload_succeeds() {
    let (dispatch, mut worker) = mpsc::channel(1);
    let app = routes(true, dispatch, Duration::from_millis(100));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let post_chunks = |chunks: &'static str| async move {
        let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "POST {ETNA} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunks}"
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut text = String::new();
        timeout(Duration::from_secs(3), socket.read_to_string(&mut text))
            .await
            .unwrap()
            .unwrap();
        text
    };
    let stalled = post_chunks("2\r\n{").await;
    assert!(stalled.starts_with("HTTP/1.1 408 ") && stalled.contains("BODY_TIMEOUT"));
    let (response, ()) = tokio::join!(post_chunks("2\r\n{ \r\n1\r\n}\r\n0\r\n\r\n"), async {
        let job = timeout(Duration::from_secs(2), worker.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.body, "{ }");
        assert!(
            job.reply
                .send(Reply {
                    status: 200,
                    body: b"{}".to_vec()
                })
                .is_ok()
        );
    });
    server.abort();
    assert!(response.starts_with("HTTP/1.1 200 ") && response.ends_with("{}"));
}

#[tokio::test]
async fn fragmented_bodies_enforce_the_exact_byte_limit() {
    let fragmented = |count| {
        let frames = futures::stream::iter(
            (0..count).map(|_| Ok::<_, std::io::Error>(Bytes::from_static(b"x"))),
        );
        Request::post(SHASTA)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from_stream(frames))
            .unwrap()
    };
    let limit = 16_384;
    assert_eq!(
        read_body(fragmented(limit), Operation::Shasta, limit, BODY_TIMEOUT)
            .await
            .unwrap(),
        vec![b'x'; limit]
    );
    assert_eq!(
        read_body(
            fragmented(limit + 1),
            Operation::Shasta,
            limit,
            BODY_TIMEOUT
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}
