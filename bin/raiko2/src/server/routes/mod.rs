//! API route definitions.

mod health;
mod metrics;
mod ready;
mod v4;

use axum::Router;

use super::state::AppState;

/// Build API routes.
pub fn api_routes() -> Router<AppState> {
    Router::new()
        .merge(health::routes())
        .merge(metrics::routes())
        .merge(ready::routes())
        .merge(v4::routes())
}
