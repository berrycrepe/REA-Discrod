//! `/v1/auth` handlers. RECON_SPEC.md §10.1, §12.1.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use hearth_domain::auth::{mfa, password, refresh, secret, token};
use hearth_domain::ids::{AccountId, SessionId};
use hearth_domain::{validate, DomainError, ErrorCode};

use super::dto::*;
use super::extract::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Mints an access + refresh pair and stores the session.
///
/// `family_id` continues an existing lineage on refresh, or starts a new one on sign-in.
async fn issue_pair(
    state: &AppState,
    executor: impl sqlx::PgExecutor<'_>,
    account_id: AccountId,
    family_id: uuid::Uuid,
    device_label: Option<&str>,
) -> ApiResult<TokenPair> {
    let session_id = SessionId::new();
    let refresh_secret = secret::Secret::generate();
    let expires_at = state.clock.now() + refresh::REFRESH_TTL;

    hearth_store::identity::create_session(
        executor,
        session_id,
        account_id,
        family_id,
        &refresh_secret.hash(),
        device_label,
        expires_at,
    )
    .await?;

    let access_token = state
        .keys
        .issue(&state.clock, account_id, session_id, 0)
        .map_err(|e| ApiError::new(e.into()))?;

    Ok(TokenPair {
        access_token,
        expires_in: token::ACCESS_TTL.num_seconds(),
        refresh_token: refresh_secret.expose().to_owned(),
        session_id,
        account_id,
    })
}

/// `POST /v1/auth/register`
///
/// Note the enumeration asymmetry, which is deliberate and worth stating: a handle collision
/// is reported plainly, because handles are public by nature and hiding the clash would make
/// sign-up unusable. An **email** collision is also reported, which does disclose that an
/// address is registered. Closing that properly means accepting the registration and sending
/// a "you already have an account" email instead, which needs email delivery — out of Phase 1
/// scope. Recorded here rather than silently shipped as if it were fine.
pub async fn register(
    State(state): State<AppState>,
    Json(body): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<TokenPair>)> {
    let handle = validate::handle(&body.handle)?;
    let display_name = match body.display_name.as_deref() {
        Some(name) => validate::display_name(name)?,
        // Defaults to the handle, so a profile row always has a usable name.
        None => handle.clone(),
    };
    if body.password.chars().count() < 10 {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::ValidationFailed)
                .with_detail("field", "password")
                .with_message("Use at least 10 characters."),
        ));
    }
    let email = body
        .email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty());
    if let Some(email) = email {
        // Deliberately minimal: an address either delivers or it does not, and elaborate
        // regexes reject valid addresses. Verification is what actually establishes validity.
        if !email.contains('@') || email.len() > 320 {
            return Err(ApiError::new(
                DomainError::new(ErrorCode::ValidationFailed)
                    .with_detail("field", "email")
                    .with_message("That doesn't look like an email address."),
            ));
        }
    }

    let hash = password::hash_with(&body.password, state.password_policy)
        .map_err(|_| ApiError::code(ErrorCode::Internal))?;

    let account_id = AccountId::new();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let created = hearth_store::identity::create_account(
        &mut tx,
        account_id,
        &handle,
        email,
        &hash,
        &display_name,
    )
    .await;

    if let Err(hearth_store::StoreError::Database(sqlx::Error::Database(db))) = &created {
        if db.is_unique_violation() {
            let field = if db.constraint() == Some("account_email_key") {
                "email"
            } else {
                "handle"
            };
            return Err(ApiError::new(
                DomainError::new(ErrorCode::Conflict)
                    .with_detail("field", field)
                    .with_message(if field == "email" {
                        "That email is already registered."
                    } else {
                        "That handle is taken."
                    }),
            ));
        }
    }
    created?;

    let pair = issue_pair(&state, &mut *tx, account_id, uuid::Uuid::now_v7(), None).await?;
    hearth_store::identity::record_security_event(
        &mut *tx,
        Some(account_id),
        "login_success",
        Some(serde_json::json!({ "via": "register" })),
        state.clock.now(),
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok((StatusCode::CREATED, Json(pair)))
}

