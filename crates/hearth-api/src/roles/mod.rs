//! Roles, grants, effective capabilities and the audit log. RECON_SPEC.md §12.3, §12.4.

pub mod dto;
pub mod handlers;

use axum::routing::{delete, get, patch, post, put};
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/spaces/:id/roles", get(handlers::list_roles))
        .route("/spaces/:id/roles", post(handlers::create_role))
        // Declared before `/roles/:rid` so the literal wins: axum 0.7 would otherwise try to
        // parse "order" as a role id and answer 400 for a valid request.
        .route("/spaces/:id/roles/order", put(handlers::reorder_roles))
        .route("/spaces/:id/roles/:rid", patch(handlers::patch_role))
        .route("/spaces/:id/roles/:rid", delete(handlers::delete_role))
        .route(
            "/spaces/:id/members/:aid/roles",
            put(handlers::set_member_roles),
        )
        .route("/spaces/:id/audit", get(handlers::list_audit))
        .route("/channels/:cid/grants", get(handlers::list_channel_grants))
        .route("/channels/:cid/grants", put(handlers::put_channel_grant))
        .route(
            "/channels/:cid/effective-caps",
            get(handlers::effective_caps),
        )
        .route("/shelves/:sid/grants", get(handlers::list_shelf_grants))
        .route("/shelves/:sid/grants", put(handlers::put_shelf_grant))
}
