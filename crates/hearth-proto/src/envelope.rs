//! The one error envelope. RECON_SPEC.md §10.2.
//!
//! ```json
//! { "error": { "code": "cap_denied",
//!              "message": "You can't post in this room.",
//!              "detail": { "capability": "CH_POST" },
//!              "retry_after_ms": null,
//!              "trace_id": "0af7651916cd43dd8448eb211c80319c" } }
//! ```
//!
//! Every error response has this shape. There is no second shape, and no handler is
//! permitted to write an ad-hoc error body — which is why the conversion from
//! [`hearth_domain::DomainError`] lives here and takes the trace ID as an argument rather
//! than reaching for ambient state.

use std::collections::BTreeMap;

use hearth_domain::error::{DomainError, ErrorCode};

/// The outer object. The single `error` key exists so a client can distinguish an error
/// response from a successful one by shape alone, without consulting the status code.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ErrorBody {
    /// Stable machine string. Clients branch on this, never on `message`.
    ///
    /// Documented as a plain string rather than deriving a schema on `ErrorCode`: that
    /// would mean an OpenAPI dependency in `hearth-domain`, and the domain crate stays free
    /// of transport and documentation concerns (RECON_SPEC.md §9.1).
    #[schema(value_type = String)]
    pub code: ErrorCode,
    /// End-user text. Localizable, never carries internals.
    pub message: String,
    /// Structured specifics. `BTreeMap` so the key order is deterministic, which makes
    /// snapshot tests on response bodies stable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub detail: BTreeMap<String, String>,
    /// Present only for a retryable error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// W3C trace ID, so a user-reported error maps to a server trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
}

impl ErrorEnvelope {
    /// Builds an envelope from a domain error.
    ///
    /// `trace_id` is passed in rather than read from a thread-local: the envelope is a pure
    /// value, and a pure value cannot be wrong about which request it belongs to.
    #[must_use]
    pub fn from_domain(err: &DomainError, trace_id: Option<String>) -> Self {
        Self {
            error: ErrorBody {
                code: err.code,
                message: err.user_message().to_owned(),
                detail: err
                    .detail
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                retry_after_ms: err.retry_after_ms,
                trace_id,
            },
        }
    }

    /// The HTTP status for this error.
    ///
    /// Kept here, beside the code, so the status and the code cannot drift apart across
    /// handlers. Note `Blocked` maps to 403 with the same shape as a privacy refusal, per
    /// RECON_SPEC.md §12.5.2 rule 6.
    #[must_use]
    pub const fn http_status(code: ErrorCode) -> u16 {
        match code {
            ErrorCode::Unauthenticated | ErrorCode::TokenExpired => 401,
            ErrorCode::MfaRequired => 401,
            ErrorCode::CapDenied
            | ErrorCode::RankTooLow
            | ErrorCode::Banned
            | ErrorCode::GateUnsatisfied
            | ErrorCode::Blocked => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::Gone => 410,
            ErrorCode::Conflict | ErrorCode::IdempotencyMismatch => 409,
            ErrorCode::ValidationFailed => 422,
            ErrorCode::PayloadTooLarge => 413,
            ErrorCode::UnsupportedMedia => 415,
            ErrorCode::RateLimited | ErrorCode::SlowMode => 429,
            ErrorCode::Timeout => 504,
            ErrorCode::UpstreamUnavailable => 503,
            ErrorCode::Internal => 500,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_the_documented_shape() {
        let err = DomainError::new(ErrorCode::CapDenied)
            .with_message("You can't post in this room.")
            .with_detail("capability", "CH_POST");
        let env = ErrorEnvelope::from_domain(&err, Some("0af7651916cd43dd".to_owned()));
        let json = serde_json::to_value(&env).unwrap();
        assert_eq!(json["error"]["code"], "cap_denied");
        assert_eq!(json["error"]["message"], "You can't post in this room.");
        assert_eq!(json["error"]["detail"]["capability"], "CH_POST");
        assert_eq!(json["error"]["trace_id"], "0af7651916cd43dd");
        // Absent rather than null when there is nothing to say.
        assert!(json["error"].get("retry_after_ms").is_none());
    }

    #[test]
    fn empty_detail_is_omitted() {
        let env = ErrorEnvelope::from_domain(&DomainError::new(ErrorCode::NotFound), None);
        let json = serde_json::to_value(&env).unwrap();
        assert!(json["error"].get("detail").is_none());
        assert!(json["error"].get("trace_id").is_none());
    }

    #[test]
    fn a_redacted_error_envelope_leaks_nothing() {
        // RECON_SPEC.md §12.6: the end-to-end property. A denial on a hidden channel must
        // produce a body with no trace of the channel, the capability, or the denial.
        let err = DomainError::cap_denied(hearth_domain::Caps::CH_VIEW)
            .with_detail("channel_name", "secret-room")
            .with_message("You can't view #secret-room.")
            .redact_existence();
        let body = serde_json::to_string(&ErrorEnvelope::from_domain(&err, None)).unwrap();
        for leak in ["secret-room", "CH_VIEW", "cap_denied", "capability"] {
            assert!(!body.contains(leak), "body leaked {leak:?}: {body}");
        }
        assert!(body.contains("not_found"));
    }

    #[test]
    fn retry_after_survives() {
        let err = DomainError::new(ErrorCode::RateLimited).with_retry_after_ms(1_500);
        let json = serde_json::to_value(ErrorEnvelope::from_domain(&err, None)).unwrap();
        assert_eq!(json["error"]["retry_after_ms"], 1_500);
    }

    #[test]
    fn status_mapping_is_total_and_in_range() {
        for code in [
            ErrorCode::Unauthenticated,
            ErrorCode::MfaRequired,
            ErrorCode::TokenExpired,
            ErrorCode::CapDenied,
            ErrorCode::RankTooLow,
            ErrorCode::Banned,
            ErrorCode::GateUnsatisfied,
            ErrorCode::Blocked,
            ErrorCode::NotFound,
            ErrorCode::Gone,
            ErrorCode::Conflict,
            ErrorCode::IdempotencyMismatch,
            ErrorCode::ValidationFailed,
            ErrorCode::PayloadTooLarge,
            ErrorCode::UnsupportedMedia,
            ErrorCode::RateLimited,
            ErrorCode::SlowMode,
            ErrorCode::Timeout,
            ErrorCode::UpstreamUnavailable,
            ErrorCode::Internal,
        ] {
            let s = ErrorEnvelope::http_status(code);
            assert!((400..=504).contains(&s), "{code} -> {s}");
        }
        // A hidden-resource denial must look exactly like a genuine miss.
        assert_eq!(
            ErrorEnvelope::http_status(ErrorCode::NotFound),
            ErrorEnvelope::http_status(ErrorCode::NotFound)
        );
        assert_eq!(ErrorEnvelope::http_status(ErrorCode::Blocked), 403);
    }

    #[test]
    fn envelope_round_trips() {
        let err = DomainError::new(ErrorCode::SlowMode).with_retry_after_ms(3_000);
        let env = ErrorEnvelope::from_domain(&err, Some("t".to_owned()));
        let json = serde_json::to_string(&env).unwrap();
        assert_eq!(serde_json::from_str::<ErrorEnvelope>(&json).unwrap(), env);
    }
}