/// `POST /v1/auth/login`
///
/// Every failure path returns the **same** code and message, and performs the same Argon2
/// work, so neither the body nor the timing discloses whether an account exists
/// (RECON_SPEC.md §1.1, §12.1). The branches that look like early returns below all happen
/// *after* `verify_or_dummy`.
pub async fn login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> ApiResult<Json<LoginOutcome>> {
    let uniform_failure = || {
        ApiError::new(
            DomainError::new(ErrorCode::Unauthenticated)
                .with_message("That login or password is incorrect."),
        )
    };

    let account =
        hearth_store::identity::find_by_identifier(&state.db, body.identifier.trim()).await?;

    // One call on both branches. When `account` is None this still performs a full Argon2
    // verification against a dummy hash; see `password::verify_or_dummy`.
    let ok = password::verify_or_dummy(
        &body.password,
        account.as_ref().and_then(|a| a.password_hash.as_ref()),
        state.password_policy,
    );

    let Some(account) = account else {
        return Err(uniform_failure());
    };
    if !ok || !account.can_sign_in() {
        // A disabled account fails identically to a wrong password. Telling the caller their
        // credentials were right but the account is locked is itself a disclosure.
        hearth_store::identity::record_security_event(
            &state.db,
            Some(account.id),
            "login_failed",
            Some(serde_json::json!({ "reason": if ok { "not_active" } else { "bad_password" } })),
            state.clock.now(),
        )
        .await?;
        return Err(uniform_failure());
    }

    // Transparent re-hash when policy has been raised since this password was last set.
    if account
        .password_hash
        .as_ref()
        .is_some_and(|h| h.needs_rehash(state.password_policy))
    {
        if let Ok(fresh) = password::hash_with(&body.password, state.password_policy) {
            // Best-effort: failing to upgrade a hash must not fail the login.
            if let Err(err) =
                hearth_store::identity::set_password_hash(&state.db, account.id, &fresh).await
            {
                tracing::warn!(error = %err, "password rehash failed");
            }
        }
    }

    if account.mfa_enabled {
        let challenge = state
            .keys
            .issue_challenge(&state.clock, account.id)
            .map_err(|e| ApiError::new(e.into()))?;
        return Ok(Json(LoginOutcome::MfaRequired {
            mfa_required: true,
            challenge,
        }));
    }

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let pair = issue_pair(
        &state,
        &mut *tx,
        account.id,
        uuid::Uuid::now_v7(),
        body.device_label.as_deref(),
    )
    .await?;
    hearth_store::identity::record_security_event(
        &mut *tx,
        Some(account.id),
        "login_success",
        None,
        state.clock.now(),
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(LoginOutcome::Complete(Box::new(pair))))
}

