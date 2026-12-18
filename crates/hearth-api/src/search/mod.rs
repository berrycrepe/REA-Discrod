//! Search. RECON_SPEC.md §15 Phase 7, §12.6 rule 3.

pub mod handlers;

use axum::routing::get;
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/search", get(handlers::search))
}
