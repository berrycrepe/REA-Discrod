//! Invite handlers. RECON_SPEC.md §10.1, §8.5 bits 5 and 6.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use hearth_domain::caps::Caps;
use hearth_domain::ids::{ChannelId, SpaceId};
use hearth_domain::invite::{self, Usability};
use hearth_domain::{DomainError, ErrorCode};
use hearth_store::invite as invite_store;
use hearth_store::outbox::{self, StreamKind};

use super::dto::{AcceptResponse, CreateInviteRequest, InvitePreview, InviteResponse};
use crate::access;
use crate::auth::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The most invites one listing returns.
const LIST_LIMIT: i64 = 200;
/// The longest lifetime an invite may be given, in seconds (30 days).
///
/// A cap rather than a free-for-all: an invite is a bearer token, and "never expires" is
/// already available by omitting the field, so an explicit lifetime longer than a month is
/// more likely a unit mix-up than an intention.
const MAX_EXPIRY_SECONDS: i64 = 30 * 24 * 60 * 60;
/// The largest `max_uses` accepted.
const MAX_USES_CEILING: i32 = 1_000_000;

fn bad(field: &str, message: &str) -> ApiError {
    ApiError::new(
        DomainError::new(ErrorCode::ValidationFailed)
            .with_detail("field", field)
            .with_message(message),
    )
}

/// Canonicalizes a code from the path, or reports it as absent.
///
/// A malformed code is **`not_found`, not a validation error**. The code is the only secret an
/// invite has, so distinguishing "that is not a well-formed code" from "no such invite" would
/// let someone probe the code space more cheaply than by guessing whole codes.
fn code_from_path(raw: &str) -> ApiResult<String> {
    invite::normalize_code(raw).ok_or_else(|| ApiError::code(ErrorCode::NotFound))
}

fn invite_response(
    row: &invite_store::InviteRow,
    now: hearth_domain::clock::Timestamp,
) -> InviteResponse {
    InviteResponse {
        code: row.code.clone(),
        space_id: row.space_id.to_string(),
        channel_id: row.channel_id.map(|c| c.to_string()),
        by_account_id: row.by_account_id.to_string(),
        max_uses: row.max_uses,
        uses: row.uses,
        expires_at: row.expires_at.map(|t| t.to_rfc3339()),
        revoked_at: row.revoked_at.map(|t| t.to_rfc3339()),
        created_at: row.created_at.to_rfc3339(),
        state: invite::usability(&row.facts(), now).as_str().to_owned(),
    }
}

/// The error for an invite that exists but cannot be used.
///
/// `gone` with the reason named. Expired and exhausted both mean "ask for another"; revoked
/// means somebody took it away. Telling them apart gives nothing away, since holding the code
/// is already proof that somebody shared it, and collapsing them would make a revoked invite
/// indistinguishable from a server mistake.
fn unusable(reason: Usability) -> ApiError {
    let message = match reason {
        Usability::Revoked => "This invite was revoked.",
        Usability::Expired => "This invite has expired.",
        Usability::Exhausted => "This invite has been used up.",
        Usability::Usable => "This invite cannot be used.",
    };
    ApiError::new(
        DomainError::new(ErrorCode::Gone)
            .with_detail("reason", reason.as_str())
            .with_message(message),
    )
}

