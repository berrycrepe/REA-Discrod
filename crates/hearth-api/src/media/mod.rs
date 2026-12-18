//! Uploads and delivery. RECON_SPEC.md §15 Phase 8.

pub mod dto;
pub mod handlers;

use axum::routing::{get, post, put};
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/uploads", post(handlers::reserve_upload))
        // The upload target. Authorized by the grant in the path, not by a session — which is
        // what makes it presigned, and what lets a future object-store backend hand the client
        // a URL on another host entirely.
        .route("/uploads/:token", put(handlers::upload))
        .route("/assets/:aid", get(handlers::describe_asset))
        .route("/assets/:aid/bytes", get(handlers::serve_asset))
}
