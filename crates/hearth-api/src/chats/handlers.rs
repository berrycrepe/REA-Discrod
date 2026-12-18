//! Chat, thread and block handlers. RECON_SPEC.md §12.5, §12.5.1, §12.5.2.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use hearth_domain::caps::Caps;
use hearth_domain::ids::{AccountId, ChannelId, PostId};
use hearth_domain::{validate, DomainError, ErrorCode};

use super::dto::*;
use crate::access;
use crate::auth::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use hearth_store::outbox::{self, StreamKind};

fn bad(field: &str, message: &str) -> ApiError {
    ApiError::new(
        DomainError::new(ErrorCode::ValidationFailed)
            .with_detail("field", field)
            .with_message(message),
    )
}

fn parse_uuid(raw: &str, field: &str) -> ApiResult<uuid::Uuid> {
    raw.parse()
        .map_err(|_| bad(field, "That is not a valid id."))
}

/// The smallest and largest a chat may be (§12.5).
///
/// The lower bound matters more than the upper: a one-participant chat would be reachable by
/// nobody but its creator and indistinguishable from a leak.
const CHAT_MIN: usize = 2;
const CHAT_MAX: usize = 16;

// ------------------------------------------------------------------ chats

/// `POST /v1/chats`
///
/// Opening a 1:1 twice returns the same channel: `chat_key` dedupes on a digest of the sorted
/// participant ids. Group chats are **not** deduped — two groups with identical members are
/// two conversations, which is what people expect of a group and not of a 1:1.
pub async fn create_chat(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<CreateChatRequest>,
) -> ApiResult<(StatusCode, Json<ChatResponse>)> {
    let mut participants = vec![caller.account_id];
    for raw in &body.participant_ids {
        let id = AccountId::from_uuid(parse_uuid(raw, "participant_ids")?);
        if !participants.contains(&id) {
            participants.push(id);
        }
    }

    if participants.len() < CHAT_MIN {
        return Err(bad(
            "participant_ids",
            "A chat needs at least one other account.",
        ));
    }
    if participants.len() > CHAT_MAX {
        return Err(bad("participant_ids", "A chat holds at most 16 accounts."));
    }

    // Every participant must exist and be reachable. Checked before any write so a chat is
    // never half-created, and reported as one error for a missing account and a blocked one
    // alike — §12.5.2 rule 6 requires a block to be indistinguishable from a privacy setting.
    for other in participants.iter().skip(1) {
        // `find_account` already excludes deleted accounts. Deliberately *not* gated on
        // `can_sign_in`: that answers whether an account may authenticate, which is a
        // different question from whether it may be messaged — a locked account should still
        // receive the conversation it comes back to.
        let exists = hearth_store::identity::find_account(&state.db, *other)
            .await?
            .is_some();
        if !exists {
            return Err(ApiError::code(ErrorCode::Blocked));
        }
        // §12.5.2 rule 5: a block in either direction prevents a new 1:1. Applied to group
        // chats too — adding someone you have blocked to a group is the same reach.
        if hearth_store::block::blocked_between(&state.db, caller.account_id, *other).await? {
            return Err(ApiError::code(ErrorCode::Blocked));
        }
    }

    let now = state.clock.now();
    let id = ChannelId::new();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let (channel_id, created) =
        hearth_store::channel::create_chat(&mut tx, id, &participants, now).await?;

    if created {
        // Each participant's account stream, so every client learns of the chat without
        // having to poll /v1/me/chats. A chat has no space stream to announce it on.
        for account in &participants {
            outbox::append(
                &mut tx,
                StreamKind::Account,
                account.into_uuid(),
                "chat.created",
                serde_json::json!({ "channel_id": channel_id }),
                now,
            )
            .await?;
        }
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let members = hearth_store::channel::channel_members(&state.db, channel_id).await?;
    let channel = hearth_store::channel::find_channel(&state.db, channel_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;

    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(ChatResponse {
            id: channel_id.to_string(),
            kind: "chat",
            participant_ids: members.iter().map(ToString::to_string).collect(),
            seq_head: channel.seq_head,
            existing: !created,
        }),
    ))
}