/// `POST /v1/spaces/{id}/invites`
pub async fn create_invite(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<CreateInviteRequest>,
) -> ApiResult<(StatusCode, Json<InviteResponse>)> {
    let space_id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, space_id, caller.account_id).await?;
    access::require(caps, Caps::INVITE_CREATE)?;

    if let Some(max) = body.max_uses {
        if !(1..=MAX_USES_CEILING).contains(&max) {
            return Err(bad("max_uses", "Use a limit between 1 and 1000000."));
        }
    }
    let now = state.clock.now();
    let expires_at = match body.expires_in_seconds {
        None => None,
        Some(s) if !(1..=MAX_EXPIRY_SECONDS).contains(&s) => {
            return Err(bad(
                "expires_in_seconds",
                "Use a lifetime between 1 second and 30 days, or omit it for no expiry.",
            ))
        }
        Some(s) => Some(now + chrono::Duration::seconds(s)),
    };

    // A channel the caller cannot see must not become a landing spot, and one from another
    // space must not be reachable at all: `channel_access` answers both, and reports
    // `not_found` for either, per §12.6.
    let channel_id = match &body.channel_id {
        None => None,
        Some(raw) => {
            let parsed: uuid::Uuid = raw
                .parse()
                .map_err(|_| bad("channel_id", "Not a channel id."))?;
            let channel_id = ChannelId::from_uuid(parsed);
            let acc = access::channel_access(&state, channel_id, caller.account_id).await?;
            if acc.channel.space_id != Some(space_id) {
                return Err(ApiError::code(ErrorCode::NotFound));
            }
            if acc.channel.kind != "room" {
                return Err(bad("channel_id", "Invites can only point at a room."));
            }
            access::require(acc.caps, Caps::CH_VIEW)?;
            Some(channel_id)
        }
    };

    // A collision is all but impossible at 50 bits, but a primary-key violation surfacing as
    // a 500 would be an undignified way to learn that.
    let mut last = None;
    for _ in 0..5 {
        let new = invite_store::NewInvite {
            code: invite::generate_code(),
            space_id,
            channel_id,
            by_account_id: caller.account_id,
            max_uses: body.max_uses,
            expires_at,
        };
        match invite_store::create_invite(&state.db, &new, now).await {
            Ok(row) => {
                hearth_store::role::record_audit(
                    &state.db,
                    hearth_store::role::NewAudit {
                        space_id,
                        actor_id: caller.account_id,
                        action: "invite.create",
                        target_kind: Some("invite"),
                        // The audit table keys targets by UUID and an invite is keyed by its
                        // code, so the code goes in the detail — **truncated**. A full code
                        // here would let anyone holding `AUDIT_VIEW` lift a live invite and
                        // share it without ever holding `INVITE_CREATE`.
                        target_id: None,
                        detail: Some(serde_json::json!({
                            "code_prefix": row.code.chars().take(4).collect::<String>(),
                            "max_uses": row.max_uses,
                            "expires_at": row.expires_at.map(|t| t.to_rfc3339()),
                            "channel_id": row.channel_id.map(|c| c.to_string()),
                        })),
                    },
                    now,
                )
                .await?;
                let response = invite_response(&row, now);
                return Ok((StatusCode::CREATED, Json(response)));
            }
            Err(hearth_store::StoreError::Conflict) => {
                last = Some(hearth_store::StoreError::Conflict)
            }
            Err(err) => return Err(err.into()),
        }
    }
    Err(last
        .map(ApiError::from)
        .unwrap_or_else(|| ApiError::code(ErrorCode::Internal)))
}

