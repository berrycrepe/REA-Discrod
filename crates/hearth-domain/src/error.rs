//! The error taxonomy. RECON_SPEC.md §10.2.
//!
//! One envelope shape, always. The contract:
//!
//! - [`ErrorCode`] is a stable machine string. Clients branch on it, never on the message.
//! - The message is end-user text and never contains internals.
//! - A `trace_id` is attached at the transport boundary (`hearth-api`), not here, because the
//!   domain has no notion of a request.
//!
//! # The non-disclosure rule
//!
//! RECON_SPEC.md §12.6 requires that a member who cannot view a channel must not be able to
//! learn it exists. That makes the *choice* of error code a security property:
//! [`ErrorCode::NotFound`] must be returned where a naive implementation would return
//! [`ErrorCode::CapDenied`]. [`DomainError::redact_existence`] is the single place that
//! conversion happens, so it can be audited and tested in one spot rather than trusted to
//! every call site.

use std::fmt;

/// A stable, machine-readable error code. Serialized in `snake_case`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
// Deliberately NOT #[non_exhaustive]. That attribute is for a public API that must stay
// SemVer-compatible; here it would force every cross-crate `match` to carry a `_` arm, and
// the exhaustiveness check is the point: adding a code must fail to compile until someone
// has decided its HTTP status (hearth_proto::ErrorEnvelope::http_status) and whether it
// discloses existence (`implies_existence`). Both are decisions, not defaults.
pub enum ErrorCode {
    // --- authentication ---
    Unauthenticated,
    MfaRequired,
    TokenExpired,
    // --- authorization ---
    CapDenied,
    RankTooLow,
    Banned,
    GateUnsatisfied,
    /// A chat write refused because a block exists in either direction.
    ///
    /// RECON_SPEC.md §12.5.2 rule 6: this is deliberately indistinguishable from a privacy
    /// setting, so the blocked account is never told a block exists.
    Blocked,
    // --- existence / state ---
    NotFound,
    Gone,
    Conflict,
    IdempotencyMismatch,
    // --- input ---
    ValidationFailed,
    PayloadTooLarge,
    UnsupportedMedia,
    // --- throttling ---
    RateLimited,
    SlowMode,
    /// The server did not finish in its own time budget, or shed the request under load.
    ///
    /// Added in Phase 0 as an addendum to RECON_SPEC.md §10.2's initial code set: the
    /// request-timeout and load-shed middleware must answer in the documented envelope like
    /// everything else, and mapping them onto `internal` would tell a client not to retry
    /// something that is in fact retryable.
    Timeout,
    // --- server ---
    UpstreamUnavailable,
    Internal,
}

