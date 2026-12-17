//! Authentication and the caller's own account. RECON_SPEC.md §10.1, §12.1.

pub mod dto;
pub mod extract;
pub mod handlers;

pub use extract::Caller;

use axum::routing::{delete, get, patch, post};
use axum::Router;

use crate::state::AppState;

/// `/v1/auth` and `/v1/me`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/register", post(handlers::register))
        .route("/auth/login", post(handlers::login))
        .route("/auth/mfa/verify", post(handlers::mfa_verify))
        .route("/auth/mfa/enroll", post(handlers::mfa_enroll))
        .route("/auth/mfa/confirm", post(handlers::mfa_confirm))
        .route("/auth/refresh", post(handlers::refresh))
        .route("/auth/logout", post(handlers::logout))
        .route("/auth/sessions", get(handlers::list_sessions))
        .route("/auth/sessions/:id", delete(handlers::revoke_session))
        .route("/me", get(handlers::me))
        .route("/me/profile", patch(handlers::patch_profile))
}
