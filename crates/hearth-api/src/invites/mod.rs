//! Invites. RECON_SPEC.md §8.3, §10.1, §8.5 bits 5 and 6.

pub mod dto;
pub mod handlers;

use axum::routing::{delete, get, post};
use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/spaces/:id/invites", post(handlers::create_invite))
        // Not in §10.1's endpoint list, which shows only the POST. Added because §8.5 bit 6
        // defines `INVITE_MANAGE` as "list and revoke others' invites", and a capability to
        // list with nothing to list from is not a capability.
        .route("/spaces/:id/invites", get(handlers::list_invites))
        // Declared before `/invites/:code` would matter if a code could be "accept"; it
        // cannot, since the alphabet has no lowercase and `ACCEPT` contains `C`,`E`,`P`,`T`
        // but is 6 characters, not 10. Ordered this way regardless, so the route table does
        // not depend on that argument staying true.
        .route("/invites/:code/accept", post(handlers::accept_invite))
        .route("/invites/:code", get(handlers::preview_invite))
        .route("/invites/:code", delete(handlers::revoke_invite))
}
