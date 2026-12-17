//! Liveness and readiness.
//!
//! The distinction is operational and matters:
//!
//! - `/healthz` (**liveness**) answers "is this process alive". It touches nothing external.
//!   If it depended on the database, a brief database outage would make every orchestrator
//!   kill every instance at once, turning a recoverable blip into an outage.
//! - `/readyz` (**readiness**) answers "can this instance serve traffic". It pings the
//!   database, because an instance that cannot reach it should be taken out of rotation —
//!   but not restarted.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;

use crate::state::AppState;

#[derive(Debug, serde::Serialize)]
pub struct Health {
    pub status: &'static str,
    pub version: &'static str,
    pub uptime_secs: i64,
}

/// Liveness. Never touches the database, by design.
pub async fn healthz(State(state): State<AppState>) -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        uptime_secs: (state.clock.now() - state.started_at).num_seconds(),
    })
}

#[derive(Debug, serde::Serialize)]
pub struct Readiness {
    pub status: &'static str,
    pub database: &'static str,
}

/// Readiness. Pings the database; reports 503 when it is unreachable.
pub async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<Readiness>) {
    match hearth_store::ping(&state.db).await {
        Ok(()) => (
            StatusCode::OK,
            Json(Readiness {
                status: "ready",
                database: "up",
            }),
        ),
        Err(err) => {
            // Logged, not returned: the body says only that the dependency is down.
            tracing::warn!(error = %err, "readiness check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Readiness {
                    status: "not_ready",
                    database: "down",
                }),
            )
        }
    }
}