/// `GET /v1/spaces/{id}/invites`
pub async fn list_invites(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Vec<InviteResponse>>> {
    let space_id = SpaceId::from_uuid(id);
    let (caps, _) = access::space_caps(&state, space_id, caller.account_id).await?;

    // §8.5 bit 6: `INVITE_MANAGE` is what lets someone see *others'* invites. Holding only
    // `INVITE_CREATE` shows you your own, which is what you need to revoke or re-share them.
    let only_by = if caps.contains(Caps::INVITE_MANAGE) {
        None
    } else {
        access::require(caps, Caps::INVITE_CREATE)?;
        Some(caller.account_id)
    };

    let now = state.clock.now();
    let rows = invite_store::list_invites(&state.db, space_id, only_by, LIST_LIMIT).await?;
    Ok(Json(rows.iter().map(|r| invite_response(r, now)).collect()))
}

/// `GET /v1/invites/{code}` — unauthenticated.
///
/// Open by design (§10.1): the point of an invite link is that someone who does not yet have
/// an account can see what they are being invited to. [`InvitePreview`] is scoped to match.
pub async fn preview_invite(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> ApiResult<Json<InvitePreview>> {
    let code = code_from_path(&code)?;
    let facts = invite_store::preview_facts(&state.db, &code)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // An unusable invite still previews, rather than 404ing. Someone who followed a link
    // deserves to be told it expired instead of that it never existed, and the state is in
    // the body so a client can render that without a second request.
    let state_str = invite::usability(&facts.invite.facts(), state.clock.now())
        .as_str()
        .to_owned();
    Ok(Json(InvitePreview {
        code: facts.invite.code.clone(),
        space_id: facts.invite.space_id.to_string(),
        space_name: facts.space_name,
        space_icon_asset_id: facts.space_icon_asset_id.map(|a| a.to_string()),
        member_count: facts.member_count,
        channel_name: facts.channel_name,
        state: state_str,
        gate: facts.space_gate,
    }))
}

/// `POST /v1/invites/{code}/accept`
pub async fn accept_invite(
    State(state): State<AppState>,
    caller: Caller,
    Path(code): Path<String>,
) -> ApiResult<Json<AcceptResponse>> {
    let code = code_from_path(&code)?;
    let now = state.clock.now();

    // Read once outside the transaction to find the space, so the ban and membership checks
    // can run before any row is locked.
    let peek = invite_store::find_invite(&state.db, &code)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let space_id = peek.space_id;

    let facts = hearth_store::space::member_facts(&state.db, space_id, caller.account_id)
        .await?
        // The space is gone. Its invites go with it rather than outliving it.
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    // Checked before usability, so a banned account is told it is banned rather than being
    // sent to find a working invite that would also refuse them.
    if facts.is_banned {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Banned).with_message("You can't join this space."),
        ));
    }
    if facts.is_member {
        // Already in. Reported as success with `joined: false` and **no use counted**: a
        // second click on the same link must not burn a seat.
        return Ok(Json(AcceptResponse {
            space_id: space_id.to_string(),
            channel_id: peek.channel_id.map(|c| c.to_string()),
            joined: false,
        }));
    }

    let space = hearth_store::space::find_space(&state.db, space_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    // An invite satisfies `invite_only` — that is what it is for — but **not**
    // `verified_email`, which is a fact about the account rather than about reachability.
    // Letting a code bypass it would make the gate decorative.
    if space.gate == "verified_email" {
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

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;

    // Locked before deciding, so `max_uses` is exact under concurrent accepts. Re-read rather
    // than trusting `peek`: between that read and this lock, someone may have revoked it or
    // taken the last seat.
    let row = invite_store::lock_invite(&mut tx, &code)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let usability = invite::usability(&row.facts(), now);
    if !usability.is_usable() {
        return Err(unusable(usability));
    }

    let joined =
        hearth_store::space::join_space(&mut *tx, space_id, caller.account_id, now).await?;
    if !joined {
        // Someone else's concurrent accept for this same account got there first. Not an
        // error, and no use counted for the losing attempt.
        tx.rollback()
            .await
            .map_err(hearth_store::StoreError::from)?;
        return Ok(Json(AcceptResponse {
            space_id: space_id.to_string(),
            channel_id: row.channel_id.map(|c| c.to_string()),
            joined: false,
        }));
    }

    invite_store::record_use(&mut tx, &code).await?;
    outbox::append(
        &mut tx,
        StreamKind::Space,
        space_id.into_uuid(),
        "member.joined",
        serde_json::json!({
            "space_id": space_id,
            "account_id": caller.account_id,
            "via": "invite",
        }),
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(AcceptResponse {
        space_id: space_id.to_string(),
        channel_id: row.channel_id.map(|c| c.to_string()),
        joined: true,
    }))
}

/// `DELETE /v1/invites/{code}`
pub async fn revoke_invite(
    State(state): State<AppState>,
    caller: Caller,
    Path(code): Path<String>,
) -> ApiResult<StatusCode> {
    let code = code_from_path(&code)?;
    let row = invite_store::find_invite(&state.db, &code)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;

    let (caps, _) = access::space_caps(&state, row.space_id, caller.account_id).await?;
    // Your own invite needs only the capability that created it; someone else's needs
    // `INVITE_MANAGE` (§8.5 bit 6).
    if row.by_account_id == caller.account_id {
        access::require(caps, Caps::INVITE_CREATE)?;
    } else {
        access::require(caps, Caps::INVITE_MANAGE)?;
    }

    let now = state.clock.now();
    // `false` means it was already revoked. Answered as success either way: the caller asked
    // for it to be revoked and it is, and reporting a conflict would make a retried request
    // look like a failure.
    if invite_store::revoke_invite(&state.db, &code, now).await? {
        hearth_store::role::record_audit(
            &state.db,
            hearth_store::role::NewAudit {
                space_id: row.space_id,
                actor_id: caller.account_id,
                action: "invite.revoke",
                target_kind: Some("invite"),
                target_id: None,
                detail: Some(serde_json::json!({
                    "code_prefix": row.code.chars().take(4).collect::<String>(),
                    "by_account_id": row.by_account_id.to_string(),
                })),
            },
            now,
        )
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