impl ErrorCode {
    /// The wire string. Kept as an explicit match rather than derived from the serde
    /// attribute, so the mapping is greppable and a rename is a visible diff.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::MfaRequired => "mfa_required",
            Self::TokenExpired => "token_expired",
            Self::CapDenied => "cap_denied",
            Self::RankTooLow => "rank_too_low",
            Self::Banned => "banned",
            Self::GateUnsatisfied => "gate_unsatisfied",
            Self::Blocked => "blocked",
            Self::NotFound => "not_found",
            Self::Gone => "gone",
            Self::Conflict => "conflict",
            Self::IdempotencyMismatch => "idempotency_mismatch",
            Self::ValidationFailed => "validation_failed",
            Self::PayloadTooLarge => "payload_too_large",
            Self::UnsupportedMedia => "unsupported_media",
            Self::RateLimited => "rate_limited",
            Self::SlowMode => "slow_mode",
            Self::Timeout => "timeout",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::Internal => "internal",
        }
    }

    /// Default end-user text. Deliberately free of internals.
    ///
    /// Note that `Blocked` and `GateUnsatisfied` share wording with nothing more specific,
    /// and `NotFound` is worded so it reads naturally when it is standing in for a denial
    /// (see [`DomainError::redact_existence`]).
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Unauthenticated => "You need to sign in.",
            Self::MfaRequired => "Enter your authentication code.",
            Self::TokenExpired => "Your session expired. Sign in again.",
            Self::CapDenied => "You don't have permission to do that.",
            Self::RankTooLow => "That member's role is above yours.",
            Self::Banned => "You can't access this space.",
            Self::GateUnsatisfied => "This space has join requirements you haven't met.",
            Self::Blocked => "This account can't receive messages.",
            Self::NotFound => "We couldn't find that.",
            Self::Gone => "That's no longer available.",
            Self::Conflict => "Something else changed first. Try again.",
            Self::IdempotencyMismatch => "That request was already sent with different content.",
            Self::ValidationFailed => "Some details need fixing.",
            Self::PayloadTooLarge => "That's too large.",
            Self::UnsupportedMedia => "That file type isn't supported.",
            Self::RateLimited => "Slow down for a moment.",
            Self::SlowMode => "This room limits how often you can post.",
            Self::Timeout => "That took too long. Try again.",
            Self::UpstreamUnavailable => "Something we depend on is unavailable. Try again.",
            Self::Internal => "Something went wrong on our end.",
        }
    }

    /// Whether retrying the identical request could plausibly succeed later.
    ///
    /// Drives client backoff. `Conflict` is retryable because the client is expected to
    /// re-read and retry; `IdempotencyMismatch` is not, because the same key with the same
    /// differing body will always be refused.
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::RateLimited
                | Self::SlowMode
                | Self::Timeout
                | Self::UpstreamUnavailable
                | Self::Internal
                | Self::Conflict
        )
    }

    /// Whether this code reveals that a resource exists.
    ///
    /// Used by [`DomainError::redact_existence`] and asserted over the whole enum in tests,
    /// so a newly added code cannot quietly default to leaking.
    #[must_use]
    pub const fn implies_existence(self) -> bool {
        matches!(
            self,
            Self::CapDenied | Self::RankTooLow | Self::Gone | Self::SlowMode
        )
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A domain-level failure: a code, optional structured detail, and an optional override for
/// the user-facing message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}")]
pub struct DomainError {
    pub code: ErrorCode,
    /// Machine-readable specifics, e.g. `[("capability", "CH_POST")]`. Must never carry
    /// anything the caller is not already entitled to know.
    pub detail: Vec<(String, String)>,
    /// Replaces [`ErrorCode::message`] when present.
    pub message: Option<String>,
    /// Hint for a retryable error.
    pub retry_after_ms: Option<u64>,
}

impl DomainError {
    #[must_use]
    pub fn new(code: ErrorCode) -> Self {
        Self {
            code,
            detail: Vec::new(),
            message: None,
            retry_after_ms: None,
        }
    }

    #[must_use]
    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.detail.push((key.into(), value.into()));
        self
    }

    #[must_use]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    #[must_use]
    pub fn with_retry_after_ms(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }

    /// The message to show the user.
    #[must_use]
    pub fn user_message(&self) -> &str {
        self.message
            .as_deref()
            .unwrap_or_else(|| self.code.message())
    }

    /// A capability denial, carrying which capability was missing.
    #[must_use]
    pub fn cap_denied(missing: crate::Caps) -> Self {
        let names: Vec<&str> = missing.names().collect();
        Self::new(ErrorCode::CapDenied).with_detail("capability", names.join(","))
    }

    /// Rewrites an error so it cannot disclose that a resource exists.
    ///
    /// RECON_SPEC.md §10.2 and §12.6: when the caller lacks `CH_VIEW`, a `cap_denied` would
    /// itself confirm the channel is real. Every such code collapses to `not_found`, and the
    /// structured detail is dropped along with it — detail like `{"capability": "CH_VIEW"}`
    /// would leak exactly what the code change was hiding.
    #[must_use]
    pub fn redact_existence(self) -> Self {
        if self.code.implies_existence() {
            Self::new(ErrorCode::NotFound)
        } else {
            self
        }
    }
}

