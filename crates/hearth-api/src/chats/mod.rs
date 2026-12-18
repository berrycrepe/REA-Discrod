//! Chats, threads and blocks. RECON_SPEC.md §12.5.

pub mod dto;
pub mod handlers;

use axum::routing::{delete, get, post, put};
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/me/chats", get(handlers::list_my_chats))
        .route("/chats", post(handlers::create_chat))
        .route("/posts/:pid/thread", post(handlers::create_thread))
        .route("/channels/:cid/threads", get(handlers::list_threads))
        .route("/channels/:cid/membership", put(handlers::follow_channel))
        .route(
            "/channels/:cid/membership",
            delete(handlers::unfollow_channel),
        )
        .route("/channels/:cid/members/:aid", post(handlers::add_member))
        .route("/me/blocks", get(handlers::list_blocks))
        .route("/me/blocks/:aid", put(handlers::block_account))
        .route("/me/blocks/:aid", delete(handlers::unblock_account))
}
