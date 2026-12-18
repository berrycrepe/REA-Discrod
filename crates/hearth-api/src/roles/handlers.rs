//! Role, grant, effective-capability and audit handlers. RECON_SPEC.md §12.3, §12.4, §12.6.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use hearth_domain::caps::Caps;
use hearth_domain::ids::{AccountId, ChannelId, RoleId, ShelfId, SpaceId};
use hearth_domain::rank;
use hearth_domain::{validate, DomainError, ErrorCode};
use hearth_store::role::{self as role_store, SubjectKind};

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

/// Parses an id from a path or body, reporting a bad one as validation rather than 404.
fn parse_uuid(raw: &str, field: &str) -> ApiResult<uuid::Uuid> {
    raw.parse()
        .map_err(|_| bad(field, "That is not a valid id."))
}

/// A role fetched and confirmed to belong to `space_id`.
///
/// The space check is the non-disclosure one: without it, a manager in space A could probe
/// for the existence of a role id in space B by the difference between 404 and 403.
async fn role_in_space(
    state: &AppState,
    space_id: SpaceId,
    role_id: RoleId,
) -> ApiResult<role_store::RoleRow> {
    let role = role_store::find_role(&state.db, role_id)
        .await?
        .filter(|r| r.space_id == space_id)
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    Ok(role)
}

// ------------------------------------------------------------------ roles

/// `GET /v1/spaces/:id/roles`
///
/// Any member may read the role list: role names and colours are rendered next to every
/// member in the space, so they are not secret and pretending otherwise would break the UI
/// without protecting anything.
pub async fn list_roles(
    State(state): State<AppState>,
    caller: Caller,
    Path(space): Path<String>,
) -> ApiResult<Json<Vec<RoleResponse>>> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let _ = access::space_caps(&state, space_id, caller.account_id).await?;
    let roles = role_store::list_roles(&state.db, space_id).await?;
    Ok(Json(roles.into_iter().map(Into::into).collect()))
}

/// `POST /v1/spaces/:id/roles`
pub async fn create_role(
    State(state): State<AppState>,
    caller: Caller,
    Path(space): Path<String>,
    Json(body): Json<CreateRoleRequest>,
) -> ApiResult<(StatusCode, Json<RoleResponse>)> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let name = validate::role_name(&body.name)?;
    let caps = parse_caps(&body.caps).map_err(ApiError::new)?;

    let (actor_caps, is_owner) = access::space_caps(&state, space_id, caller.account_id).await?;
    let actor_rank = role_store::rank_of(&state.db, space_id, caller.account_id).await?;

    // A new role lands at the bottom, below the creator, so no rank comparison applies.
    rank::may_create_role(actor_caps, caps).map_err(ApiError::new)?;
    let _ = (is_owner, actor_rank);

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let role = role_store::create_role(&mut tx, space_id, &name, body.color, caps).await?;
    role_store::record_audit(
        &mut *tx,
        role_store::NewAudit {
            space_id,
            actor_id: caller.account_id,
            action: "role.create",
            target_kind: Some("role"),
            target_id: Some(*role.id.as_uuid()),
            detail: Some(serde_json::json!({ "name": role.name, "caps": cap_names(caps) })),
        },
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok((StatusCode::CREATED, Json(role.into())))
}