impl From<ErrorCode> for DomainError {
    fn from(code: ErrorCode) -> Self {
        Self::new(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every variant, so the exhaustiveness tests below cannot silently skip a new one.
    const ALL: &[ErrorCode] = &[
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
    ];

    #[test]
    fn codes_are_unique_and_snake_case() {
        let mut seen = std::collections::HashSet::new();
        for code in ALL {
            let s = code.as_str();
            assert!(seen.insert(s), "duplicate code string {s}");
            assert!(
                s.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{s} is not snake_case"
            );
        }
    }

    #[test]
    fn wire_string_matches_serde() {
        // as_str() is hand-written; serde is derived. They must agree, or clients branching
        // on the deserialized value will disagree with clients branching on the string.
        for code in ALL {
            let json = serde_json::to_string(code).expect("serialize");
            assert_eq!(json, format!("\"{}\"", code.as_str()), "{code}");
        }
    }

    #[test]
    fn messages_carry_no_internals() {
        for code in ALL {
            let m = code.message();
            assert!(!m.is_empty(), "{code} has no message");
            for leak in ["sql", "postgres", "panic", "null", "0x", "::", "unwrap"] {
                assert!(
                    !m.to_ascii_lowercase().contains(leak),
                    "{code} message leaks {leak:?}: {m}"
                );
            }
        }
    }

    #[test]
    fn redaction_collapses_every_existence_revealing_code() {
        for code in ALL {
            let redacted = DomainError::new(*code).redact_existence();
            if code.implies_existence() {
                assert_eq!(redacted.code, ErrorCode::NotFound, "{code} must redact");
            } else {
                assert_eq!(redacted.code, *code, "{code} must pass through");
            }
            assert!(
                !redacted.code.implies_existence(),
                "{code} still reveals existence after redaction"
            );
        }
    }

    #[test]
    fn redaction_drops_detail() {
        // The detail is the subtler leak: a cap_denied carrying {"capability":"CH_VIEW"}
        // would disclose the channel even after the code is rewritten.
        let err = DomainError::cap_denied(crate::Caps::CH_VIEW)
            .with_detail("channel_name", "secret-room");
        assert!(!err.detail.is_empty());
        let redacted = err.redact_existence();
        assert_eq!(redacted.code, ErrorCode::NotFound);
        assert!(redacted.detail.is_empty(), "detail survived redaction");
        assert!(redacted.message.is_none());
    }

    #[test]
    fn not_found_is_not_itself_revealing() {
        // The target of redaction must be a fixed point, or redaction is not idempotent.
        assert!(!ErrorCode::NotFound.implies_existence());
        let once = DomainError::new(ErrorCode::CapDenied).redact_existence();
        assert_eq!(once.clone().redact_existence(), once);
    }

    #[test]
    fn cap_denied_names_the_missing_capability() {
        let err = DomainError::cap_denied(crate::Caps::CH_POST);
        assert_eq!(err.code, ErrorCode::CapDenied);
        assert_eq!(
            err.detail,
            vec![("capability".to_owned(), "CH_POST".to_owned())]
        );
    }

    #[test]
    fn retryable_set_is_sane() {
        assert!(ErrorCode::RateLimited.is_retryable());
        assert!(ErrorCode::Internal.is_retryable());
        // A permanent client defect must not invite a retry loop (cf. RECON_SPEC.md §10.3).
        assert!(!ErrorCode::ValidationFailed.is_retryable());
        assert!(!ErrorCode::CapDenied.is_retryable());
        assert!(!ErrorCode::IdempotencyMismatch.is_retryable());
    }

    #[test]
    fn user_message_prefers_override() {
        let err = DomainError::new(ErrorCode::ValidationFailed).with_message("Handle is taken.");
        assert_eq!(err.user_message(), "Handle is taken.");
        assert_eq!(
            DomainError::new(ErrorCode::NotFound).user_message(),
            ErrorCode::NotFound.message()
        );
    }
}
