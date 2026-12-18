//! Router assembly and middleware. RECON_SPEC.md §9.2.
//!
//! Middleware order is bottom-up in `ServiceBuilder`: the first layer listed is the
//! outermost. It is arranged so that
//!
//! 1. a request ID exists before anything logs,
//! 2. concurrency limiting sheds load **before** a timeout starts a clock on work that will
//!    never get a connection, and
//! 3. tracing wraps the handler, so a timed-out request still produces a span.

use std::time::Duration;

use axum::routing::get;
use axum::Router;
use metrics_exporter_prometheus::PrometheusHandle;
use tower::ServiceBuilder;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;

use crate::error::ApiError;
use crate::state::AppState;
use crate::Config;

const REQUEST_ID: axum::http::HeaderName = axum::http::HeaderName::from_static("x-request-id");

/// Builds the application router.
/// Capability-semantics version, sent in `READY` when a client's cached copy is behind
/// (RECON_SPEC.md §10.3 divergence 4).
///
/// Bump this whenever the *meaning* of a capability bit changes — not when a bit is added,
/// since an unknown bit is simply unset for an older client, but when an existing bit starts
/// gating something different. Getting that wrong leaves clients hiding controls that work.
pub const CAPS_VERSION: u32 = 1;

pub fn build(state: AppState, cfg: &Config, metrics: Option<PrometheusHandle>) -> Router {
    let ops = Router::new()
        .route("/healthz", get(crate::health::healthz))
        .route("/readyz", get(crate::health::readyz));

    let metrics_route = match metrics {
        Some(handle) => Router::new().route(
            "/metrics",
            get(move || {
                let handle = handle.clone();
                async move { handle.render() }
            }),
        ),
        None => Router::new(),
    };

    // The gateway carries its own state type, so it is finished with `with_state` before
    // being merged. Its session store is created once here and shared by every connection on
    // this instance — that scope is exactly the limitation documented in
    // `hearth_gate::session`: resume works within a process, not across them.
    let gate = hearth_gate::routes().with_state(hearth_gate::GateState {
        db: state.db.clone(),
        bus: state.bus.clone(),
        clock: state.clock.clone(),
        store: hearth_gate::MemorySessionStore::shared(),
        access: std::sync::Arc::new(crate::gate_access::GateAccess::new(state.clone())),
        gate_url: cfg.gate_url.clone(),
        caps_version: CAPS_VERSION,
    });

    // Versioned surface.
    let v1 = Router::new()
        .merge(crate::auth::routes())
        .merge(crate::spaces::routes())
        .merge(crate::roles::routes())
        .merge(crate::chats::routes())
        .merge(crate::activity::routes())
        .merge(crate::search::routes())
        .merge(crate::media::routes())
        .merge(crate::invites::routes())
        .merge(gate);

    Router::new()
        .merge(ops)
        .merge(metrics_route)
        .nest("/v1", v1)
        .fallback(not_found)
        .layer(
            ServiceBuilder::new()
                // Outermost first. A request id exists before anything logs it.
                .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
                .layer(PropagateRequestIdLayer::new(REQUEST_ID))
                .layer(TraceLayer::new_for_http())
                // Converts the inner layers' errors into the documented envelope. Without
                // this, a shed or timed-out request answers with a bare status and no body,
                // and RECON_SPEC.md §10.2's "one shape, always" would be false for exactly
                // the responses a client is most likely to hit under load.
                .layer(axum::error_handling::HandleErrorLayer::new(
                    handle_middleware_error,
                ))
                // LoadShed must sit OUTSIDE ConcurrencyLimit. ConcurrencyLimit on its own is
                // a semaphore: past the limit it *queues*, which converts an overload into
                // unbounded latency. LoadShed turns that wait into an immediate refusal, so
                // the limit actually bounds work in flight.
                .layer(tower::load_shed::LoadShedLayer::new())
                .layer(tower::limit::ConcurrencyLimitLayer::new(
                    cfg.max_concurrency,
                ))
                .layer(tower::timeout::TimeoutLayer::new(Duration::from_millis(
                    cfg.request_timeout_ms,
                ))),
        )
        .with_state(state)
}

/// Maps a middleware-level failure onto the documented envelope.
///
/// These are the only errors that do not originate in a handler, so this is the one place a
/// response body is produced outside `ApiError`'s own conversion.
async fn handle_middleware_error(err: tower::BoxError) -> ApiError {
    if err.is::<tower::timeout::error::Elapsed>() {
        tracing::warn!("request exceeded its time budget");
        return ApiError::code(hearth_domain::ErrorCode::Timeout);
    }
    if err.is::<tower::load_shed::error::Overloaded>() {
        // Distinct from a timeout: the request was never started, so a retry is cheap and
        // immediately worthwhile.
        metrics::counter!("hearth_api_shed_total").increment(1);
        tracing::warn!("request shed: concurrency limit reached");
        return ApiError::code(hearth_domain::ErrorCode::Timeout);
    }
    tracing::error!(error = %err, "unhandled middleware error");
    ApiError::code(hearth_domain::ErrorCode::Internal)
}

