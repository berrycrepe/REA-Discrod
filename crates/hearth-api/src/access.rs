//! The bridge between the database and the pure resolver. RECON_SPEC.md §12.3.
//!
//! `hearth_domain::authz::resolve` deliberately knows nothing about storage. This module is
//! the only place that gathers its inputs, so there is exactly one answer to "where do
//! capabilities come from" and one place to audit when the answer looks wrong.
//!
//! Every function here returns `not_found` rather than a denial when the actor cannot see the
//! thing at all (§12.6). That is not politeness: distinguishing "forbidden" from "absent"
//! tells an outsider that a space or room exists, which is exactly the disclosure a private
//! room is supposed to prevent.

use hearth_domain::authz::{self, ChannelCtx, ChannelShape};
use hearth_domain::caps::Caps;
use hearth_domain::ids::{AccountId, ChannelId, SpaceId};
use hearth_domain::ErrorCode;
use hearth_store::channel::ChannelRow;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// A resolved channel access decision, carrying the facts the handler still needs.
#[derive(Debug, Clone)]
pub struct ChannelAccess {
    pub channel: ChannelRow,
    pub space_id: SpaceId,
    pub caps: Caps,
    pub is_owner: bool,
}

/// Resolves what `actor` may do in a space, with no channel in play.
///
/// Used for space-level operations (rename, member list). The channel-shaped context is
/// filled in as a room so steps 0–5 run unchanged; there is no separate space-level
/// resolver to keep in step with this one.
pub async fn space_caps(
    state: &AppState,
    space_id: SpaceId,
    actor: AccountId,
) -> ApiResult<(Caps, bool)> {
    let facts = hearth_store::space::member_facts(&state.db, space_id, actor)
        .await?
        // No such space, or soft-deleted. Indistinguishable from "not visible to you", by
        // design.
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    let ctx = ChannelCtx {
        actor,
        space_owner: facts.owner_id,
        is_banned: facts.is_banned,
        is_member: facts.is_member,
        base_caps: facts.base_caps,
        role_caps: facts.role_caps,
        muted_until: facts.muted_until,
        shape: ChannelShape::Room,
        // No channel is in play, so no grant applies. A space-level question is deliberately
        // answered by the same resolver rather than a parallel one.
        shelf_grants: &[],
        channel_grants: &[],
    };
    let caps = authz::resolve(&ctx, state.clock.now()).map_err(gate_to_error)?;
    Ok((caps, actor == facts.owner_id))
}

/// Resolves what `actor` may do in a channel.
pub async fn channel_access(
    state: &AppState,
    channel_id: ChannelId,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // Phase 2 creates only rooms. Threads and chats arrive in Phase 5; refusing them here
    // rather than guessing a shape means an unfinished path fails loudly instead of
    // resolving under the wrong rules.
    let space_id = match channel.kind.as_str() {
        "room" => channel
            .space_id
            .ok_or_else(|| ApiError::code(ErrorCode::Internal))?,
        _ => return Err(ApiError::code(ErrorCode::NotFound)),
    };

    let facts = hearth_store::space::member_facts(&state.db, space_id, actor)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // Both grant tiers in one query (§16 Q9). Fetched even for the owner, who ignores them,
    // because the alternative is a branch whose cheap path is the one that must never be
    // wrong — and the owner is one account per space, not a hot path worth optimising.
    let (shelf_grants, channel_grants) = hearth_store::role::grants_for_actor(
        &state.db,
        channel_id,
        channel.shelf_id,
        space_id,
        actor,
    )
    .await?;

    let ctx = ChannelCtx {
        actor,
        space_owner: facts.owner_id,
        is_banned: facts.is_banned,
        is_member: facts.is_member,
        base_caps: facts.base_caps,
        role_caps: facts.role_caps,
        muted_until: facts.muted_until,
        shape: ChannelShape::Room,
        shelf_grants: &shelf_grants,
        channel_grants: &channel_grants,
    };
    let caps = authz::resolve(&ctx, state.clock.now()).map_err(gate_to_error)?;

    // §12.6 rule 2, enforced centrally. Without `CH_VIEW` the channel must be
    // indistinguishable from one that does not exist, and that has to happen *here* rather
    // than in each handler: a route that needs no capability — reading the channel record,
    // asking for effective capabilities — would otherwise answer 200 and confirm the room.
    // Phase 4 found exactly that hole, in two routes.
    if !caps.contains(Caps::CH_VIEW) {
        return Err(ApiError::new(
            hearth_domain::DomainError::new(ErrorCode::NotFound).redact_existence(),
        ));
    }

    Ok(ChannelAccess {
        channel,
        space_id,
        caps,
        is_owner: actor == facts.owner_id,
    })
}

