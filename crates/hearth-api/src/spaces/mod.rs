//! Spaces, rooms and posts. RECON_SPEC.md §10.1.

pub mod dto;
pub mod handlers;

use axum::routing::{delete, get, patch, post};
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/me/spaces", get(handlers::list_my_spaces))
        .route("/spaces", post(handlers::create_space))
        .route("/spaces/:id", get(handlers::get_space))
        .route("/spaces/:id", patch(handlers::patch_space))
        .route("/spaces/:id", delete(handlers::delete_space))
        .route("/spaces/:id/join", post(handlers::join_space))
        .route("/spaces/:id/members", get(handlers::list_members))
        .route("/spaces/:id/members/:aid", delete(handlers::remove_member))
        .route("/spaces/:id/bans", post(handlers::ban_member))
        .route("/spaces/:id/bans/:aid", delete(handlers::unban_member))
        .route("/spaces/:id/shelves", post(handlers::create_shelf))
        .route("/spaces/:id/shelves", get(handlers::list_shelves))
        .route("/spaces/:id/rooms", post(handlers::create_room))
        .route("/spaces/:id/rooms", get(handlers::list_rooms))
        .route("/channels/:id", get(handlers::get_channel))
        .route("/channels/:id", patch(handlers::patch_channel))
        .route("/channels/:id", delete(handlers::delete_channel))
        .route("/channels/:id/posts", get(handlers::list_posts))
        .route("/channels/:id/posts", post(handlers::create_post))
        .route("/posts/:id", patch(handlers::patch_post))
        .route("/posts/:id", delete(handlers::delete_post))
}
