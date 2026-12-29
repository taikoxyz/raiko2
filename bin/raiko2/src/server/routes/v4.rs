use axum::{
    Router,
    routing::{get, post},
};

use super::super::{handlers, state::AppState};

pub fn routes() -> Router<AppState> {
    let routes = Router::new()
        .route(
            "/v4/proof/proposal",
            post(handlers::v4::request_proposal_proof),
        )
        .route("/v4/tasks/{id}", get(handlers::v4::get_task))
        .route("/v4/prover/status", get(handlers::v4::get_prover_status))
        .route("/v4/prover/clear", post(handlers::v4::clear_prover));

    #[cfg(feature = "etna-host")]
    let routes = routes.route("/v4/proof/etna", post(handlers::v4::request_etna_proof));
    routes
}