/// `PATCH /v1/spaces/:id/roles/:rid`
pub async fn patch_role(
    State(state): State<AppState>,
    caller: Caller,
    Path((space, rid)): Path<(String, String)>,
    Json(body): Json<PatchRoleRequest>,
) -> ApiResult<Json<RoleResponse>> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let role_id = RoleId::from_uuid(parse_uuid(&rid, "role_id")?);
    let role = role_in_space(&state, space_id, role_id).await?;

    let name = body.name.as_deref().map(validate::role_name).transpose()?;
    let caps = body
        .caps
        .as_deref()
        .map(parse_caps)
        .transpose()
        .map_err(ApiError::new)?;

    let (actor_caps, _) = access::space_caps(&state, space_id, caller.account_id).await?;
    let actor_rank = role_store::rank_of(&state.db, space_id, caller.account_id).await?;

    // Only what is being *added* is checked for escalation. Removing a capability the actor
    // does not hold is always allowed: taking power away is not escalation.
    let adding = caps.map_or(Caps::NONE, |c| c - role.caps);
    rank::may_edit_role(actor_rank, actor_caps, role.rank, adding).map_err(ApiError::new)?;

    if role.managed {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Conflict)
                .with_message("That role is managed by an integration and cannot be edited."),
        ));
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let updated = role_store::update_role(
        &mut *tx,
        role_id,
        name.as_deref(),
        body.color,
        caps,
        body.mentionable,
    )
    .await?;
    role_store::record_audit(
        &mut *tx,
        role_store::NewAudit {
            space_id,
            actor_id: caller.account_id,
            action: "role.update",
            target_kind: Some("role"),
            target_id: Some(*role_id.as_uuid()),
            detail: Some(serde_json::json!({
                "caps_before": cap_names(role.caps),
                "caps_after": cap_names(updated.caps),
            })),
        },
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(updated.into()))
}