/// `POST /v1/auth/mfa/verify`
///
/// Accepts a TOTP code or a recovery code, since someone who has lost their authenticator
/// needs a way in and distinguishing the two by shape is more robust than making the user
/// choose an endpoint.
pub async fn mfa_verify(
    State(state): State<AppState>,
    Json(body): Json<MfaVerifyRequest>,
) -> ApiResult<Json<TokenPair>> {
    let claims = state
        .keys
        .verifying_key()
        .map_err(|_| ApiError::code(ErrorCode::Internal))?
        .verify_challenge(&body.challenge, &state.clock)
        .map_err(|e| ApiError::new(e.into()))?;

    let account = hearth_store::identity::find_account(&state.db, claims.sub)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Unauthenticated))?;
    if !account.mfa_enabled || !account.can_sign_in() {
        return Err(ApiError::code(ErrorCode::Unauthenticated));
    }

    let mut used_recovery = false;
    let accepted = {
        let secret_enc = account
            .mfa_secret_enc
            .as_deref()
            .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
        let secret =
            mfa::TotpSecret::from_bytes(state.vault.open(secret_enc).map_err(DomainError::from)?);
        match secret.verify_step(&body.code, &state.clock, &account.handle) {
            Ok(step) => {
                // Refuses a replay inside the ±1 skew window; see `identity::claim_totp_step`.
                hearth_store::identity::claim_totp_step(&state.db, account.id, step).await?
            }
            Err(_) => {
                // Fall back to a recovery code.
                let hashes =
                    hearth_store::identity::recovery_code_hashes(&state.db, account.id).await?;
                match mfa::match_recovery_code(&body.code, &hashes) {
                    Some(index) => {
                        used_recovery = hearth_store::identity::consume_recovery_code(
                            &state.db,
                            account.id,
                            &hashes[index],
                        )
                        .await?;
                        used_recovery
                    }
                    None => false,
                }
            }
        }
    };

    if !accepted {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::ValidationFailed)
                .with_detail("field", "code")
                .with_message("That code isn't right."),
        ));
    }

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let pair = issue_pair(
        &state,
        &mut *tx,
        account.id,
        uuid::Uuid::now_v7(),
        body.device_label.as_deref(),
    )
    .await?;
    if used_recovery {
        hearth_store::identity::record_security_event(
            &mut *tx,
            Some(account.id),
            "recovery_code_used",
            None,
            state.clock.now(),
        )
        .await?;
    }
    hearth_store::identity::record_security_event(
        &mut *tx,
        Some(account.id),
        "login_success",
        Some(serde_json::json!({ "mfa": true, "recovery": used_recovery })),
        state.clock.now(),
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(pair))
}

/// `POST /v1/auth/refresh`
///
/// Single-use rotation with reuse detection. The decision is
/// `hearth_domain::auth::refresh::decide`; this carries it out atomically.
pub async fn refresh(
    State(state): State<AppState>,
    Json(body): Json<RefreshRequest>,
) -> ApiResult<Json<TokenPair>> {
    let presented = secret::SecretHash::of(body.refresh_token.trim());

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    let found = hearth_store::identity::find_session_by_refresh(&mut *tx, &presented).await?;
    let facts = found.map(|(_, f)| f);
    let account_id = found.map(|(a, _)| a);

    match refresh::decide(facts, state.clock.now()) {
        refresh::RefreshOutcome::Rotate { family_id } => {
            let (Some(account_id), Some(facts)) = (account_id, facts) else {
                return Err(ApiError::code(ErrorCode::Unauthenticated));
            };
            // Revoke first. If this returns 0 rows another request rotated the same token
            // concurrently, and continuing would leave two live tokens in one family.
            if !hearth_store::identity::revoke_session(
                &mut *tx,
                facts.id,
                "rotated",
                state.clock.now(),
            )
            .await?
            {
                return Err(ApiError::new(
                    DomainError::new(ErrorCode::Conflict)
                        .with_message("That token was already used. Try again."),
                ));
            }
            let pair = issue_pair(&state, &mut *tx, account_id, family_id, None).await?;
            tx.commit().await.map_err(hearth_store::StoreError::from)?;
            Ok(Json(pair))
        }
        refresh::RefreshOutcome::ReuseDetected { family_id } => {
            // The whole point of rotation: a replayed token kills the lineage, so a theft
            // becomes a visible sign-out instead of a silent, renewable session.
            let revoked = hearth_store::identity::revoke_family(
                &mut *tx,
                family_id,
                "reuse_detected",
                state.clock.now(),
            )
            .await?;
            hearth_store::identity::record_security_event(
                &mut *tx,
                account_id,
                "refresh_reused",
                Some(serde_json::json!({ "family_id": family_id, "revoked": revoked })),
                state.clock.now(),
            )
            .await?;
            tx.commit().await.map_err(hearth_store::StoreError::from)?;
            tracing::warn!(%family_id, revoked, "refresh token reuse detected; family revoked");
            Err(ApiError::code(ErrorCode::Unauthenticated))
        }
        refresh::RefreshOutcome::Reject => {
            tx.rollback()
                .await
                .map_err(hearth_store::StoreError::from)?;
            Err(ApiError::code(ErrorCode::Unauthenticated))
        }
    }
}