/// An unmatched route still answers in the documented envelope.
///
/// Without this, axum's default 404 has an empty body, and a client that parses every error
/// response the same way would fail on it. RECON_SPEC.md §10.2: one shape, always.
async fn not_found() -> ApiError {
    ApiError::code(hearth_domain::ErrorCode::NotFound)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    /// A router over a pool that points nowhere.
    ///
    /// `PgPool::connect_lazy` does not dial, so liveness and routing are testable with no
    /// database at all; readiness is covered by the integration tests, which need a real one.
    fn test_router() -> Router {
        let db = hearth_store::sqlx::postgres::PgPoolOptions::new()
            // Short, so a ping against a closed port fails fast. With the production default
            // the pool would still be retrying when the request-timeout middleware fired, and
            // the readiness test would be asserting on a timeout instead of on readiness.
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/none")
            .expect("lazy pool");
        let state = AppState::new(
            db,
            Arc::new(hearth_bus::MemoryBus::new()),
            Arc::new(hearth_testkit::FakeClock::new()),
            Arc::new(hearth_domain::auth::token::SigningKey::generate().expect("keygen")),
            Arc::new(hearth_domain::auth::vault::VaultKey::generate()),
            hearth_domain::auth::password::Policy::INSECURE_FOR_TESTS,
            Arc::new(hearth_media::blob::MemoryBlobStore::new()),
        );
        let cfg = Config {
            bind: ([127, 0, 0, 1], 0).into(),
            database_url: "postgres://127.0.0.1:1/none".to_owned(),
            database_max_connections: 1,
            migrate_on_start: false,
            media_root: "/unused-in-tests".to_owned(),
            worker_in_process: false,
            request_timeout_ms: 5_000,
            max_concurrency: 16,
            log_filter: "off".to_owned(),
            log_json: false,
            jwt_private_key_pem: None,
            jwt_public_key_pem: None,
            vault_key_base64: None,
            gate_url: None,
            insecure_fast_hashing: true,
        };
        build(state, &cfg, None)
    }

    async fn get(path: &str) -> (u16, serde_json::Value, axum::http::HeaderMap) {
        let res = test_router()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("response");
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json, headers)
    }

    #[tokio::test]
    async fn healthz_does_not_touch_the_database() {
        // The pool points at a closed port. If liveness depended on it, this would fail —
        // which is the whole reason liveness and readiness are separate.
        let (status, json, _) = get("/healthz").await;
        assert_eq!(status, 200);
        assert_eq!(json["status"], "ok");
        assert_eq!(json["uptime_secs"], 0);
    }

    #[tokio::test]
    async fn readyz_reports_unavailable_when_the_database_is_unreachable() {
        let (status, json, _) = get("/readyz").await;
        assert_eq!(status, 503);
        assert_eq!(json["status"], "not_ready");
        assert_eq!(json["database"], "down");
    }

    #[tokio::test]
    async fn unknown_routes_use_the_error_envelope() {
        let (status, json, _) = get("/nope").await;
        assert_eq!(status, 404);
        assert_eq!(json["error"]["code"], "not_found");
        assert!(json["error"]["message"].is_string());
    }

    #[tokio::test]
    async fn unknown_v1_routes_use_the_error_envelope_too() {
        let (status, json, _) = get("/v1/does-not-exist").await;
        assert_eq!(status, 404);
        assert_eq!(json["error"]["code"], "not_found");
    }

    #[tokio::test]
    async fn every_response_carries_a_request_id() {
        // The id is what ties a user-visible error to a server trace (§10.2 trace_id).
        let (_, _, headers) = get("/healthz").await;
        let id = headers.get("x-request-id").expect("x-request-id");
        assert!(!id.is_empty());
        // And it must differ per request, or it is useless for correlation.
        let (_, _, other) = get("/healthz").await;
        assert_ne!(id, other.get("x-request-id").expect("x-request-id"));
    }

    #[tokio::test]
    async fn middleware_errors_map_into_the_envelope() {
        // These are the only responses produced outside a handler, and they are the ones a
        // client hits under load — so they must carry the documented shape, and a retryable
        // code rather than `internal`.
        let timeout = handle_middleware_error(Box::new(tower::timeout::error::Elapsed::new()));
        assert_eq!(
            timeout.await.domain().code,
            hearth_domain::ErrorCode::Timeout
        );

        let shed = handle_middleware_error(Box::new(tower::load_shed::error::Overloaded::new()));
        let shed = shed.await;
        assert_eq!(shed.domain().code, hearth_domain::ErrorCode::Timeout);
        assert!(shed.domain().code.is_retryable());
        assert_eq!(
            hearth_proto::ErrorEnvelope::http_status(shed.domain().code),
            504
        );

        // Anything unrecognized must not be reported as retryable.
        #[derive(Debug)]
        struct Other;
        impl std::fmt::Display for Other {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("other")
            }
        }
        impl std::error::Error for Other {}
        let other = handle_middleware_error(Box::new(Other)).await;
        assert_eq!(other.domain().code, hearth_domain::ErrorCode::Internal);
    }

    #[tokio::test]
    async fn metrics_route_is_absent_without_a_recorder() {
        // Installing the Prometheus recorder is a global, once-per-process action, so the
        // router must work without it rather than requiring it.
        let (status, _, _) = get("/metrics").await;
        assert_eq!(status, 404);
    }
}
