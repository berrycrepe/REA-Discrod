//! Marks, pins, read cursors and notifications. RECON_SPEC.md §8.4, §8.5, §15 Phase 6.

pub mod dto;
pub mod fanout;
pub mod handlers;

use axum::routing::{delete, get, put};
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/posts/:pid/marks", get(handlers::list_marks))
        .route("/posts/:pid/marks/:emoji", put(handlers::add_mark))
        .route("/posts/:pid/marks/:emoji", delete(handlers::remove_mark))
        .route(
            "/posts/:pid/marks/:emoji/accounts",
            get(handlers::mark_accounts),
        )
        .route("/channels/:cid/pins", get(handlers::list_pins))
        .route("/channels/:cid/pins/:pid", put(handlers::add_pin))
        .route("/channels/:cid/pins/:pid", delete(handlers::remove_pin))
        .route("/channels/:cid/cursor", put(handlers::put_cursor))
        .route("/me/cursors", get(handlers::list_cursors))
        .route("/me/notify", get(handlers::list_prefs))
        .route("/me/notify", put(handlers::put_global_pref))
        .route("/spaces/:id/notify", put(handlers::put_space_pref))
        .route("/channels/:cid/notify", get(handlers::resolved_pref))
        .route("/channels/:cid/notify", put(handlers::put_channel_pref))
}
