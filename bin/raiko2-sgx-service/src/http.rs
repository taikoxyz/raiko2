//! HTTP admission for the SGX provider. Only the worker interprets a proof payload.

#![allow(clippy::redundant_pub_crate)]
use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bytes::BytesMut;
use raiko2_sgx_ipc::{Operation, Reply};
use serde_json::json;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    time::timeout,
};

#[cfg(test)]
mod tests;

const BODY_TIMEOUT: Duration = Duration::from_secs(30);
const ADMISSION_TIMEOUT: Duration = Duration::from_secs(240);
// Reserve the full per-route maximum before reading *any* bytes, even for chunked
// requests. Two Shasta slots bound buffered payloads to 512 MiB in total. Etna
// always has a separate 512 MiB slot. Waiters have no application body buffer.
const SHASTA_SLOTS: usize = 2;
const SHASTA_WAITERS: usize = 6;

pub(super) struct Job {
    pub(super) op: Operation,
    pub(super) body: Bytes,
    pub(super) reply: oneshot::Sender<Reply>,
    // After dispatch the supervisor owns both permits until it consumes the
    // worker reply, even if the HTTP client has disconnected.
    _slot: OwnedSemaphorePermit,
    _turn: OwnedSemaphorePermit,
}

struct Relay {
    dispatch: mpsc::Sender<Job>,
    etna: Arc<Semaphore>,
    shasta: Arc<Semaphore>,
    waiting: Semaphore,
    turn: Arc<Semaphore>,
    body_timeout: Duration,
}

pub(super) fn router(etna: bool, dispatch: mpsc::Sender<Job>) -> Router {
    routes(etna, dispatch, BODY_TIMEOUT)
}

fn routes(etna: bool, dispatch: mpsc::Sender<Job>, body_timeout: Duration) -> Router {
    let route = |op| post(forward).layer(Extension(op));
    let mut app = Router::new()
        .route("/health", get(health))
        .route("/prove/shasta", route(Operation::Shasta))
        .route("/prove/shasta-aggregate", route(Operation::Aggregate));
    if etna {
        app = app.route("/prove/etna", route(Operation::Etna).fallback(capability));
    }
    app.with_state(Arc::new(Relay {
        dispatch,
        etna: Arc::new(Semaphore::new(1)),
        shasta: Arc::new(Semaphore::new(SHASTA_SLOTS)),
        waiting: Semaphore::new(SHASTA_WAITERS),
        turn: Arc::new(Semaphore::new(1)),
        body_timeout,
    }))
}

#[derive(Debug)]
struct Failure(StatusCode, &'static str, &'static str);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let Self(status, code, message) = self;
        (
            status,
            Json(json!({
                "schema": "raiko2-proof-v1", "status": "error",
                "error": { "code": code, "message": message }
            })),
        )
            .into_response()
    }
}

const UNAVAILABLE: Failure = Failure(
    StatusCode::SERVICE_UNAVAILABLE,
    "WORKER_UNAVAILABLE",
    "SGX worker unavailable",
);
const BUSY: Failure = Failure(
    StatusCode::SERVICE_UNAVAILABLE,
    "PROVER_BUSY",
    "Etna prover already has an admitted request",
);
const OVERLOAD: Failure = Failure(
    StatusCode::SERVICE_UNAVAILABLE,
    "OVERLOADED",
    "Shasta admission queue exhausted",
);

async fn health(State(relay): State<Arc<Relay>>) -> Response {
    if relay.dispatch.is_closed() {
        return UNAVAILABLE.into_response();
    }
    Json(json!({ "status": "ok" })).into_response()
}

// Do not queue probes or send them to the worker. The method router supplies
// Allow: POST for the idle 405, which the host checks during readiness.
async fn capability(State(relay): State<Arc<Relay>>) -> Response {
    if relay.dispatch.is_closed() {
        return UNAVAILABLE.into_response();
    }
    if relay.etna.available_permits() == 0 {
        return BUSY.into_response();
    }
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

async fn forward(
    State(relay): State<Arc<Relay>>,
    Extension(op): Extension<Operation>,
    request: Request,
) -> Response {
    if relay.dispatch.is_closed() {
        return UNAVAILABLE.into_response();
    }
    tokio::select! {
        biased;
        result = relay.submit(op, request) => result.into_response(),
        () = relay.dispatch.closed() => UNAVAILABLE.into_response(),
    }
}

impl Relay {
    async fn admit(&self, op: Operation) -> Result<OwnedSemaphorePermit, Failure> {
        if op == Operation::Etna {
            return self.etna.clone().try_acquire_owned().map_err(|_| BUSY);
        }

        let _waiting = self.waiting.try_acquire().map_err(|_| OVERLOAD)?;
        timeout(ADMISSION_TIMEOUT, self.shasta.clone().acquire_owned())
            .await
            .map_err(|_| OVERLOAD)?
            .map_err(|_| UNAVAILABLE)
    }

    async fn submit(&self, op: Operation, request: Request) -> Result<Response, Failure> {
        let slot = self.admit(op).await?;
        let body = read_body(request, op, op.max_bytes(), self.body_timeout).await?;
        // Keep the FIFO wait in the request future. Cancellation before dispatch
        // immediately drops its buffer and admission slot without a queue tombstone.
        let turn = self
            .turn
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| UNAVAILABLE)?;
        let (reply, receive) = oneshot::channel();
        self.dispatch
            .send(Job {
                op,
                body,
                reply,
                _slot: slot,
                _turn: turn,
            })
            .await
            .map_err(|_| UNAVAILABLE)?;
        let reply = receive.await.map_err(|_| UNAVAILABLE)?;
        let status = StatusCode::from_u16(reply.status).map_err(|_| UNAVAILABLE)?;
        Ok((
            status,
            [(header::CONTENT_TYPE, "application/json")],
            reply.body,
        )
            .into_response())
    }
}

async fn read_body(
    mut request: Request,
    op: Operation,
    limit: usize,
    deadline: Duration,
) -> Result<Bytes, Failure> {
    let headers = request.headers();
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<mime::Mime>().ok());
    let (accepted, expected, invalid_body) = match op {
        Operation::Etna => (
            media == Some(mime::APPLICATION_OCTET_STREAM),
            "Expected application/octet-stream",
            "INVALID_REQUEST",
        ),
        Operation::Shasta | Operation::Aggregate => (
            media.is_some_and(|media| {
                media.type_() == mime::APPLICATION
                    && (media.subtype() == mime::JSON || media.suffix() == Some(mime::JSON))
            }),
            "Expected JSON",
            "INVALID_JSON",
        ),
    };
    if !accepted {
        return Err(Failure(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_MEDIA_TYPE",
            expected,
        ));
    }
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| length > limit as u64)
    {
        return Err(Failure(
            StatusCode::PAYLOAD_TOO_LARGE,
            invalid_body,
            "Request body too large",
        ));
    }

    // The counted limit also applies to chunked bodies and inaccurate size hints.
    DefaultBodyLimit::max(limit).apply(&mut request);
    // Reuse one buffer across frames instead of retaining every fragment until EOF.
    timeout(deadline, BytesMut::from_request(request, &()))
        .await
        .map_err(|_| {
            Failure(
                StatusCode::REQUEST_TIMEOUT,
                "BODY_TIMEOUT",
                "Request body deadline exceeded",
            )
        })?
        .map(BytesMut::freeze)
        .map_err(|e| Failure(e.status(), invalid_body, "Cannot buffer request body"))
}