/// `POST /v1/auth/logout`
pub async fn logout(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<LogoutRequest>,
) -> ApiResult<StatusCode> {
    // Revoking by the presented refresh token when given, so a client that holds one can end
    // exactly the session it belongs to; otherwise the session the access token names.
    let session_id = match body.refresh_token.as_deref() {
        Some(tok) => {
            let hash = secret::SecretHash::of(tok.trim());
            hearth_store::identity::find_session_by_refresh(&state.db, &hash)
                .await?
                // Only the owner may end it; a token belonging to someone else is simply
                // not found, which discloses nothing.
                .filter(|(account_id, _)| *account_id == caller.account_id)
                .map_or(caller.session_id, |(_, facts)| facts.id)
        }
        None => caller.session_id,
    };
    hearth_store::identity::revoke_session(&state.db, session_id, "logout", state.clock.now())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/auth/sessions`
pub async fn list_sessions(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Vec<SessionSummary>>> {
    let rows =
        hearth_store::identity::list_sessions(&state.db, caller.account_id, state.clock.now())
            .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| SessionSummary {
                current: r.id == caller.session_id,
                id: r.id,
                device_label: r.device_label,
                ip_prefix: r.ip_prefix,
                created_at: r.created_at,
                last_seen_at: r.last_seen_at,
                expires_at: r.expires_at,
            })
            .collect(),
    ))
}

/// `DELETE /v1/auth/sessions/{id}`
pub async fn revoke_session(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let target = SessionId::from_uuid(id);
    // Scoped to the caller's own sessions. Revoking by id alone would let anyone with a
    // session end anyone else's.
    let owned =
        hearth_store::identity::list_sessions(&state.db, caller.account_id, state.clock.now())
            .await?
            .into_iter()
            .any(|s| s.id == target);
    if !owned {
        return Err(ApiError::code(ErrorCode::NotFound));
    }
    hearth_store::identity::revoke_session(&state.db, target, "revoked_by_user", state.clock.now())
        .await?;
    hearth_store::identity::record_security_event(
        &state.db,
        Some(caller.account_id),
        "session_revoked",
        None,
        state.clock.now(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/auth/mfa/enroll`
///
/// Generates and stores a secret with MFA still **disabled**. Enrolment is only completed by
/// `mfa_confirm`, which proves the authenticator actually works — otherwise a mistyped setup
/// would lock the account out of its own second factor.
pub async fn mfa_enroll(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<MfaEnrollResponse>> {
    let account = hearth_store::identity::find_account(&state.db, caller.account_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    if account.mfa_enabled {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Conflict).with_message("Two-factor is already on."),
        ));
    }

    let secret = mfa::TotpSecret::generate();
    let uri = secret
        .provisioning_uri(&account.handle)
        .map_err(DomainError::from)?;
    let sealed = state
        .vault
        .seal(secret.expose())
        .map_err(DomainError::from)?;

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    sqlx::query("UPDATE account SET mfa_secret_enc = $2, mfa_last_step = NULL WHERE id = $1")
        .bind(caller.account_id.as_uuid())
        .bind(&sealed)
        .execute(&mut *tx)
        .await
        .map_err(hearth_store::StoreError::from)?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(MfaEnrollResponse {
        provisioning_uri: uri,
    }))
}

