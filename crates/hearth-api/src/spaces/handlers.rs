//! Space, room and post handlers. RECON_SPEC.md §10.1, §12.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use hearth_domain::caps::Caps;
use hearth_domain::ids::{AccountId, ChannelId, PostId, ShelfId, SpaceId};
use hearth_domain::{validate, DomainError, ErrorCode};
use hearth_store::outbox::{self, StreamKind};
use hearth_store::post::CreateOutcome;

use super::dto::*;
use crate::access;
use crate::auth::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn bad(field: &str, message: &str) -> ApiError {
    ApiError::new(
        DomainError::new(ErrorCode::ValidationFailed)
            .with_detail("field", field)
            .with_message(message),
    )
}

/// Accepts only the gate values the enum defines.
///
/// Checked here rather than left to Postgres: an invalid enum cast surfaces as a database
/// error, which the error layer correctly refuses to describe, so the caller would get an
/// opaque 500 for what is a plain validation mistake.
fn parse_gate(raw: Option<&str>) -> ApiResult<Option<&str>> {
    match raw {
        None => Ok(None),
        Some(g @ ("open" | "verified_email" | "invite_only")) => Ok(Some(g)),
        Some(_) => Err(bad("gate", "Use open, verified_email or invite_only.")),
    }
}

// ------------------------------------------------------------------ spaces