/// Resolves a channel for an administrator **without** the `CH_VIEW` gate.
///
/// Only the grant editor may use this. §12.3's Divergence 1 lets an admin be denied
/// `CH_VIEW` on a room, and its stated mitigation is that `GRANT_MANAGE` can still repair
/// the grant — which is impossible if every channel route first demands the view the admin
/// just lost. The caller **must** require `GRANT_MANAGE` on the result; nothing weaker, or
/// this becomes the disclosure hole the gate above exists to close.
pub async fn channel_admin_access(
    state: &AppState,
    channel_id: ChannelId,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let space_id = match channel.kind.as_str() {
        "room" => channel
            .space_id
            .ok_or_else(|| ApiError::code(ErrorCode::Internal))?,
        _ => return Err(ApiError::code(ErrorCode::NotFound)),
    };
    let facts = hearth_store::space::member_facts(&state.db, space_id, actor)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let (shelf_grants, channel_grants) = hearth_store::role::grants_for_actor(
        &state.db,
        channel_id,
        channel.shelf_id,
        space_id,
        actor,
    )
    .await?;

    let ctx = ChannelCtx {
        actor,
        space_owner: facts.owner_id,
        is_banned: facts.is_banned,
        is_member: facts.is_member,
        base_caps: facts.base_caps,
        role_caps: facts.role_caps,
        muted_until: facts.muted_until,
        shape: ChannelShape::Room,
        shelf_grants: &shelf_grants,
        channel_grants: &channel_grants,
    };
    let caps = authz::resolve(&ctx, state.clock.now()).map_err(gate_to_error)?;
    Ok(ChannelAccess {
        channel,
        space_id,
        caps,
        is_owner: actor == facts.owner_id,
    })
}

/// Resolves a channel for an account **with the reasoning attached** (§12.7).
///
/// A separate entry point rather than a flag on [`channel_access`], so the traced path cannot
/// become the default by accident: it allocates a label per step, and every ordinary
/// authorization check goes through the untraced one.
pub async fn channel_trace(
    state: &AppState,
    channel_id: ChannelId,
    subject: AccountId,
) -> ApiResult<(authz::Trace, ChannelRow)> {
    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let space_id = match channel.kind.as_str() {
        "room" => channel
            .space_id
            .ok_or_else(|| ApiError::code(ErrorCode::Internal))?,
        _ => return Err(ApiError::code(ErrorCode::NotFound)),
    };
    let facts = hearth_store::space::member_facts(&state.db, space_id, subject)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let (shelf_grants, channel_grants) = hearth_store::role::grants_for_actor(
        &state.db,
        channel_id,
        channel.shelf_id,
        space_id,
        subject,
    )
    .await?;

    let ctx = ChannelCtx {
        actor: subject,
        space_owner: facts.owner_id,
        is_banned: facts.is_banned,
        is_member: facts.is_member,
        base_caps: facts.base_caps,
        role_caps: facts.role_caps,
        muted_until: facts.muted_until,
        shape: ChannelShape::Room,
        shelf_grants: &shelf_grants,
        channel_grants: &channel_grants,
    };
    Ok((authz::resolve_traced(&ctx, state.clock.now()), channel))
}

/// Drops the channels `actor` cannot view (§12.6 rule 1).
///
/// A listing is the easiest place to leak a private room, and the leak is invisible to a
/// status-code assertion: the response is a perfectly ordinary 200 with one name too many.
/// Phase 4 shipped exactly that bug and `a_room_denied_view_is_absent_from_listings_and_not_found_on_fetch`
/// is what caught it.
///
/// One query for the member facts and one for every grant in the space, so the cost does not
/// grow with the number of rooms.
pub async fn filter_visible(
    state: &AppState,
    space_id: SpaceId,
    actor: AccountId,
    channels: Vec<ChannelRow>,
) -> ApiResult<Vec<ChannelRow>> {
    let facts = hearth_store::space::member_facts(&state.db, space_id, actor)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let (by_channel, by_shelf) =
        hearth_store::role::grants_in_space(&state.db, space_id, actor).await?;

    let now = state.clock.now();
    let empty: Vec<hearth_domain::authz::GrantRule> = Vec::new();
    Ok(channels
        .into_iter()
        .filter(|channel| {
            let shelf_grants = channel
                .shelf_id
                .and_then(|s| by_shelf.get(&s))
                .unwrap_or(&empty);
            let channel_grants = by_channel.get(&channel.id).unwrap_or(&empty);
            let ctx = ChannelCtx {
                actor,
                space_owner: facts.owner_id,
                is_banned: facts.is_banned,
                is_member: facts.is_member,
                base_caps: facts.base_caps,
                role_caps: facts.role_caps,
                muted_until: facts.muted_until,
                shape: ChannelShape::Room,
                shelf_grants,
                channel_grants,
            };
            authz::resolve(&ctx, now).is_ok_and(|caps| caps.contains(Caps::CH_VIEW))
        })
        .collect())
}

/// Requires a capability, or fails with the right code.
pub fn require(caps: Caps, needed: Caps) -> ApiResult<()> {
    if caps.contains(needed) {
        Ok(())
    } else {
        Err(ApiError::new(
            hearth_domain::DomainError::new(ErrorCode::CapDenied)
                .with_detail("capability", needed.first_name().unwrap_or("unknown")),
        ))
    }
}

/// Turns a hard gate into a response, honouring §12.6.
///
/// A ban is reported as a ban because the account already knows it is banned and hiding it
/// only produces a confusing "not found" for a space they were reading yesterday. Every other
/// gate becomes `not_found` with no detail.
fn gate_to_error(gate: authz::Gate) -> ApiError {
    let err = hearth_domain::DomainError::new(gate.code());
    ApiError::new(if gate.is_disclosable() {
        err.with_message("You can't access this space.")
    } else {
        err.redact_existence()
    })
}