/// `DELETE /v1/spaces/:id/roles/:rid`
pub async fn delete_role(
    State(state): State<AppState>,
    caller: Caller,
    Path((space, rid)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let role_id = RoleId::from_uuid(parse_uuid(&rid, "role_id")?);
    let role = role_in_space(&state, space_id, role_id).await?;

    if role.is_base {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Conflict)
                .with_message("The base role cannot be deleted; edit its capabilities instead."),
        ));
    }

    let (actor_caps, _) = access::space_caps(&state, space_id, caller.account_id).await?;
    let actor_rank = role_store::rank_of(&state.db, space_id, caller.account_id).await?;
    rank::may_edit_role(actor_rank, actor_caps, role.rank, Caps::NONE).map_err(ApiError::new)?;

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    role_store::delete_role(&mut *tx, role_id).await?;
    role_store::record_audit(
        &mut *tx,
        role_store::NewAudit {
            space_id,
            actor_id: caller.account_id,
            action: "role.delete",
            target_kind: Some("role"),
            target_id: Some(*role_id.as_uuid()),
            detail: Some(serde_json::json!({ "name": role.name })),
        },
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /v1/spaces/:id/roles/order`
///
/// Takes the whole order rather than a move instruction. A partial reorder cannot be
/// validated against §12.4 without reconstructing the final state anyway, and an endpoint
/// that accepts "move role X above role Y" has to answer what happens when Y moved first.
pub async fn reorder_roles(
    State(state): State<AppState>,
    caller: Caller,
    Path(space): Path<String>,
    Json(body): Json<ReorderRequest>,
) -> ApiResult<Json<Vec<RoleResponse>>> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let (actor_caps, is_owner) = access::space_caps(&state, space_id, caller.account_id).await?;
    let actor_rank = role_store::rank_of(&state.db, space_id, caller.account_id).await?;

    let existing = role_store::list_roles(&state.db, space_id).await?;
    let mut expected: Vec<RoleId> = existing
        .iter()
        .filter(|r| !r.is_base)
        .map(|r| r.id)
        .collect();
    expected.sort_unstable_by_key(|id| *id.as_uuid());

    let mut ordered = Vec::with_capacity(body.order.len());
    for raw in &body.order {
        ordered.push(RoleId::from_uuid(parse_uuid(raw, "order")?));
    }
    let mut given = ordered.clone();
    given.sort_unstable_by_key(|id| *id.as_uuid());
    given.dedup_by_key(|id| *id.as_uuid());
    if given != expected {
        return Err(bad(
            "order",
            "List every non-base role in the space exactly once, lowest rank first.",
        ));
    }

    // The new rank of each role is its position, and no role may land at or above the
    // actor's own standing. Checking the highest target rank is sufficient: ranks ascend
    // with position, so if the top one is permissible every other one is.
    if !is_owner {
        let top = i32::try_from(ordered.len()).unwrap_or(i32::MAX);
        rank::may_reorder_to(actor_rank, actor_caps, top).map_err(ApiError::new)?;
        // Moving a role the actor does not outrank is equally forbidden, wherever it lands.
        for role in existing.iter().filter(|r| !r.is_base) {
            let moved = ordered
                .iter()
                .position(|id| *id == role.id)
                .map_or(role.rank, |p| i32::try_from(p + 1).unwrap_or(i32::MAX));
            if moved != role.rank && !actor_rank.outranks_role(role.rank) {
                return Err(ApiError::new(
                    DomainError::new(ErrorCode::RankTooLow)
                        .with_detail("blocked_by", "role")
                        .with_message("That role is at or above your own."),
                ));
            }
        }
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    role_store::reorder_roles(&mut tx, space_id, &ordered).await?;
    role_store::record_audit(
        &mut *tx,
        role_store::NewAudit {
            space_id,
            actor_id: caller.account_id,
            action: "role.reorder",
            target_kind: Some("space"),
            target_id: Some(*space_id.as_uuid()),
            detail: Some(serde_json::json!({ "order": body.order })),
        },
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let roles = role_store::list_roles(&state.db, space_id).await?;
    Ok(Json(roles.into_iter().map(Into::into).collect()))
}

// ------------------------------------------------------------------ assignment

/// `PUT /v1/spaces/:id/members/:aid/roles`
///
/// Takes the member's whole role set and computes the difference, so the capability and rank
/// checks run per role actually changing. A request that leaves the set unchanged is
/// permitted even for an actor who could not grant those roles: it does nothing.
pub async fn set_member_roles(
    State(state): State<AppState>,
    caller: Caller,
    Path((space, aid)): Path<(String, String)>,
    Json(body): Json<SetMemberRolesRequest>,
) -> ApiResult<Json<Vec<RoleResponse>>> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let target = AccountId::from_uuid(parse_uuid(&aid, "account_id")?);

    let (actor_caps, _) = access::space_caps(&state, space_id, caller.account_id).await?;
    // The target must be a member, and `space_caps` is how that is established without
    // disclosing anything: a non-member is reported as a missing space, not a missing member.
    let _ = access::space_caps(&state, space_id, target).await?;

    let actor_rank = role_store::rank_of(&state.db, space_id, caller.account_id).await?;
    let target_rank = role_store::rank_of(&state.db, space_id, target).await?;

    let all = role_store::list_roles(&state.db, space_id).await?;
    let mut wanted = Vec::with_capacity(body.roles.len());
    for raw in &body.roles {
        let id = RoleId::from_uuid(parse_uuid(raw, "roles")?);
        let role = all
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
        if role.is_base {
            return Err(bad(
                "roles",
                "The base role is held implicitly and cannot be assigned.",
            ));
        }
        wanted.push(role.clone());
    }

    let held = role_store::roles_of(&state.db, space_id, target).await?;
    let adding: Vec<&role_store::RoleRow> = wanted
        .iter()
        .filter(|r| !held.iter().any(|h| h.id == r.id))
        .collect();
    let removing: Vec<&role_store::RoleRow> = held
        .iter()
        .filter(|h| !wanted.iter().any(|r| r.id == h.id) && !h.is_base)
        .collect();

    for role in adding.iter().chain(removing.iter()) {
        rank::may_change_member_role(actor_rank, actor_caps, role.rank, target_rank)
            .map_err(ApiError::new)?;
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    for role in &adding {
        role_store::assign_role(&mut *tx, space_id, target, role.id).await?;
    }
    for role in &removing {
        role_store::remove_role(&mut *tx, space_id, target, role.id).await?;
    }
    if !adding.is_empty() || !removing.is_empty() {
        role_store::record_audit(
            &mut *tx,
            role_store::NewAudit {
                space_id,
                actor_id: caller.account_id,
                action: "member.roles",
                target_kind: Some("account"),
                target_id: Some(*target.as_uuid()),
                detail: Some(serde_json::json!({
                    "added":   adding.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
                    "removed": removing.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
                })),
            },
            now,
        )
        .await?;
    }
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let roles = role_store::roles_of(&state.db, space_id, target).await?;
    Ok(Json(roles.into_iter().map(Into::into).collect()))
}

// ------------------------------------------------------------------ grants

fn parse_subject_kind(raw: &str) -> ApiResult<SubjectKind> {
    match raw {
        "role" => Ok(SubjectKind::Role),
        "account" => Ok(SubjectKind::Account),
        _ => Err(bad("subject_kind", "Use role or account.")),
    }
}

fn grant_to_dto(g: hearth_store::role::StoredGrant) -> GrantResponse {
    GrantResponse {
        subject_kind: match g.subject_kind {
            SubjectKind::Role => "role".into(),
            SubjectKind::Account => "account".into(),
        },
        subject_id: g.subject_id.to_string(),
        allow: cap_names(g.allow),
        deny: cap_names(g.deny),
    }
}

/// Shared validation for both grant scopes.
///
/// `allow` and `deny` must be disjoint — `ck_grant_disjoint` enforces it in the database, but
/// a constraint violation surfaces as an opaque 500, and this is a plain input mistake.
fn parse_grant(body: &PutGrantRequest) -> ApiResult<(SubjectKind, uuid::Uuid, Caps, Caps)> {
    let kind = parse_subject_kind(&body.subject_kind)?;
    let subject_id = parse_uuid(&body.subject_id, "subject_id")?;
    let allow = parse_caps(&body.allow).map_err(ApiError::new)?;
    let deny = parse_caps(&body.deny).map_err(ApiError::new)?;
    if allow.intersects(deny) {
        return Err(bad(
            "deny",
            "A capability cannot be both allowed and denied in one grant.",
        ));
    }
    // A grant can only speak about capabilities that mean something in a channel. Letting
    // SPACE_EDIT be denied per room would store a rule that the resolver cannot honour,
    // because space capabilities are not re-resolved per channel.
    let out_of_scope = (allow | deny) - Caps::CHANNEL_SCOPED;
    if !out_of_scope.is_empty() {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::ValidationFailed)
                .with_detail("field", "allow")
                .with_detail(
                    "not_channel_scoped",
                    out_of_scope.first_name().unwrap_or("unknown"),
                )
                .with_message("That capability cannot be granted per channel."),
        ));
    }
    Ok((kind, subject_id, allow, deny))
}

/// Checks that a grant's subject exists in this space, so a grant cannot be written against
/// a role from another space or an account that is not a member.
async fn check_subject(
    state: &AppState,
    space_id: SpaceId,
    kind: SubjectKind,
    subject_id: uuid::Uuid,
) -> ApiResult<()> {
    match kind {
        SubjectKind::Role => {
            role_in_space(state, space_id, RoleId::from_uuid(subject_id)).await?;
        }
        SubjectKind::Account => {
            access::space_caps(state, space_id, AccountId::from_uuid(subject_id)).await?;
        }
    }
    Ok(())
}

/// `PUT /v1/channels/:cid/grants`
pub async fn put_channel_grant(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<String>,
    Json(body): Json<PutGrantRequest>,
) -> ApiResult<Json<Vec<GrantResponse>>> {
    let channel_id = ChannelId::from_uuid(parse_uuid(&cid, "channel_id")?);
    // The admin path: an admin locked out of a room by its own grant must still be able to
    // repair it (§12.3 Divergence 1). GRANT_MANAGE is required immediately, which is what
    // keeps the ungated lookup from disclosing anything.
    let acc = access::channel_admin_access(&state, channel_id, caller.account_id).await?;
    access::require(acc.caps, Caps::GRANT_MANAGE)?;

    let (kind, subject_id, allow, deny) = parse_grant(&body)?;
    let space_id = acc.space()?;
    check_subject(&state, space_id, kind, subject_id).await?;

    // §12.4's escalation rule applies here too: a grant is a capability grant. Without this,
    // GRANT_MANAGE alone would let its holder allow themselves anything in any room.
    let escalating = allow - acc.caps;
    if !escalating.is_empty() {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::RankTooLow)
                .with_detail("escalates", escalating.first_name().unwrap_or("unknown"))
                .with_message("You cannot grant a capability you do not hold here."),
        ));
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    role_store::put_channel_grant(&mut *tx, channel_id, kind, subject_id, allow, deny).await?;
    role_store::record_audit(
        &mut *tx,
        role_store::NewAudit {
            space_id,
            actor_id: caller.account_id,
            action: "grant.channel",
            target_kind: Some("channel"),
            target_id: Some(*channel_id.as_uuid()),
            detail: Some(serde_json::json!({
                "subject_kind": body.subject_kind,
                "subject_id": body.subject_id,
                "allow": cap_names(allow),
                "deny": cap_names(deny),
            })),
        },
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let grants = role_store::list_channel_grants(&state.db, channel_id).await?;
    Ok(Json(grants.into_iter().map(grant_to_dto).collect()))
}

/// `GET /v1/channels/:cid/grants`
pub async fn list_channel_grants(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<String>,
) -> ApiResult<Json<Vec<GrantResponse>>> {
    let channel_id = ChannelId::from_uuid(parse_uuid(&cid, "channel_id")?);
    let acc = access::channel_admin_access(&state, channel_id, caller.account_id).await?;
    access::require(acc.caps, Caps::GRANT_MANAGE)?;
    let grants = role_store::list_channel_grants(&state.db, channel_id).await?;
    Ok(Json(grants.into_iter().map(grant_to_dto).collect()))
}

/// Resolves a shelf and the caller's standing in its space.
///
/// A shelf has no capabilities of its own, so the check is made against the space. That is
/// weaker than the per-room check a channel grant gets — someone with `GRANT_MANAGE` at the
/// space level can edit a shelf whose rooms they cannot all see — and it is the honest
/// consequence of putting grants on a container: there is no "the shelf's own permissions"
/// to check against. The escalation rule below is what keeps it from being a hole.
async fn shelf_scope(
    state: &AppState,
    shelf_id: ShelfId,
    actor: AccountId,
) -> ApiResult<(SpaceId, Caps)> {
    let space_id = hearth_store::space::shelf_space(&state.db, shelf_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let (caps, _) = access::space_caps(state, space_id, actor).await?;
    crate::access::require(caps, Caps::GRANT_MANAGE)?;
    Ok((space_id, caps))
}

/// `PUT /v1/shelves/:sid/grants` (§16 Q9)
pub async fn put_shelf_grant(
    State(state): State<AppState>,
    caller: Caller,
    Path(sid): Path<String>,
    Json(body): Json<PutGrantRequest>,
) -> ApiResult<Json<Vec<GrantResponse>>> {
    let shelf_id = ShelfId::from_uuid(parse_uuid(&sid, "shelf_id")?);
    let (space_id, actor_caps) = shelf_scope(&state, shelf_id, caller.account_id).await?;

    let (kind, subject_id, allow, deny) = parse_grant(&body)?;
    check_subject(&state, space_id, kind, subject_id).await?;

    let escalating = allow - actor_caps;
    if !escalating.is_empty() {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::RankTooLow)
                .with_detail("escalates", escalating.first_name().unwrap_or("unknown"))
                .with_message("You cannot grant a capability you do not hold."),
        ));
    }

    let now = state.clock.now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    role_store::put_shelf_grant(&mut *tx, shelf_id, kind, subject_id, allow, deny).await?;
    role_store::record_audit(
        &mut *tx,
        role_store::NewAudit {
            space_id,
            actor_id: caller.account_id,
            action: "grant.shelf",
            target_kind: Some("shelf"),
            target_id: Some(*shelf_id.as_uuid()),
            detail: Some(serde_json::json!({
                "subject_kind": body.subject_kind,
                "subject_id": body.subject_id,
                "allow": cap_names(allow),
                "deny": cap_names(deny),
            })),
        },
        now,
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    let grants = role_store::list_shelf_grants(&state.db, shelf_id).await?;
    Ok(Json(grants.into_iter().map(grant_to_dto).collect()))
}

/// `GET /v1/shelves/:sid/grants`
pub async fn list_shelf_grants(
    State(state): State<AppState>,
    caller: Caller,
    Path(sid): Path<String>,
) -> ApiResult<Json<Vec<GrantResponse>>> {
    let shelf_id = ShelfId::from_uuid(parse_uuid(&sid, "shelf_id")?);
    let _ = shelf_scope(&state, shelf_id, caller.account_id).await?;
    let grants = role_store::list_shelf_grants(&state.db, shelf_id).await?;
    Ok(Json(grants.into_iter().map(grant_to_dto).collect()))
}

// ------------------------------------------------------------------ effective caps

#[derive(Debug, serde::Deserialize)]
pub struct EffectiveQuery {
    #[serde(default)]
    pub account_id: Option<String>,
}

/// `GET /v1/channels/:cid/effective-caps?account_id=...` (§12.7)
///
/// Any member may ask about themselves; asking about someone else needs `GRANT_MANAGE`.
pub async fn effective_caps(
    State(state): State<AppState>,
    caller: Caller,
    Path(cid): Path<String>,
    Query(q): Query<EffectiveQuery>,
) -> ApiResult<Json<EffectiveCapsResponse>> {
    let channel_id = ChannelId::from_uuid(parse_uuid(&cid, "channel_id")?);
    let subject = match q.account_id.as_deref() {
        None => caller.account_id,
        Some(raw) => AccountId::from_uuid(parse_uuid(raw, "account_id")?),
    };

    // The caller's own access is resolved first, and resolves to `not_found` if they cannot
    // see the channel — so this endpoint cannot be used to discover a room's existence.
    let acc = access::channel_access(&state, channel_id, caller.account_id).await?;
    if subject != caller.account_id {
        access::require(acc.caps, Caps::GRANT_MANAGE)?;
    }

    let (trace, channel) = access::channel_trace(&state, channel_id, subject).await?;
    let (caps, gate) = match trace.outcome {
        Ok(caps) => (Some(cap_names(caps)), None),
        Err(g) => {
            // A non-disclosable gate on the *subject* is reportable to a caller who can
            // already see this channel and holds GRANT_MANAGE: the answer "they are not a
            // member" is the honest one, and the caller could read the member list anyway.
            (None, Some(g.code().as_str().to_owned()))
        }
    };

    Ok(Json(EffectiveCapsResponse {
        account_id: subject.to_string(),
        channel_id: channel.id.to_string(),
        caps,
        gate,
        trace: trace
            .steps
            .into_iter()
            .map(|s| TraceStepResponse {
                step: s.label,
                caps: cap_names(s.caps),
            })
            .collect(),
    }))
}

// ------------------------------------------------------------------ audit

#[derive(Debug, serde::Deserialize)]
pub struct AuditQuery {
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// `GET /v1/spaces/:id/audit`
///
/// §12.6 rule 6: an entry naming a channel the reader cannot view keeps its action and loses
/// its target. The filter runs over the reader's visible channels, computed per request.
pub async fn list_audit(
    State(state): State<AppState>,
    caller: Caller,
    Path(space): Path<String>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditResponse>>> {
    let space_id = SpaceId::from_uuid(parse_uuid(&space, "space_id")?);
    let (caps, _) = access::space_caps(&state, space_id, caller.account_id).await?;
    access::require(caps, Caps::AUDIT_VIEW)?;

    let before = match q.before.as_deref() {
        None => None,
        Some(raw) => Some(
            raw.parse::<hearth_domain::Timestamp>()
                .map_err(|_| bad("before", "Use an RFC 3339 timestamp."))?,
        ),
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = role_store::list_audit(&state.db, space_id, before, limit).await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        // Redact the target of any entry about a channel the reader cannot view. Checked per
        // entry rather than by pre-computing a visible set, because the set would have to be
        // every channel in the space and this list is at most 200 rows.
        let hide = match (row.target_kind.as_deref(), row.target_id) {
            (Some("channel"), Some(id)) => {
                access::channel_access(&state, ChannelId::from_uuid(id), caller.account_id)
                    .await
                    .is_err()
            }
            _ => false,
        };
        out.push(AuditResponse {
            id: row.id.to_string(),
            actor_id: row.actor_id.map(|a| a.to_string()),
            action: row.action,
            target_kind: row.target_kind,
            target_id: if hide {
                None
            } else {
                row.target_id.map(|i| i.to_string())
            },
            // The detail of a redacted entry goes too: it carries the channel name.
            detail: if hide { None } else { row.detail },
            created_at: row.created_at.to_rfc3339(),
        });
    }
    Ok(Json(out))
}