/// `POST /v1/spaces`
pub async fn create_space(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<CreateSpaceRequest>,
) -> ApiResult<(StatusCode, Json<SpaceResponse>)> {
    let name = validate::space_name(&body.name)?;
    let gate = parse_gate(body.gate.as_deref())?.unwrap_or("open");
    let now = state.clock.now();
    let id = SpaceId::new();

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::space::create_space(&mut tx, id, &name, caller.account_id, gate, now).await?;
    outbox::append(
        &mut tx,
        StreamKind::Space,
        id.into_uuid(),
        "space.created",
        serde_json::json!({ "space_id": id, "name": name, "owner_id": caller.account_id }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let space = hearth_store::space::find_space(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
    Ok((StatusCode::CREATED, Json(space_response(space, Caps::ALL))))
}

fn space_response(s: hearth_store::space::SpaceRow, caps: Caps) -> SpaceResponse {
    SpaceResponse {
        id: s.id,
        name: s.name,
        slug: s.slug,
        owner_id: s.owner_id,
        gate: s.gate,
        created_at: s.created_at,
        my_caps: caps.to_i64().to_string(),
    }
}

/// `GET /v1/spaces/{id}`
pub async fn get_space(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<SpaceResponse>> {
    let id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, id, caller.account_id).await?;
    let space = hearth_store::space::find_space(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    Ok(Json(space_response(space, caps)))
}

/// `GET /v1/me/spaces`
pub async fn list_my_spaces(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Vec<SpaceResponse>>> {
    let spaces = hearth_store::space::list_my_spaces(&state.db, caller.account_id).await?;
    // Capabilities are resolved per space rather than guessed: ownership is not the only way
    // to hold them, and reporting the wrong set here would have clients hide controls that
    // work, or show controls that do not.
    let mut out = Vec::with_capacity(spaces.len());
    for space in spaces {
        let (caps, _) = access::space_caps(&state, space.id, caller.account_id).await?;
        out.push(space_response(space, caps));
    }
    Ok(Json(out))
}

/// `PATCH /v1/spaces/{id}`
pub async fn patch_space(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<PatchSpaceRequest>,
) -> ApiResult<Json<SpaceResponse>> {
    let id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, id, caller.account_id).await?;
    access::require(caps, Caps::SPACE_EDIT)?;

    let name = body.name.as_deref().map(validate::space_name).transpose()?;
    let gate = parse_gate(body.gate.as_deref())?;
    let now = state.clock.now();

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::space::update_space(&mut *tx, id, name.as_deref(), gate).await?;
    outbox::append(
        &mut tx,
        StreamKind::Space,
        id.into_uuid(),
        "space.updated",
        serde_json::json!({ "space_id": id, "name": name, "gate": gate }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let space = hearth_store::space::find_space(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    Ok(Json(space_response(space, caps)))
}

/// `DELETE /v1/spaces/{id}`
///
/// Owner only, and not delegable. `SPACE_EDIT` lets someone rename a space; destroying it
/// takes every room and post with it, and that is not a capability worth granting by
/// accident.
pub async fn delete_space(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let id = SpaceId::from_uuid(id);
    let (_, is_owner) = access::space_caps(&state, id, caller.account_id).await?;
    if !is_owner {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::CapDenied)
                .with_message("Only the space owner can delete it."),
        ));
    }
    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let deleted = hearth_store::space::delete_space(&mut *tx, id, now).await?;
    if deleted {
        outbox::append(
            &mut tx,
            StreamKind::Space,
            id.into_uuid(),
            "space.deleted",
            serde_json::json!({ "space_id": id }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/spaces/{id}/join`
///
/// Only `open` spaces. `verified_email` needs email verification and `invite_only` needs
/// invites, neither of which exists yet; refusing them is honest, whereas treating them as
/// open would quietly make every gate meaningless.
pub async fn join_space(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let id = SpaceId::from_uuid(id);
    let facts = hearth_store::space::member_facts(&state.db, id, caller.account_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    if facts.is_banned {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Banned).with_message("You can't join this space."),
        ));
    }
    if facts.is_member {
        return Ok(StatusCode::NO_CONTENT);
    }
    let space = hearth_store::space::find_space(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    // `verified_email` is now enforceable rather than merely refused: Phase 2 turned every
    // non-open gate away because nothing could satisfy either of them, and invites have since
    // made `invite_only` satisfiable. Leaving this one refusing outright would mean two
    // behaviours for one rule, since `accept_invite` checks the same gate properly.
    match space.gate.as_str() {
        "open" => {}
        "verified_email" => {
            let account = hearth_store::identity::find_account(&state.db, caller.account_id)
                .await?
                .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
            if !account.email_verified {
                return Err(ApiError::new(
                    DomainError::new(ErrorCode::GateUnsatisfied)
                        .with_detail("gate", "verified_email")
                        .with_message("Verify your email address before joining this space."),
                ));
            }
        }
        _ => {
            return Err(ApiError::new(
                DomainError::new(ErrorCode::GateUnsatisfied)
                    .with_detail("gate", space.gate.clone())
                    .with_message("This space needs an invite."),
            ))
        }
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let joined = hearth_store::space::join_space(&mut *tx, id, caller.account_id, now).await?;
    if joined {
        outbox::append(
            &mut tx,
            StreamKind::Space,
            id.into_uuid(),
            "member.joined",
            serde_json::json!({ "space_id": id, "account_id": caller.account_id }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/spaces/{id}/members`
pub async fn list_members(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<MemberResponse>>> {
    let id = SpaceId::from_uuid(id);
    // Membership alone is enough to see the member list; `space_caps` already refused
    // non-members with `not_found`.
    access::space_caps(&state, id, caller.account_id).await?;
    let members = hearth_store::space::list_members(&state.db, id, 200).await?;
    Ok(Json(
        members
            .into_iter()
            .map(|m| MemberResponse {
                account_id: m.account_id,
                handle: m.handle,
                display_name: m.display_name,
                nickname: m.nickname,
                joined_at: m.joined_at,
                muted_until: m.muted_until,
            })
            .collect(),
    ))
}

/// `DELETE /v1/spaces/{id}/members/{account_id}`
///
/// Leaving is removing yourself, so one route covers both and the owner cannot abandon a
/// space they still own.
pub async fn remove_member(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, account_id)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let id = SpaceId::from_uuid(id);
    let target = AccountId::from_uuid(account_id);
    let (caps, is_owner) = access::space_caps(&state, id, caller.account_id).await?;

    if target == caller.account_id {
        if is_owner {
            return Err(ApiError::new(
                DomainError::new(ErrorCode::Conflict)
                    .with_message("Transfer or delete the space before leaving it."),
            ));
        }
    } else {
        access::require(caps, Caps::SPACE_ADMIN)?;
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let removed = hearth_store::space::leave_space(&mut *tx, id, target).await?;
    if removed {
        outbox::append(
            &mut tx,
            StreamKind::Space,
            id.into_uuid(),
            "member.left",
            serde_json::json!({ "space_id": id, "account_id": target }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/spaces/{id}/bans`
pub async fn ban_member(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<BanRequest>,
) -> ApiResult<StatusCode> {
    let id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, id, caller.account_id).await?;
    access::require(caps, Caps::SPACE_ADMIN)?;

    let space = hearth_store::space::find_space(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    if body.account_id == space.owner_id {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::CapDenied).with_message("The owner can't be banned."),
        ));
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::space::ban_account(
        &mut tx,
        id,
        body.account_id,
        caller.account_id,
        body.reason.as_deref(),
        now,
    )
    .await?;
    outbox::append(
        &mut tx,
        StreamKind::Space,
        id.into_uuid(),
        "member.banned",
        serde_json::json!({ "space_id": id, "account_id": body.account_id }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/spaces/{id}/bans/{account_id}`
pub async fn unban_member(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, account_id)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, id, caller.account_id).await?;
    access::require(caps, Caps::SPACE_ADMIN)?;
    hearth_store::space::unban_account(&state.db, id, AccountId::from_uuid(account_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------------ shelves and rooms

/// `POST /v1/spaces/{id}/shelves`
pub async fn create_shelf(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<CreateShelfRequest>,
) -> ApiResult<(StatusCode, Json<ShelfResponse>)> {
    let id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, id, caller.account_id).await?;
    access::require(caps, Caps::ROOM_MANAGE)?;
    let name = validate::channel_name(&body.name)?;

    let shelf_id = ShelfId::new();
    let position = body.position.unwrap_or(0);
    hearth_store::space::create_shelf(&state.db, shelf_id, id, &name, position).await?;
    Ok((
        StatusCode::CREATED,
        Json(ShelfResponse {
            id: shelf_id,
            name,
            position,
        }),
    ))
}

/// `GET /v1/spaces/{id}/shelves`
pub async fn list_shelves(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<ShelfResponse>>> {
    let id = SpaceId::from_uuid(id);
    access::space_caps(&state, id, caller.account_id).await?;
    let shelves = hearth_store::space::list_shelves(&state.db, id).await?;
    Ok(Json(
        shelves
            .into_iter()
            .map(|s| ShelfResponse {
                id: s.id,
                name: s.name,
                position: s.position,
            })
            .collect(),
    ))
}

fn channel_response(c: hearth_store::channel::ChannelRow) -> ChannelResponse {
    ChannelResponse {
        id: c.id,
        kind: c.kind,
        space_id: c.space_id,
        shelf_id: c.shelf_id,
        name: c.name,
        topic: c.topic,
        slow_mode_secs: c.slow_mode_secs,
        position: c.position,
        seq_head: c.seq_head,
    }
}

/// `POST /v1/spaces/{id}/rooms`
pub async fn create_room(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<CreateRoomRequest>,
) -> ApiResult<(StatusCode, Json<ChannelResponse>)> {
    let id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, id, caller.account_id).await?;
    access::require(caps, Caps::ROOM_MANAGE)?;

    let name = validate::channel_name(&body.name)?;
    let topic = body.topic.as_deref().map(validate::topic).transpose()?;
    let now = state.clock.now();
    let channel_id = ChannelId::new();

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::channel::create_room(
        &mut *tx,
        hearth_store::channel::NewRoom {
            id: channel_id,
            space_id: id,
            shelf_id: body.shelf_id,
            name: &name,
            topic: topic.as_deref(),
            position: body.position.unwrap_or(0),
        },
        now,
    )
    .await?;
    outbox::append(
        &mut tx,
        StreamKind::Space,
        id.into_uuid(),
        "room.created",
        serde_json::json!({ "space_id": id, "channel_id": channel_id, "name": name }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
    Ok((StatusCode::CREATED, Json(channel_response(channel))))
}

/// `GET /v1/spaces/{id}/rooms`
///
/// Phase 4 filters this by `CH_VIEW` per room (§12.6). Until grants exist there is nothing to
/// filter by, and every member can see every room in the space.
pub async fn list_rooms(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<ChannelResponse>>> {
    let id = SpaceId::from_uuid(id);
    access::space_caps(&state, id, caller.account_id).await?;
    let rooms = hearth_store::channel::list_rooms(&state.db, id).await?;
    let visible = access::filter_visible(&state, id, caller.account_id, rooms).await?;
    Ok(Json(visible.into_iter().map(channel_response).collect()))
}

/// `GET /v1/channels/{id}`
pub async fn get_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<ChannelResponse>> {
    let access =
        access::channel_access(&state, ChannelId::from_uuid(id), caller.account_id).await?;
    access::require(access.caps, Caps::CH_VIEW)?;
    Ok(Json(channel_response(access.channel)))
}

/// `PATCH /v1/channels/{id}`
pub async fn patch_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<PatchChannelRequest>,
) -> ApiResult<Json<ChannelResponse>> {
    let channel_id = ChannelId::from_uuid(id);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::ROOM_MANAGE)?;

    let name = body
        .name
        .as_deref()
        .map(validate::channel_name)
        .transpose()?;
    let topic = match body.topic.as_ref() {
        Some(Some(t)) => Some(Some(validate::topic(t)?)),
        Some(None) => Some(None),
        None => None,
    };
    if let Some(secs) = body.slow_mode_secs {
        let secs =
            u32::try_from(secs).map_err(|_| bad("slow_mode_secs", "Must not be negative."))?;
        validate::slow_mode_secs(secs)?;
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::channel::update_channel(
        &mut *tx,
        channel_id,
        name.as_deref(),
        topic.as_ref().map(|t| t.as_deref()),
        body.slow_mode_secs,
        body.position,
    )
    .await?;
    outbox::append(
        &mut tx,
        StreamKind::Channel,
        channel_id.into_uuid(),
        "channel.updated",
        serde_json::json!({ "channel_id": channel_id, "name": name }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    Ok(Json(channel_response(channel)))
}

/// `DELETE /v1/channels/{id}`
pub async fn delete_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(id);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::ROOM_MANAGE)?;

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let deleted = hearth_store::channel::delete_channel(&mut *tx, channel_id, now).await?;
    if deleted {
        outbox::append(
            &mut tx,
            StreamKind::Space,
            access.space()?.into_uuid(),
            "channel.deleted",
            serde_json::json!({ "channel_id": channel_id }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------------ posts

/// Reads and validates the required `Idempotency-Key` header.
///
/// Required, not optional (§10.1). A post is the one operation a client retries blind after a
/// network failure, and without a key the server cannot tell a retry from a second message —
/// so the cost of making it optional is duplicated posts, paid by users.
fn idempotency_key(headers: &HeaderMap) -> ApiResult<uuid::Uuid> {
    let raw = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| bad("Idempotency-Key", "This header is required to post."))?;
    raw.trim()
        .parse()
        .map_err(|_| bad("Idempotency-Key", "Must be a UUID."))
}

/// `POST /v1/channels/{id}/posts`
pub async fn create_post(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
    Json(body): Json<CreatePostRequest>,
) -> ApiResult<(StatusCode, Json<PostResponse>)> {
    let channel_id = ChannelId::from_uuid(id);
    let idem = idempotency_key(&headers)?;
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    // §12.5.1: posting in a thread is governed by CH_POST_THREAD on the parent room, not
    // CH_POST, so a room can be announcement-only at the top level while discussion
    // continues underneath it.
    let needed = if access.channel.kind == "thread" {
        Caps::CH_POST_THREAD
    } else {
        Caps::CH_POST
    };
    access::require(access.caps, needed)?;

    // §12.5.2 rule 2: a 1:1 chat with a block in either direction is read-only for both
    // sides. Checked here rather than in the resolver because a block is not a capability —
    // it is not granted, not inherited, and produces its own error code (§10.2) so a client
    // can say something truthful about why the composer is disabled.
    //
    // Rule 3: group chats are deliberately exempt. Enforcing a posting ban in a group would
    // let one participant silence another for everyone else in it, so a group block is a
    // client-side collapse and not a server-side refusal.
    if access.channel.kind == "chat"
        && hearth_store::channel::channel_members(&state.db, channel_id)
            .await?
            .len()
            == 2
        && hearth_store::block::chat_has_block(&state.db, channel_id).await?
    {
        return Err(ApiError::code(ErrorCode::Blocked));
    }

    let text = validate::post_body(&body.body)?;

    // A reply must point at a post in this same channel. Without the check, a reply could
    // reference a post in a room the author cannot see, and rendering the quote would
    // disclose its content (§12.6).
    if let Some(reply_to) = body.reply_to_id {
        let parent = hearth_store::post::find_post(&state.db, reply_to).await?;
        match parent {
            Some(p) if p.channel_id == channel_id && p.deleted_at.is_none() => {}
            _ => return Err(bad("reply_to_id", "That message isn't in this room.")),
        }
    }

    // Write-time mention extraction (§15 Phase 6). Parsed from the body rather than taken
    // from the client, so a client cannot claim a mention the text does not contain — which
    // would otherwise be a way to ping anyone in a space with no visible evidence.
    let mentions = hearth_domain::mention::extract(&text);
    if mentions.broadcast {
        // `@all` is the one mention that costs a capability, because it is the one that can
        // wake a whole space. A body containing it from someone without the capability is
        // refused outright rather than silently stripped: silently changing what someone
        // wrote is worse than telling them no.
        access::require(access.caps, Caps::CH_MENTION_BROADCAST)?;
    }
    if !mentions.roles.is_empty() {
        access::require(access.caps, Caps::CH_MENTION_ROLE)?;
    }

    // Phase 8. Checked before the transaction opens, so a caller without the capability is
    // refused without having written anything.
    let attachments = parse_attachments(&body)?;
    if !attachments.is_empty() {
        access::require(access.caps, Caps::CH_ATTACH)?;
    }

    let now = state.clock.now();
    let post_id = PostId::new();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let outcome = hearth_store::post::create_post(
        &mut tx,
        hearth_store::post::NewPost {
            id: post_id,
            channel_id,
            author_id: caller.account_id,
            body: &text,
            reply_to_id: body.reply_to_id,
            reply_pings: body.reply_pings.unwrap_or(true),
            idem_key: idem,
        },
        now,
    )
    .await?;

    match outcome {
        CreateOutcome::Created(post) => {
            // §12.5.1, membership path 2: posting in a thread follows it. Inside the same
            // transaction as the post, so a committed reply always leaves the author on the
            // participation list — a client that saw its own message appear and then missed
            // the notifications for the replies to it would be a bug nobody could reproduce.
            //
            // For a `'room'` thread this only routes notifications. For a `'members'` thread
            // the author must already have been a member to get this far, so the insert is a
            // no-op rather than a way in.
            if access.channel.kind == "thread" {
                hearth_store::channel::add_channel_member(
                    &mut *tx,
                    channel_id,
                    caller.account_id,
                    now,
                )
                .await?;
            }

            // Phase 8: the attachment rows commit with the post. A post whose body refers
            // to a file that is not there is a visible defect, and an attachment row
            // pointing at a rolled-back post is an orphan — one transaction rules out both.
            //
            // `attach` copies type, size and dimensions from the asset row and requires the
            // caller to be the uploader, so a client cannot attach someone else's asset or
            // describe its own as something it is not.
            if !attachments.is_empty() {
                hearth_store::asset::attach(&mut tx, post.id, caller.account_id, &attachments)
                    .await?;
            }

            // Write-time mention extraction (§15 Phase 6). Recorded in the same transaction
            // as the post, so `post_mention` can never describe a post that does not exist,
            // and a reader that sees the post can always see what it mentioned.
            hearth_store::notify::record_mentions(&mut tx, post.id, &mentions).await?;

            // The transactional outbox: the post and its event commit together or not at all.
            outbox::append(
                &mut tx,
                StreamKind::Channel,
                channel_id.into_uuid(),
                "post.created",
                serde_json::json!({
                    "channel_id": channel_id,
                    "post_id": post.id,
                    "seq": post.seq,
                    "author_id": caller.account_id,
                }),
                now,
            )
            .await?;
            tx.commit().await.map_err(hearth_store::StoreError::from)?;

            // Publishing happens after the commit and may fail: the `event` row is the
            // durable record and a client that missed this recovers by resuming (§13).
            //
            // On success the outbox watermark is advanced, so the worker's publisher does not
            // send this event a second time. Posting is the hot path and keeps its inline
            // publish for that reason; every other event kind reaches clients through the
            // worker, which is why it is the only kind with one.
            match state
                .bus
                .publish(hearth_bus::Envelope {
                    stream: hearth_bus::Stream {
                        kind: hearth_bus::StreamKind::Channel,
                        id: channel_id.into_uuid(),
                    },
                    seq: post.seq,
                    kind: "post.created".to_owned(),
                    payload: serde_json::json!({
                        "post_id": post.id,
                        "seq": post.seq,
                        "author_id": caller.account_id,
                    }),
                })
                .await
            {
                Ok(()) => {
                    // Advanced only when contiguous; see `mark_published_inline`. A failure
                    // here is not worth failing the request over — the worker would republish
                    // the event, which at-least-once already permits.
                    if let Err(err) = hearth_store::outbox::mark_published_inline(
                        &state.db,
                        hearth_store::outbox::StreamKind::Channel,
                        channel_id.into_uuid(),
                        post.seq,
                        now,
                    )
                    .await
                    {
                        tracing::warn!(error = %err, "could not advance the outbox watermark");
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "bus publish failed; the worker will retry");
                }
            }

            // Notification fan-out, deliberately after the commit: the author is waiting on
            // the post, not on everyone else's badge, and `notify_job`'s (post, account) key
            // makes a retry safe. A failure here is logged and does not fail the request —
            // rejecting a message that is already stored would be the worse outcome.
            if let Err(err) = crate::activity::fanout::fan_out(
                &state,
                post.id,
                &access.channel,
                access.space_id,
                Some(caller.account_id),
                &mentions,
            )
            .await
            {
                tracing::warn!(error = ?err, post_id = %post.id, "notification fan-out failed");
            }

            Ok((StatusCode::CREATED, Json(post.into())))
        }
        // Identical retry: 200, not 201, and no second event. Returning the original post is
        // what lets a client that never saw the first response reconcile its outbox (§13.4).
        CreateOutcome::Replayed(post) => {
            tx.rollback()
                .await
                .map_err(hearth_store::StoreError::from)?;
            Ok((StatusCode::OK, Json(post.into())))
        }
        CreateOutcome::Mismatch(post) => {
            tx.rollback()
                .await
                .map_err(hearth_store::StoreError::from)?;
            Err(ApiError::new(
                DomainError::new(ErrorCode::IdempotencyMismatch)
                    .with_detail("post_id", post.id.to_string())
                    .with_message("That key was already used for a different message."),
            ))
        }
    }
}

/// `GET /v1/channels/{id}/posts`
pub async fn list_posts(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Query(q): Query<PostsQuery>,
) -> ApiResult<Json<PostPage>> {
    let channel_id = ChannelId::from_uuid(id);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::CH_VIEW | Caps::CH_HISTORY)?;

    if q.before.is_some() && q.around.is_some() {
        return Err(bad("around", "Use before or around, not both."));
    }
    let limit = q.limit.unwrap_or(50);

    let page = match q.around {
        Some(around) => {
            hearth_store::post::page_around(&state.db, channel_id, around, limit).await?
        }
        None => hearth_store::post::page_before(&state.db, channel_id, q.before, limit).await?,
    };
    let mut posts: Vec<PostResponse> = page.posts.into_iter().map(Into::into).collect();
    // §12.6 rule 5: a quoted post the reader may not see renders as unavailable rather than
    // being omitted or, worse, inlined.
    access::attach_reply_previews(&state, caller.account_id, &mut posts).await?;
    access::attach_files(&state, &mut posts).await?;
    Ok(Json(PostPage {
        posts,
        next_before: page.next_before,
    }))
}

/// `PATCH /v1/posts/{id}`
///
/// Editing is always the author's own act. There is no "edit anyone's post" capability and
/// there will not be one: silently rewriting someone else's words is not moderation.
pub async fn patch_post(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<PatchPostRequest>,
) -> ApiResult<Json<PostResponse>> {
    let post_id = PostId::from_uuid(id);
    let post = hearth_store::post::find_post(&state.db, post_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let access = access::channel_access(&state, post.channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::CH_VIEW)?;

    if post.author_id != Some(caller.account_id) {
        // `not_found` would be wrong here: the caller can see the post, so hiding the reason
        // only confuses. The post's existence is not the secret; authorship is not a secret
        // either.
        return Err(ApiError::new(
            DomainError::new(ErrorCode::CapDenied)
                .with_message("You can only edit your own messages."),
        ));
    }
    if post.deleted_at.is_some() {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Gone).with_message("That message was deleted."),
        ));
    }
    access::require(access.caps, Caps::CH_POST_EDIT_OWN)?;

    let text = validate::post_body(&body.body)?;
    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let updated = hearth_store::post::edit_post(&mut *tx, post_id, &text, now)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Gone))?;
    outbox::append(
        &mut tx,
        StreamKind::Channel,
        post.channel_id.into_uuid(),
        "post.edited",
        serde_json::json!({ "post_id": post_id, "seq": updated.seq }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(Json(updated.into()))
}

/// `DELETE /v1/posts/{id}`
pub async fn delete_post(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let post_id = PostId::from_uuid(id);
    let post = hearth_store::post::find_post(&state.db, post_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let access = access::channel_access(&state, post.channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::CH_VIEW)?;

    let own = post.author_id == Some(caller.account_id);
    let needed = if own {
        Caps::CH_POST_DELETE_OWN
    } else {
        Caps::CH_POST_DELETE_ANY
    };
    access::require(access.caps, needed)?;

    if post.deleted_at.is_some() {
        // Already a tombstone. Idempotent rather than an error: a retried delete must not
        // report failure for something that is, in fact, deleted.
        return Ok(StatusCode::NO_CONTENT);
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let deleted =
        hearth_store::post::delete_post(&mut *tx, post_id, caller.account_id, now).await?;
    if let Some(deleted) = deleted {
        outbox::append(
            &mut tx,
            StreamKind::Channel,
            post.channel_id.into_uuid(),
            "post.deleted",
            serde_json::json!({ "post_id": post_id, "seq": deleted.seq, "by": caller.account_id }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reads the attachment list off a create-post request.
///
/// Positional names rather than a list of objects, because the wire shape stays a flat JSON
/// body that a form post can produce. A name longer than the list is not an error: the asset
/// id is a serviceable fallback label, and refusing the post over a display name would be a
/// worse outcome than an ugly one.
fn parse_attachments(
    body: &crate::spaces::dto::CreatePostRequest,
) -> ApiResult<Vec<hearth_store::asset::NewAttachment>> {
    const MAX_ATTACHMENTS: usize = 10;
    if body.attachment_ids.len() > MAX_ATTACHMENTS {
        return Err(ApiError::new(
            hearth_domain::DomainError::new(hearth_domain::ErrorCode::ValidationFailed)
                .with_detail("field", "attachment_ids")
                .with_message("Too many files on one post."),
        ));
    }
    let mut out = Vec::with_capacity(body.attachment_ids.len());
    for (index, raw) in body.attachment_ids.iter().enumerate() {
        let id: uuid::Uuid = raw.parse().map_err(|_| {
            ApiError::new(
                hearth_domain::DomainError::new(hearth_domain::ErrorCode::ValidationFailed)
                    .with_detail("field", "attachment_ids")
                    .with_message("That is not a valid asset id."),
            )
        })?;
        let filename = body
            .attachment_names
            .get(index)
            .filter(|n| !n.trim().is_empty() && n.chars().count() <= 200)
            .cloned()
            .unwrap_or_else(|| raw.clone());
        out.push(hearth_store::asset::NewAttachment {
            asset_id: hearth_domain::ids::AssetId::from_uuid(id),
            filename,
        });
    }
    Ok(out)
}