/// `GET /v1/me/chats`
pub async fn list_my_chats(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Vec<ChatResponse>>> {
    let chats = hearth_store::channel::list_chats(&state.db, caller.account_id).await?;
    let mut out = Vec::with_capacity(chats.len());
    for chat in chats {
        let members = hearth_store::channel::channel_members(&state.db, chat.id).await?;
        // §12.5.2 rule 2: a blocked 1:1 is hidden from the blocker's list. Only the
        // blocker's — hiding it from the blocked account would be a disclosure, since they
        // would notice a conversation vanish.
        if members.len() == 2 {
            let other = members.iter().find(|m| **m != caller.account_id).copied();
            if let Some(other) = other {
                let i_blocked_them =
                    hearth_store::block::list_blocked(&state.db, caller.account_id)
                        .await?
                        .iter()
                        .any(|(id, _)| *id == other);
                if i_blocked_them {
                    continue;
                }
            }
        }
        out.push(ChatResponse {
            id: chat.id.to_string(),
            kind: "chat",
            participant_ids: members.iter().map(ToString::to_string).collect(),
            seq_head: chat.seq_head,
            existing: false,
        });
    }
    Ok(Json(out))
}

// ------------------------------------------------------------------ threads

fn parse_access(raw: Option<&str>) -> ApiResult<&str> {
    match raw {
        None => Ok("room"),
        Some(a @ ("room" | "members")) => Ok(a),
        Some(_) => Err(bad("access", "Use room or members.")),
    }
}

/// `POST /v1/posts/:pid/thread`
///
/// Idempotent by construction rather than by header: `ux_channel_root_post` allows one thread
/// per post, so a second call returns the first thread instead of racing to create another
/// and splitting the replies between them.
pub async fn create_thread(
    State(state): State<AppState>,
    caller: Caller,
    Path(pid): Path<uuid::Uuid>,
    Json(body): Json<CreateThreadRequest>,
) -> ApiResult<(StatusCode, Json<ThreadResponse>)> {
    let post_id = PostId::from_uuid(pid);
    let post = hearth_store::post::find_post(&state.db, post_id)
        .await?
        .filter(|p| p.deleted_at.is_none())
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // Resolve the parent channel first: if the caller cannot see it, the post does not exist
    // as far as they are concerned, and neither does any thread on it (§12.6).
    let parent = access::channel_access(&state, post.channel_id, caller.account_id).await?;
    if parent.channel.kind != "room" {
        // A thread hangs off a room. `tr_thread_parent_is_room` enforces it in the database
        // too; this is the error a client can act on.
        return Err(bad(
            "post_id",
            "Threads can only start from a room message.",
        ));
    }
    access::require(parent.caps, Caps::CH_THREAD_CREATE)?;

    let name = body
        .name
        .as_deref()
        .map(validate::channel_name)
        .transpose()?;
    let wanted = parse_access(body.access.as_deref())?;

    if let Some(existing) = hearth_store::channel::thread_for_post(&state.db, post_id).await? {
        let following =
            hearth_store::channel::is_channel_member(&state.db, existing.id, caller.account_id)
                .await?;
        return Ok((StatusCode::OK, Json(thread_dto(&existing, following, true))));
    }

    let space_id = parent.space()?;
    let now = state.clock.now();
    let id = ChannelId::new();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::channel::create_thread(
        &mut tx,
        hearth_store::channel::NewThread {
            id,
            parent_id: post.channel_id,
            space_id,
            root_post_id: post_id,
            name: name.as_deref(),
            access: wanted,
            creator: caller.account_id,
        },
        now,
    )
    .await?;
    // Announced on the PARENT room's stream, not the thread's: nobody is subscribed to a
    // thread that did not exist a moment ago. Clients that cannot see a `'members'` thread
    // filter it on receipt, the same way they filter the thread list.
    outbox::append(
        &mut tx,
        StreamKind::Channel,
        post.channel_id.into_uuid(),
        "thread.created",
        serde_json::json!({
            "channel_id": id,
            "parent_id": post.channel_id,
            "root_post_id": post_id,
            "access": wanted,
        }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let created = hearth_store::channel::find_channel(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
    Ok((StatusCode::CREATED, Json(thread_dto(&created, true, false))))
}

fn thread_dto(
    row: &hearth_store::channel::ChannelRow,
    following: bool,
    existing: bool,
) -> ThreadResponse {
    ThreadResponse {
        id: row.id.to_string(),
        parent_id: row.parent_id.map(|p| p.to_string()).unwrap_or_default(),
        root_post_id: row.root_post_id.map(|p| p.to_string()).unwrap_or_default(),
        name: row.name.clone(),
        access: row.thread_access.clone().unwrap_or_else(|| "room".into()),
        seq_head: row.seq_head,
        following,
        existing,
    }
}

/// `GET /v1/channels/:cid/threads`
///
/// §12.6 and §12.5.1: a `'members'` thread the caller has not joined is **absent**, not
/// refused. Resolved per thread through the ordinary access path rather than filtered by a
/// clever query, so this listing cannot drift from what a direct fetch would decide.
pub async fn list_threads(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<ThreadResponse>>> {
    let channel_id = ChannelId::from_uuid(cid);
    // Establishes parent visibility and non-disclosure in one step: a caller who cannot see
    // the room gets `not_found` for its thread list too.
    let parent = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(parent.caps, Caps::CH_VIEW)?;

    let threads = hearth_store::channel::list_threads(&state.db, channel_id).await?;
    let mut out = Vec::with_capacity(threads.len());
    for thread in threads {
        if access::channel_access(&state, thread.id, caller.account_id)
            .await
            .is_err()
        {
            continue;
        }
        let following =
            hearth_store::channel::is_channel_member(&state.db, thread.id, caller.account_id)
                .await?;
        out.push(thread_dto(&thread, following, false));
    }
    Ok(Json(out))
}

/// `PUT /v1/channels/:cid/membership` — §12.5.1's explicit-follow path.
pub async fn follow_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(cid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;

    // Self-follow reaches `'room'` threads only. For a `'members'` thread, membership *is*
    // access, so letting an account add itself would make the narrowing meaningless — which
    // is why §12.5.1 lists explicit addition by a member as the only inbound path there.
    // A caller already in a `'members'` thread resolves fine and gets a harmless no-op.
    match access.channel.kind.as_str() {
        "thread" => {
            if access.channel.thread_access.as_deref() == Some("members")
                && !hearth_store::channel::is_channel_member(
                    &state.db,
                    channel_id,
                    caller.account_id,
                )
                .await?
            {
                // Indistinguishable from a thread that does not exist, because a refusal
                // would confirm one does (§12.6).
                return Err(ApiError::new(
                    DomainError::new(ErrorCode::NotFound).redact_existence(),
                ));
            }
        }
        // A chat's member list is its access list; a room's is unused. Neither is something
        // an account may add itself to.
        _ => return Err(bad("channel_id", "You can only follow a thread.")),
    }

    hearth_store::channel::add_channel_member(
        &state.db,
        channel_id,
        caller.account_id,
        state.clock.now(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/channels/:cid/membership`
///
/// For a `'members'` thread this also removes access, which is intended: leaving is how you
/// get out. For a chat it is permanent for that participant and the chat persists for the
/// rest (§12.5).
pub async fn unfollow_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(cid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    if access.channel.kind == "room" {
        return Err(bad("channel_id", "Rooms have no membership to leave."));
    }
    hearth_store::channel::remove_channel_member(&state.db, channel_id, caller.account_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/channels/:cid/members/:aid` — §12.5.1's explicit-addition path.
pub async fn add_member(
    State(state): State<AppState>,
    caller: Caller,
    Path((cid, aid)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(cid);
    let target = AccountId::from_uuid(aid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;

    match access.channel.kind.as_str() {
        "thread" => {
            access::require(access.caps, Caps::CH_POST_THREAD)?;
            // The added account must be able to view the thread on its own account —
            // adding someone to a thread in a room they cannot see would make
            // `channel_member` an access-granting list, which §12.5.1 says it is not.
            if access::channel_access(&state, channel_id, target)
                .await
                .is_err()
                && access.channel.thread_access.as_deref() != Some("members")
            {
                return Err(bad("account_id", "That account can't see this thread."));
            }
        }
        "chat" => {
            let members = hearth_store::channel::channel_members(&state.db, channel_id).await?;
            if members.len() < 3 {
                // Growing a 1:1 into a group would break its `chat_key` dedupe: the digest
                // is over the original pair, so the chat would be reachable again as a
                // "new" 1:1 while also being a group. A new chat is the honest answer.
                return Err(bad(
                    "channel_id",
                    "Start a new group chat rather than adding to a one-to-one.",
                ));
            }
            if members.len() >= CHAT_MAX {
                return Err(bad("channel_id", "A chat holds at most 16 accounts."));
            }
            if hearth_store::block::blocked_between(&state.db, caller.account_id, target).await? {
                return Err(ApiError::code(ErrorCode::Blocked));
            }
        }
        _ => return Err(bad("channel_id", "Rooms have no member list to add to.")),
    }

    let now = state.clock.now();
    let added =
        hearth_store::channel::add_channel_member(&state.db, channel_id, target, now).await?;
    // 201 when the membership is new, 204 when it already existed. Adding someone twice is
    // not an error — a client retrying after a dropped response must not see a failure — but
    // the two outcomes are worth telling apart.
    Ok(if added {
        StatusCode::CREATED
    } else {
        StatusCode::NO_CONTENT
    })
}

// ------------------------------------------------------------------ blocks

/// `GET /v1/me/blocks`
pub async fn list_blocks(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Vec<BlockResponse>>> {
    let rows = hearth_store::block::list_blocked(&state.db, caller.account_id).await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, at)| BlockResponse {
                account_id: id.to_string(),
                created_at: at.to_rfc3339(),
            })
            .collect(),
    ))
}

/// `PUT /v1/me/blocks/:aid` — idempotent.
pub async fn block_account(
    State(state): State<AppState>,
    caller: Caller,
    Path(aid): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let target = AccountId::from_uuid(aid);
    if target == caller.account_id {
        return Err(bad("account_id", "You can't block yourself."));
    }
    // An unknown account is reported exactly as a successful block, so this endpoint cannot
    // be used to test whether an account id exists.
    if hearth_store::identity::find_account(&state.db, target)
        .await?
        .is_some()
    {
        hearth_store::block::block(&state.db, caller.account_id, target, state.clock.now()).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/me/blocks/:aid` — idempotent.
pub async fn unblock_account(
    State(state): State<AppState>,
    caller: Caller,
    Path(aid): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    hearth_store::block::unblock(&state.db, caller.account_id, AccountId::from_uuid(aid)).await?;
    Ok(StatusCode::NO_CONTENT)
}
