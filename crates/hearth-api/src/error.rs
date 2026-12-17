//! The error envelope, as an axum response. RECON_SPEC.md §10.2.
//!
//! Every fallible handler returns [`ApiError`]. There is no second error type and no handler
//! writes its own body, so the envelope shape is guaranteed by construction rather than by
//! convention.

use axum::response::{IntoResponse, Response};
use hearth_domain::error::{DomainError, ErrorCode};
use hearth_proto::envelope::ErrorEnvelope;

/// A domain error plus the trace it occurred in.
#[derive(Debug)]
pub struct ApiError {
    inner: DomainError,
    trace_id: Option<String>,
}

impl ApiError {
    #[must_use]
    pub fn new(inner: DomainError) -> Self {
        Self {
            inner,
            trace_id: None,
        }
    }

    #[must_use]
    pub fn code(code: ErrorCode) -> Self {
        Self::new(DomainError::new(code))
    }

    /// Attaches the trace ID, so a user-reported error maps to a server trace.
    #[must_use]
    pub fn with_trace_id(mut self, trace_id: impl Into<String>) -> Self {
        self.trace_id = Some(trace_id.into());
        self
    }

    /// Rewrites the error so it cannot disclose that a resource exists.
    ///
    /// RECON_SPEC.md §12.6. Delegates to the domain, which is the one place that mapping
    /// lives.
    #[must_use]
    pub fn redact_existence(mut self) -> Self {
        self.inner = self.inner.redact_existence();
        self
    }

    #[must_use]
    pub const fn domain(&self) -> &DomainError {
        &self.inner
    }
}

impl From<DomainError> for ApiError {
    fn from(inner: DomainError) -> Self {
        Self::new(inner)
    }
}

impl From<ErrorCode> for ApiError {
    fn from(code: ErrorCode) -> Self {
        Self::code(code)
    }
}

/// Store failures become `internal` or `upstream_unavailable`, and the underlying error is
/// **logged, never returned**. A `sqlx` error can quote a query, a column name, or a
/// constraint — none of which belongs in a response body.
impl From<hearth_store::StoreError> for ApiError {
    fn from(err: hearth_store::StoreError) -> Self {
        let code = match &err {
            hearth_store::StoreError::Database(hearth_store::sqlx::Error::PoolTimedOut)
            | hearth_store::StoreError::Database(hearth_store::sqlx::Error::PoolClosed) => {
                ErrorCode::UpstreamUnavailable
            }
            // An expected outcome, not a fault: logging it at `error` would fill the log with
            // ordinary 404s and bury the faults that matter.
            hearth_store::StoreError::NotFound => return Self::code(ErrorCode::NotFound),
            _ => ErrorCode::Internal,
        };
        tracing::error!(error = %err, "store failure");
        Self::code(code)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = ErrorEnvelope::http_status(self.inner.code);
        let envelope = ErrorEnvelope::from_domain(&self.inner, self.trace_id);
        metrics::counter!("hearth_api_errors_total", "code" => self.inner.code.as_str())
            .increment(1);
        let status = axum::http::StatusCode::from_u16(status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        (status, axum::Json(envelope)).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn body_of(r: Response) -> (u16, serde_json::Value) {
        let status = r.status().as_u16();
        let bytes = r.into_body().collect().await.expect("body").to_bytes();
        (status, serde_json::from_slice(&bytes).expect("json"))
    }

    #[tokio::test]
    async fn renders_the_envelope_with_the_mapped_status() {
        let err = ApiError::new(DomainError::cap_denied(hearth_domain::Caps::CH_POST))
            .with_trace_id("abc123");
        let (status, json) = body_of(err.into_response()).await;
        assert_eq!(status, 403);
        assert_eq!(json["error"]["code"], "cap_denied");
        assert_eq!(json["error"]["detail"]["capability"], "CH_POST");
        assert_eq!(json["error"]["trace_id"], "abc123");
    }

    #[tokio::test]
    async fn redacted_errors_become_404_with_nothing_leaked() {
        // The end-to-end §12.6 property at the transport boundary.
        let err = ApiError::new(
            DomainError::cap_denied(hearth_domain::Caps::CH_VIEW)
                .with_detail("channel_name", "secret-room"),
        )
        .redact_existence();
        let (status, json) = body_of(err.into_response()).await;
        assert_eq!(status, 404);
        let body = json.to_string();
        for leak in ["secret-room", "CH_VIEW", "cap_denied", "capability"] {
            assert!(!body.contains(leak), "leaked {leak:?}: {body}");
        }
    }

    #[tokio::test]
    async fn store_errors_never_reach_the_client() {
        // A sqlx error can quote SQL, a column, or a constraint name.
        let err = ApiError::from(hearth_store::StoreError::Database(
            hearth_store::sqlx::Error::ColumnNotFound("password_hash".to_owned()),
        ));
        let (status, json) = body_of(err.into_response()).await;
        assert_eq!(status, 500);
        let body = json.to_string();
        assert!(!body.contains("password_hash"), "leaked column: {body}");
        assert_eq!(json["error"]["code"], "internal");
    }

    #[tokio::test]
    async fn pool_exhaustion_is_reported_as_unavailable() {
        // Distinguished from `internal` so a client knows to retry.
        let err = ApiError::from(hearth_store::StoreError::Database(
            hearth_store::sqlx::Error::PoolTimedOut,
        ));
        let (status, json) = body_of(err.into_response()).await;
        assert_eq!(status, 503);
        assert_eq!(json["error"]["code"], "upstream_unavailable");
    }

    #[tokio::test]
    async fn validation_failure_is_422_and_names_the_field() {
        let err = ApiError::new(hearth_domain::validate::handle("_bad").unwrap_err());
        let (status, json) = body_of(err.into_response()).await;
        assert_eq!(status, 422);
        assert_eq!(json["error"]["detail"]["field"], "handle");
    }
}
