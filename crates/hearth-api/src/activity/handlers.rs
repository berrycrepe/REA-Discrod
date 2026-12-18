//! Marks, pins, cursors and notification preferences. RECON_SPEC.md §8.4, §8.5, §10.1.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use hearth_domain::caps::Caps;
use hearth_domain::ids::{ChannelId, PostId, SpaceId};
use hearth_domain::notify::{Level, Pref};
use hearth_domain::{cursor, marks, DomainError, ErrorCode};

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

/// Resolves the channel a post lives in, refusing to confirm the post exists when the channel
/// is invisible (§12.6 rule 2).
async fn post_access(
    state: &AppState,
    post_id: PostId,
    caller: &Caller,
) -> ApiResult<(hearth_store::post::PostRow, access::ChannelAccess)> {
    let post = hearth_store::post::find_post(&state.db, post_id)
        .await?
        .filter(|p| p.deleted_at.is_none())
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let access = access::channel_access(state, post.channel_id, caller.account_id).await?;
    Ok((post, access))
}

// ------------------------------------------------------------------ marks

/// `PUT /v1/posts/:pid/marks/:emoji`
///
/// The §8.5 add/join split: whether this costs `CH_MARK_ADD` or `CH_MARK_JOIN` depends on
/// whether the emoji is already on the post, read **inside** the transaction that inserts, so
/// two accounts adding the same new emoji concurrently cannot both be charged the cheaper one.
pub async fn add_mark(
    State(state): State<AppState>,
    caller: Caller,
    Path((pid, emoji)): Path<(uuid::Uuid, String)>,
) -> ApiResult<StatusCode> {
    let emoji = percent_decode(&emoji);
    let emoji = marks::validate(&emoji).map_err(ApiError::new)?.to_owned();
    let post_id = PostId::from_uuid(pid);
    let (post, access) = post_access(&state, post_id, &caller).await?;

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;

    let present = hearth_store::mark::emoji_present(&mut *tx, post_id, &emoji).await?;
    access::require(access.caps, marks::capability_for(present))?;

    let added =
        hearth_store::mark::add_mark(&mut *tx, post_id, caller.account_id, &emoji, now).await?;
    if added {
        outbox::append(
            &mut tx,
            StreamKind::Channel,
            post.channel_id.into_uuid(),
            "mark.added",
            serde_json::json!({
                "post_id": post_id, "account_id": caller.account_id, "emoji": emoji,
            }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(if added {
        StatusCode::CREATED
    } else {
        StatusCode::NO_CONTENT
    })
}

/// `DELETE /v1/posts/:pid/marks/:emoji`
///
/// Removing your own mark needs no capability. Revoking it would mean someone could be
/// permanently stuck having reacted, which is a worse failure than the one it prevents.
pub async fn remove_mark(
    State(state): State<AppState>,
    caller: Caller,
    Path((pid, emoji)): Path<(uuid::Uuid, String)>,
) -> ApiResult<StatusCode> {
    let emoji = percent_decode(&emoji);
    let post_id = PostId::from_uuid(pid);
    let (post, _access) = post_access(&state, post_id, &caller).await?;

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let removed =
        hearth_store::mark::remove_mark(&mut *tx, post_id, caller.account_id, &emoji).await?;
    if removed {
        outbox::append(
            &mut tx,
            StreamKind::Channel,
            post.channel_id.into_uuid(),
            "mark.removed",
            serde_json::json!({
                "post_id": post_id, "account_id": caller.account_id, "emoji": emoji,
            }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct AccountsQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

/// `GET /v1/posts/:pid/marks/:emoji/accounts`
pub async fn mark_accounts(
    State(state): State<AppState>,
    caller: Caller,
    Path((pid, emoji)): Path<(uuid::Uuid, String)>,
    Query(q): Query<AccountsQuery>,
) -> ApiResult<Json<MarkAccountsResponse>> {
    let emoji = percent_decode(&emoji);
    let post_id = PostId::from_uuid(pid);
    let (_post, access) = post_access(&state, post_id, &caller).await?;
    access::require(access.caps, Caps::CH_HISTORY)?;

    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let ids = hearth_store::mark::mark_accounts(&state.db, post_id, &emoji, limit).await?;
    Ok(Json(MarkAccountsResponse {
        emoji,
        account_ids: ids.iter().map(ToString::to_string).collect(),
    }))
}

/// `GET /v1/posts/:pid/marks`
pub async fn list_marks(
    State(state): State<AppState>,
    caller: Caller,
    Path(pid): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<MarkResponse>>> {
    let post_id = PostId::from_uuid(pid);
    let (_post, access) = post_access(&state, post_id, &caller).await?;
    access::require(access.caps, Caps::CH_HISTORY)?;
    let marks = hearth_store::mark::marks_for_post(&state.db, post_id, caller.account_id).await?;
    Ok(Json(
        marks
            .into_iter()
            .map(|m| MarkResponse {
                emoji: m.emoji,
                count: m.count,
                mine: m.mine,
            })
            .collect(),
    ))
}

/// Percent-decoding for the emoji path segment.
///
/// axum hands path segments already decoded, but a client that double-encodes an emoji (which
/// several HTTP libraries do by default for non-ASCII) would otherwise store a literal `%F0`.
/// Decoding again is safe because a validated mark can contain no `%`.
fn percent_decode(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

// ------------------------------------------------------------------ pins

/// `POST /v1/channels/:cid/pins/:pid`
pub async fn add_pin(
    State(state): State<AppState>,
    caller: Caller,
    Path((cid, pid)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(cid);
    let post_id = PostId::from_uuid(pid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::CH_PIN)?;

    // The post must live in this channel. Without the check, a pin row could point a visible
    // channel's pin list at a post in one the reader cannot see.
    let post = hearth_store::post::find_post(&state.db, post_id)
        .await?
        .filter(|p| p.deleted_at.is_none() && p.channel_id == channel_id)
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let added =
        hearth_store::mark::add_pin(&mut *tx, channel_id, post.id, caller.account_id, now).await?;
    if added {
        outbox::append(
            &mut tx,
            StreamKind::Channel,
            channel_id.into_uuid(),
            "pin.added",
            serde_json::json!({ "post_id": post_id, "by_account_id": caller.account_id }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(if added {
        StatusCode::CREATED
    } else {
        StatusCode::NO_CONTENT
    })
}

/// `DELETE /v1/channels/:cid/pins/:pid`
pub async fn remove_pin(
    State(state): State<AppState>,
    caller: Caller,
    Path((cid, pid)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(cid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::CH_PIN)?;

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let removed =
        hearth_store::mark::remove_pin(&mut *tx, channel_id, PostId::from_uuid(pid)).await?;
    if removed {
        outbox::append(
            &mut tx,
            StreamKind::Channel,
            channel_id.into_uuid(),
            "pin.removed",
            serde_json::json!({ "post_id": pid }),
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/channels/:cid/pins`
pub async fn list_pins(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<PinResponse>>> {
    let channel_id = ChannelId::from_uuid(cid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    access::require(access.caps, Caps::CH_HISTORY)?;
    let pins = hearth_store::mark::pins_for_channel(&state.db, channel_id).await?;
    Ok(Json(
        pins.into_iter()
            .map(|p| PinResponse {
                post_id: p.post_id.to_string(),
                by_account_id: p.by_account_id.to_string(),
                created_at: p.created_at.to_rfc3339(),
            })
            .collect(),
    ))
}

// ------------------------------------------------------------------ cursors

/// `PUT /v1/channels/:cid/cursor`
pub async fn put_cursor(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
    Json(body): Json<CursorRequest>,
) -> ApiResult<Json<CursorResponse>> {
    let channel_id = ChannelId::from_uuid(cid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    let seq_head = access.channel.seq_head;
    let wanted = cursor::clamp(body.read_seq, seq_head);

    let row = hearth_store::notify::advance_cursor(
        &state.db,
        caller.account_id,
        channel_id,
        wanted,
        seq_head,
        state.clock.now(),
    )
    .await?;

    // Announced on the account's own stream so a second device for the same account converges
    // without polling — the Phase 6 criterion about two signed-in devices.
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    outbox::append(
        &mut tx,
        StreamKind::Account,
        caller.account_id.into_uuid(),
        "cursor.moved",
        serde_json::json!({
            "channel_id": channel_id,
            "read_seq": row.read_seq,
            "mention_count": row.mention_count,
        }),
        state.clock.now(),
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(CursorResponse {
        channel_id: channel_id.to_string(),
        read_seq: row.read_seq,
        mention_count: row.mention_count,
        seq_head,
        unread: cursor::is_unread(seq_head, row.read_seq),
    }))
}

/// `GET /v1/me/cursors`
///
/// §12.6 rule 8: a cursor for a channel the caller can no longer see is **omitted**. The row
/// is left in place rather than deleted — access can come back, and losing someone's read
/// position because a role changed for an afternoon would be worse than a stale row.
pub async fn list_cursors(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Vec<CursorResponse>>> {
    let rows = hearth_store::notify::cursors_for(&state.db, caller.account_id).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(access) = access::channel_access(&state, row.channel_id, caller.account_id).await
        else {
            continue;
        };
        out.push(CursorResponse {
            channel_id: row.channel_id.to_string(),
            read_seq: row.read_seq,
            mention_count: row.mention_count,
            seq_head: access.channel.seq_head,
            unread: cursor::is_unread(access.channel.seq_head, row.read_seq),
        });
    }
    Ok(Json(out))
}

// ------------------------------------------------------------------ preferences

fn parse_pref(body: &PrefRequest) -> ApiResult<Pref> {
    let level = match body.level.as_deref() {
        None => None,
        Some(raw) => {
            Some(Level::parse(raw).ok_or_else(|| bad("level", "Use all, mentions or none."))?)
        }
    };
    let muted_until = match &body.muted_until {
        None | Some(None) => None,
        Some(Some(raw)) => Some(
            chrono::DateTime::parse_from_rfc3339(raw)
                .map_err(|_| bad("muted_until", "Use an RFC 3339 timestamp."))?
                .with_timezone(&chrono::Utc),
        ),
    };
    Ok(Pref {
        level,
        suppress_broadcast: body.suppress_broadcast,
        suppress_roles: body.suppress_roles,
        muted_until,
    })
}

/// `PUT /v1/me/notify` — the global scope.
pub async fn put_global_pref(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<PrefRequest>,
) -> ApiResult<StatusCode> {
    let pref = parse_pref(&body)?;
    hearth_store::notify::put_pref(&state.db, caller.account_id, "global", None, &pref).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /v1/spaces/:id/notify`
pub async fn put_space_pref(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<PrefRequest>,
) -> ApiResult<StatusCode> {
    let space_id = SpaceId::from_uuid(id);
    // Membership is the bar, and `space_caps` refuses a non-member — so this cannot be used
    // to probe which space ids exist.
    access::space_caps(&state, space_id, caller.account_id).await?;
    let pref = parse_pref(&body)?;
    hearth_store::notify::put_pref(&state.db, caller.account_id, "space", Some(id), &pref).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /v1/channels/:cid/notify`
pub async fn put_channel_pref(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
    Json(body): Json<PrefRequest>,
) -> ApiResult<StatusCode> {
    let channel_id = ChannelId::from_uuid(cid);
    access::channel_access(&state, channel_id, caller.account_id).await?;
    let pref = parse_pref(&body)?;
    hearth_store::notify::put_pref(&state.db, caller.account_id, "channel", Some(cid), &pref)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/me/notify`
pub async fn list_prefs(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Vec<PrefResponse>>> {
    let rows = hearth_store::notify::prefs_for_account(&state.db, caller.account_id).await?;
    Ok(Json(
        rows.into_iter()
            .map(|(kind, id, p)| PrefResponse {
                scope_kind: kind,
                scope_id: id.map(|i| i.to_string()),
                level: p.level.map(|l| l.as_str().to_owned()),
                suppress_broadcast: p.suppress_broadcast,
                suppress_roles: p.suppress_roles,
                muted_until: p.muted_until.map(|t| t.to_rfc3339()),
            })
            .collect(),
    ))
}

/// `GET /v1/channels/:cid/notify` — what is actually in force, and where it came from.
pub async fn resolved_pref(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<uuid::Uuid>,
) -> ApiResult<Json<ResolvedPrefResponse>> {
    let channel_id = ChannelId::from_uuid(cid);
    let access = access::channel_access(&state, channel_id, caller.account_id).await?;
    let resolved = crate::activity::fanout::resolved_for(
        &state,
        caller.account_id,
        access.space_id,
        channel_id,
        &access.channel.kind,
    )
    .await?;

    let prefs = hearth_store::notify::prefs_for_channel(
        &state.db,
        caller.account_id,
        access.space_id,
        channel_id,
    )
    .await?;
    let from = ["global", "space", "channel"]
        .iter()
        .zip(prefs.iter())
        .filter(|(_, p)| p.is_some())
        .map(|(name, _)| (*name).to_owned())
        .collect();

    Ok(Json(ResolvedPrefResponse {
        level: resolved.level.as_str().to_owned(),
        suppress_broadcast: resolved.suppress_broadcast,
        suppress_roles: resolved.suppress_roles,
        muted_until: resolved.muted_until.map(|t| t.to_rfc3339()),
        muted_now: resolved.is_muted(state.clock.now()),
        from,
    }))
}