/// `POST /v1/auth/mfa/confirm`
///
/// Enabling MFA revokes every other session (RECON_SPEC.md §12.1), sparing the one in use:
/// signing someone out of the device they are holding is a poor reward for turning on a
/// security feature.
pub async fn mfa_confirm(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<MfaConfirmRequest>,
) -> ApiResult<Json<MfaConfirmResponse>> {
    let account = hearth_store::identity::find_account(&state.db, caller.account_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    if account.mfa_enabled {
        return Err(ApiError::new(
            DomainError::new(ErrorCode::Conflict).with_message("Two-factor is already on."),
        ));
    }
    let secret_enc = account.mfa_secret_enc.as_deref().ok_or_else(|| {
        ApiError::new(DomainError::new(ErrorCode::Conflict).with_message("Start enrolment first."))
    })?;
    let secret =
        mfa::TotpSecret::from_bytes(state.vault.open(secret_enc).map_err(DomainError::from)?);
    secret
        .verify(&body.code, &state.clock, &account.handle)
        .map_err(DomainError::from)?;

    let codes = mfa::RecoveryCodes::generate();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(hearth_store::StoreError::from)?;
    hearth_store::identity::enable_mfa(&mut tx, caller.account_id, secret_enc, &codes.hashes)
        .await?;
    let revoked = hearth_store::identity::revoke_all_for_account(
        &mut *tx,
        caller.account_id,
        Some(caller.session_id),
        "mfa_enabled",
        state.clock.now(),
    )
    .await?;
    hearth_store::identity::record_security_event(
        &mut *tx,
        Some(caller.account_id),
        "mfa_enabled",
        Some(serde_json::json!({ "other_sessions_revoked": revoked })),
        state.clock.now(),
    )
    .await?;
    tx.commit().await.map_err(hearth_store::StoreError::from)?;

    Ok(Json(MfaConfirmResponse {
        recovery_codes: codes.plaintext,
    }))
}

/// `GET /v1/me`
pub async fn me(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<MeResponse>> {
    let account = hearth_store::identity::find_account(&state.db, caller.account_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let profile = hearth_store::profile::find_profile(&state.db, caller.account_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    // Best-effort liveness tracking for the session list; never fails the request.
    if let Err(err) =
        hearth_store::identity::touch_session(&state.db, caller.session_id, state.clock.now()).await
    {
        tracing::debug!(error = %err, "touch_session failed");
    }
    Ok(Json(MeResponse {
        account_id: account.id,
        handle: account.handle,
        email: account.email,
        email_verified: account.email_verified,
        mfa_enabled: account.mfa_enabled,
        display_name: profile.display_name,
        bio: profile.bio,
        pronouns: profile.pronouns,
        accent: profile.accent,
    }))
}

/// `PATCH /v1/me/profile`
pub async fn patch_profile(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<ProfilePatchRequest>,
) -> ApiResult<Json<MeResponse>> {
    let mut patch = hearth_store::profile::ProfilePatch::default();
    if let Some(name) = body.display_name.as_deref() {
        patch.display_name = Some(validate::display_name(name)?);
    }
    if let Some(bio) = body.bio {
        patch.bio = Some(match bio {
            Some(b) => Some(validate::bio(&b)?).filter(|b| !b.is_empty()),
            None => None,
        });
    }
    if let Some(pronouns) = body.pronouns {
        patch.pronouns = Some(match pronouns {
            Some(p) if !p.trim().is_empty() => {
                let p = p.trim();
                if p.chars().count() > validate::limits::PRONOUNS_MAX {
                    return Err(ApiError::new(
                        DomainError::new(ErrorCode::ValidationFailed)
                            .with_detail("field", "pronouns")
                            .with_message("Use at most 40 characters."),
                    ));
                }
                Some(p.to_owned())
            }
            _ => None,
        });
    }
    if let Some(accent) = body.accent {
        patch.accent = Some(match accent {
            Some(a) if (0..=0x00FF_FFFF).contains(&a) => Some(a),
            Some(_) => {
                return Err(ApiError::new(
                    DomainError::new(ErrorCode::ValidationFailed)
                        .with_detail("field", "accent")
                        .with_message("Use a colour between 0 and 16777215."),
                ))
            }
            None => None,
        });
    }

    if !patch.is_empty() {
        hearth_store::profile::update_profile(
            &state.db,
            caller.account_id,
            &patch,
            state.clock.now(),
        )
        .await?;
    }
    me(State(state), caller).await
}
