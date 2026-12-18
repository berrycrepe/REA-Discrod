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
use hearth_domain::ids::{AccountId, ChannelId, PostId, SpaceId};
use hearth_domain::ErrorCode;
use hearth_store::channel::ChannelRow;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// A resolved channel access decision, carrying the facts the handler still needs.
#[derive(Debug, Clone)]
pub struct ChannelAccess {
    pub channel: ChannelRow,
    /// `None` for a chat, which belongs to no space (§12.5). Optional rather than a
    /// placeholder so a caller that needs a space has to say what it does without one.
    pub space_id: Option<SpaceId>,
    pub caps: Caps,
    /// Whether the actor owns the channel's space. Always `false` for a chat: a chat has no
    /// owner, and §12.5 is explicit that no administrator of any space can reach one.
    pub is_owner: bool,
}

impl ChannelAccess {
    /// The space this channel belongs to, or `Internal` if it has none.
    ///
    /// For callers that only ever run on rooms. Returning an error beats `expect`, because
    /// the invariant is enforced by a `match` on `kind` several frames away.
    pub fn space(&self) -> ApiResult<SpaceId> {
        self.space_id
            .ok_or_else(|| ApiError::code(ErrorCode::Internal))
    }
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

/// Resolves what `actor` may do in a channel, whichever of the three kinds it is.
///
/// One entry point for every kind, so a handler cannot accidentally authorize a chat under
/// room rules. Each kind gathers different facts and they all end in the same
/// `authz::resolve`; there is no second decision procedure anywhere.
pub async fn channel_access(
    state: &AppState,
    channel_id: ChannelId,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    match channel.kind.as_str() {
        "room" => room_access(state, channel, actor).await,
        "chat" => chat_access(state, channel, actor).await,
        "thread" => thread_access(state, channel, actor).await,
        // An unknown kind is a schema the code has not caught up with. `not_found` rather
        // than `internal`, because guessing a shape is how a channel gets authorized under
        // the wrong rules.
        _ => Err(ApiError::code(ErrorCode::NotFound)),
    }
}

/// A room: space membership, roles, and both grant tiers.
async fn room_access(
    state: &AppState,
    channel: ChannelRow,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let space_id = channel
        .space_id
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
    let facts = hearth_store::space::member_facts(&state.db, space_id, actor)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // Both grant tiers in one query (§16 Q9). Fetched even for the owner, who ignores them,
    // because the alternative is a branch whose cheap path is the one that must never be
    // wrong — and the owner is one account per space, not a hot path worth optimising.
    let (shelf_grants, channel_grants) = hearth_store::role::grants_for_actor(
        &state.db,
        channel.id,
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
        return Err(hidden());
    }

    Ok(ChannelAccess {
        channel,
        space_id: Some(space_id),
        caps,
        is_owner: actor == facts.owner_id,
    })
}

/// A chat: the member list is the whole of the authorization story (§12.5).
///
/// No space, no roles, no owner, no grants. The resolver is still the one that decides,
/// because routing chats around it would create a second authorization path — and the gate
/// that matters, `ChannelShape::Chat`, already lives there.
async fn chat_access(
    state: &AppState,
    channel: ChannelRow,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let in_member_list =
        hearth_store::channel::is_channel_member(&state.db, channel.id, actor).await?;

    let ctx = ChannelCtx {
        actor,
        // No account owns a chat. `nil` is never a real account id — every id this system
        // mints is a UUIDv7 — so the owner branch in §12.3 step 2 cannot fire, which is what
        // makes "no administrator of any space can read a chat" true by construction rather
        // than by remembering to check.
        space_owner: AccountId::from_uuid(uuid::Uuid::nil()),
        // A space ban and a space membership are not facts about a chat. The chat's own gate
        // below is authoritative, so these are set to let step 0 fall through to it.
        is_banned: false,
        is_member: true,
        base_caps: Caps::CHAT_PARTICIPANT,
        role_caps: Caps::NONE,
        // A space mute does not reach a chat: muting is a moderator's tool within their
        // space, and a chat is outside every space.
        muted_until: None,
        shape: ChannelShape::Chat { in_member_list },
        shelf_grants: &[],
        channel_grants: &[],
    };
    let caps = authz::resolve(&ctx, state.clock.now()).map_err(gate_to_error)?;

    Ok(ChannelAccess {
        channel,
        space_id: None,
        caps,
        is_owner: false,
    })
}

/// A thread: the parent room's capabilities, re-checked now (§12.5.1).
///
/// Parent access is never cached into `channel_member`. Losing `CH_VIEW` on the room loses
/// every thread in it at once, with no cleanup job, and a stale membership row therefore
/// cannot grant access to anything.
async fn thread_access(
    state: &AppState,
    channel: ChannelRow,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let parent_id = channel
        .parent_id
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
    let space_id = channel
        .space_id
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;

    let parent = hearth_store::channel::find_channel(&state.db, parent_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let facts = hearth_store::space::member_facts(&state.db, space_id, actor)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // The PARENT's grants, not the thread's. A thread carries no grants of its own: §12.5.1
    // gives it the room's permissions, narrowed at most by `thread_access = 'members'`.
    let (shelf_grants, channel_grants) = hearth_store::role::grants_for_actor(
        &state.db,
        parent_id,
        parent.shelf_id,
        space_id,
        actor,
    )
    .await?;

    // Resolve the parent first. `parent_visible` is a fact about the room, computed with the
    // room's own shape, so a thread cannot be made visible by a quirk of thread resolution.
    let parent_ctx = ChannelCtx {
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
    let parent_visible = authz::resolve(&parent_ctx, state.clock.now())
        .is_ok_and(|caps| caps.contains(Caps::CH_VIEW));

    let in_member_list =
        hearth_store::channel::is_channel_member(&state.db, channel.id, actor).await?;
    let access_is_members = channel.thread_access.as_deref() == Some("members");

    let ctx = ChannelCtx {
        shape: ChannelShape::Thread {
            parent_visible,
            access_is_members,
            in_member_list,
        },
        ..parent_ctx
    };
    let caps = authz::resolve(&ctx, state.clock.now()).map_err(gate_to_error)?;

    if !caps.contains(Caps::CH_VIEW) {
        return Err(hidden());
    }

    Ok(ChannelAccess {
        channel,
        space_id: Some(space_id),
        caps,
        is_owner: actor == facts.owner_id,
    })
}

/// Resolves a **room** for an administrator, without the `CH_VIEW` gate.
///
/// Only the grant editor may use this. §12.3's Divergence 1 lets an admin be denied
/// `CH_VIEW` on a room, and its stated mitigation is that `GRANT_MANAGE` can still repair
/// the grant — which is impossible if every channel route first demands the view the admin
/// just lost. The caller **must** require `GRANT_MANAGE` on the result; nothing weaker, or
/// this becomes the disclosure hole the gate exists to close.
///
/// Rooms only. A chat has no grants to edit and a thread inherits its room's, so neither has
/// an administrator's view to restore.
pub async fn channel_admin_access(
    state: &AppState,
    channel_id: ChannelId,
    actor: AccountId,
) -> ApiResult<ChannelAccess> {
    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    if channel.kind != "room" {
        return Err(ApiError::code(ErrorCode::NotFound));
    }
    let space_id = channel
        .space_id
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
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
        space_id: Some(space_id),
        caps,
        is_owner: actor == facts.owner_id,
    })
}

/// The one response a channel the actor cannot see is allowed to produce (§12.6).
fn hidden() -> ApiError {
    ApiError::new(hearth_domain::DomainError::new(ErrorCode::NotFound).redact_existence())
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

/// Fills in `reply_preview` for a page of posts. RECON_SPEC.md §12.6 rule 5.
///
/// Every quoted post is resolved through [`channel_access`], per reader. A quoted post is
/// rendered as **unavailable** — no author, no body, no timestamp — when it is deleted, when
/// it has vanished, or when the reader cannot view the channel it lives in. Those cases are
/// deliberately indistinguishable from one another.
///
/// Replies are constrained at write time to the same channel, so in ordinary operation the
/// visibility check passes whenever the reader can see the reply at all. It is still checked:
/// the write-time rule could be relaxed later, a thread's access can narrow after the fact,
/// and a check that is only correct because of an invariant elsewhere is the kind that stops
/// being correct silently.
pub async fn attach_reply_previews(
    state: &AppState,
    reader: AccountId,
    posts: &mut [crate::spaces::dto::PostResponse],
) -> ApiResult<()> {
    use std::collections::HashMap;

    let wanted: Vec<PostId> = posts.iter().filter_map(|p| p.reply_to_id).collect();
    if wanted.is_empty() {
        return Ok(());
    }

    let mut resolved: HashMap<PostId, crate::spaces::dto::ReplyPreview> = HashMap::new();
    for id in wanted {
        if resolved.contains_key(&id) {
            continue;
        }
        let preview = match hearth_store::post::find_post(&state.db, id).await? {
            Some(quoted) => {
                let visible = channel_access(state, quoted.channel_id, reader)
                    .await
                    .is_ok();
                if visible {
                    crate::spaces::dto::ReplyPreview::of(&quoted)
                } else {
                    crate::spaces::dto::ReplyPreview::unavailable(id)
                }
            }
            None => crate::spaces::dto::ReplyPreview::unavailable(id),
        };
        resolved.insert(id, preview);
    }

    for post in posts.iter_mut() {
        if let Some(id) = post.reply_to_id {
            post.reply_preview = resolved.get(&id).cloned();
        }
    }
    Ok(())
}
