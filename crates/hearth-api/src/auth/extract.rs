//! The authenticated-caller extractor.
//!
//! RECON_SPEC.md §12.1: access tokens are stateless, so this does **not** read the database.
//! A session revoked moments ago still has a valid token until it expires, and that window is
//! bounded only by [`ACCESS_TTL`](hearth_domain::auth::token::ACCESS_TTL). The spec accepts
//! that trade on REST and closes it on the gateway and at refresh time. Adding a session
//! lookup here would be a database round-trip on every single request, which is precisely
//! what the short TTL buys us out of.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use hearth_domain::auth::token::AccessClaims;
use hearth_domain::ids::{AccountId, SessionId};
use hearth_domain::ErrorCode;

use crate::error::ApiError;
use crate::state::AppState;

/// A verified caller.
#[derive(Debug, Clone)]
pub struct Caller {
    pub account_id: AccountId,
    pub session_id: SessionId,
    pub caps_version: u32,
}

impl From<AccessClaims> for Caller {
    fn from(c: AccessClaims) -> Self {
        Self {
            account_id: c.sub,
            session_id: c.sid,
            caps_version: c.cv,
        }
    }
}

// axum-core 0.4 still declares this trait with `async_trait`, so the impl must match.
#[async_trait::async_trait]
impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| ApiError::code(ErrorCode::Unauthenticated))?;

        // Case-insensitive scheme: RFC 7235 says the scheme is case-insensitive, and clients
        // in the wild send "bearer".
        let token = header
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ApiError::code(ErrorCode::Unauthenticated))?;

        let verifying = state
            .keys
            .verifying_key()
            .map_err(|_| ApiError::code(ErrorCode::Internal))?;
        let claims = verifying
            .verify(token, &state.clock)
            .map_err(|e| ApiError::new(e.into()))?;
        Ok(Self::from(claims))
    }
}
