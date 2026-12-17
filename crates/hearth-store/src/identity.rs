//! Identity persistence. RECON_SPEC.md §12.1.
//!
//! # One clock
//!
//! No query here calls Postgres `now()` for anything it compares against or writes as a
//! decision timestamp. Time arrives as a parameter, from the same injected
//! [`Clock`](hearth_domain::clock::Clock) that `hearth_domain::auth::refresh::decide` reads.
//! Mixing the two would mean session expiry was judged by the database on one code path and
//! by the application on another — identical in production, and silently divergent anywhere
//! the clock is controlled, which is exactly where the behaviour gets tested.
//!
//! Every function here is generic over [`sqlx::PgExecutor`], so the same code runs against a
//! pool or inside a transaction. That matters for the operations that must be atomic —
//! rotating a refresh token is a revoke plus an insert, and a crash between them would
//! either strand a session or leave two live tokens in one family.

use hearth_domain::auth::password::PasswordHashString;
use hearth_domain::auth::refresh::SessionFacts;
use hearth_domain::auth::secret::SecretHash;
use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, SessionId};

use crate::StoreError;

/// An account as the auth paths need it.
#[derive(Debug, Clone)]
pub struct AccountRow {
    pub id: AccountId,
    pub handle: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub password_hash: Option<PasswordHashString>,
    pub mfa_enabled: bool,
    pub mfa_secret_enc: Option<Vec<u8>>,
    pub mfa_last_step: Option<i64>,
    pub state: String,
}

impl AccountRow {
    /// Whether this account may sign in at all.
    ///
    /// Checked separately from credentials: a correct password on a deactivated account must
    /// not produce a session.
    #[must_use]
    pub fn can_sign_in(&self) -> bool {
        self.state == "active"
    }
}

fn row_to_account(row: &sqlx::postgres::PgRow) -> Result<AccountRow, StoreError> {
    use sqlx::Row;
    let hash: Option<String> = row.try_get("password_hash")?;
    let password_hash = match hash {
        // A stored hash that will not parse is treated as "no usable credential" rather than
        // as an error: it must fail the login, not return a 500 that tells the caller their
        // account is special.
        Some(h) => PasswordHashString::parse(&h).ok(),
        None => None,
    };
    Ok(AccountRow {
        id: AccountId::from_uuid(row.try_get("id")?),
        handle: row.try_get("handle")?,
        email: row.try_get("email")?,
        email_verified: row.try_get("email_verified")?,
        password_hash,
        mfa_enabled: row.try_get("mfa_enabled")?,
        mfa_secret_enc: row.try_get("mfa_secret_enc")?,
        mfa_last_step: row.try_get("mfa_last_step")?,
        state: row.try_get("state")?,
    })
}

const ACCOUNT_COLUMNS: &str = "id, handle, email::text AS email, email_verified, password_hash, \
                               mfa_enabled, mfa_secret_enc, mfa_last_step, state::text AS state";

/// Creates an account and its profile in one call.
///
/// Both or neither: an account with no profile row has no display name, and every read path
/// would have to handle that impossible case forever.
pub async fn create_account(
    tx: &mut sqlx::PgTransaction<'_>,
    id: AccountId,
    handle: &str,
    email: Option<&str>,
    password_hash: &PasswordHashString,
    display_name: &str,
) -> Result<(), StoreError> {
    sqlx::query("INSERT INTO account (id, handle, email, password_hash) VALUES ($1, $2, $3, $4)")
        .bind(id.as_uuid())
        .bind(handle)
        .bind(email)
        .bind(password_hash.as_str())
        .execute(&mut **tx)
        .await?;

    sqlx::query("INSERT INTO profile (account_id, display_name) VALUES ($1, $2)")
        .bind(id.as_uuid())
        .bind(display_name)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Looks an account up by handle or email.
///
/// One query over both columns, because the sign-in form takes one field. Returning `None`
/// rather than an error for "no such account" is what lets the caller run the dummy-hash
/// path (`hearth_domain::auth::password::verify_or_dummy`) and keep the response uniform.
pub async fn find_by_identifier<'e, E>(
    executor: E,
    identifier: &str,
) -> Result<Option<AccountRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "SELECT {ACCOUNT_COLUMNS} FROM account \
         WHERE deleted_at IS NULL AND (handle = $1::citext OR email = $1::citext) LIMIT 1"
    );
    let row = sqlx::query(&sql)
        .bind(identifier)
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(row_to_account).transpose()
}

pub async fn find_account<'e, E>(
    executor: E,
    id: AccountId,
) -> Result<Option<AccountRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM account WHERE id = $1 AND deleted_at IS NULL");
    let row = sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(row_to_account).transpose()
}

/// Replaces the stored password hash. Used for a password change and for transparent
/// re-hashing when policy is raised.
pub async fn set_password_hash<'e, E>(
    executor: E,
    id: AccountId,
    hash: &PasswordHashString,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query("UPDATE account SET password_hash = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(hash.as_str())
        .execute(executor)
        .await?;
    Ok(())
}

/// Stores the (already-encrypted) TOTP secret and marks MFA enabled.
pub async fn enable_mfa(
    tx: &mut sqlx::PgTransaction<'_>,
    id: AccountId,
    secret_enc: &[u8],
    recovery_hashes: &[SecretHash],
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE account SET mfa_enabled = TRUE, mfa_secret_enc = $2, mfa_last_step = NULL \
         WHERE id = $1",
    )
    .bind(id.as_uuid())
    .bind(secret_enc)
    .execute(&mut **tx)
    .await?;

    // Replace wholesale: re-enrolling must not leave the previous set usable.
    sqlx::query("DELETE FROM recovery_code WHERE account_id = $1")
        .bind(id.as_uuid())
        .execute(&mut **tx)
        .await?;
    for hash in recovery_hashes {
        sqlx::query("INSERT INTO recovery_code (account_id, code_hash) VALUES ($1, $2)")
            .bind(id.as_uuid())
            .bind(hash.as_bytes().as_slice())
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub async fn disable_mfa(
    tx: &mut sqlx::PgTransaction<'_>,
    id: AccountId,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE account SET mfa_enabled = FALSE, mfa_secret_enc = NULL, mfa_last_step = NULL \
         WHERE id = $1",
    )
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM recovery_code WHERE account_id = $1")
        .bind(id.as_uuid())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Records the TOTP step just accepted, refusing to move backwards.
///
/// Returns `true` if the step was accepted. The `WHERE` clause is what closes the replay
/// window inside the ±1 skew tolerance: a second attempt with the same code addresses the
/// same step, matches no row, and is refused. Doing this as a conditional UPDATE rather than
/// a read-then-write means two concurrent sign-ins cannot both win.
pub async fn claim_totp_step<'e, E>(
    executor: E,
    id: AccountId,
    step: u64,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let step = i64::try_from(step).unwrap_or(i64::MAX);
    let result = sqlx::query(
        "UPDATE account SET mfa_last_step = $2 \
         WHERE id = $1 AND (mfa_last_step IS NULL OR mfa_last_step < $2)",
    )
    .bind(id.as_uuid())
    .bind(step)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Consumes a recovery code, returning whether it existed.
///
/// A `DELETE ... RETURNING` so the check and the consumption are one atomic step; a
/// select-then-delete would let the same code be redeemed twice concurrently.
pub async fn consume_recovery_code<'e, E>(
    executor: E,
    id: AccountId,
    hash: &SecretHash,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(
        "DELETE FROM recovery_code WHERE account_id = $1 AND code_hash = $2 RETURNING 1 AS ok",
    )
    .bind(id.as_uuid())
    .bind(hash.as_bytes().as_slice())
    .fetch_optional(executor)
    .await?;
    Ok(row.is_some())
}

pub async fn recovery_code_hashes<'e, E>(
    executor: E,
    id: AccountId,
) -> Result<Vec<SecretHash>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query("SELECT code_hash FROM recovery_code WHERE account_id = $1")
        .bind(id.as_uuid())
        .fetch_all(executor)
        .await?;
    rows.iter()
        .map(|r| {
            let bytes: Vec<u8> = r.try_get("code_hash")?;
            SecretHash::from_slice(&bytes).map_err(|_| {
                StoreError::Database(sqlx::Error::Decode("recovery code hash length".into()))
            })
        })
        .collect()
}

// ------------------------------------------------------------------ sessions

/// A session as shown to the account that owns it.
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: SessionId,
    pub device_label: Option<String>,
    pub ip_prefix: Option<String>,
    pub created_at: Timestamp,
    pub last_seen_at: Timestamp,
    pub expires_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
}

/// Creates a session, which is the stored half of a refresh token.
pub async fn create_session<'e, E>(
    executor: E,
    id: SessionId,
    account_id: AccountId,
    family_id: uuid::Uuid,
    refresh_hash: &SecretHash,
    device_label: Option<&str>,
    expires_at: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO session (id, account_id, family_id, refresh_hash, device_label, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(family_id)
    .bind(refresh_hash.as_bytes().as_slice())
    .bind(device_label)
    .bind(expires_at)
    .execute(executor)
    .await?;
    Ok(())
}

/// Finds a session by its refresh-token hash, **including revoked ones**.
///
/// Including revoked rows is essential, not incidental: a revoked row is exactly what reuse
/// detection looks for (`hearth_domain::auth::refresh::decide`). Filtering them out here
/// would silently turn every replay into an ordinary rejection.
pub async fn find_session_by_refresh<'e, E>(
    executor: E,
    hash: &SecretHash,
) -> Result<Option<(AccountId, SessionFacts)>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT id, account_id, family_id, expires_at, revoked_at FROM session \
         WHERE refresh_hash = $1",
    )
    .bind(hash.as_bytes().as_slice())
    .fetch_optional(executor)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some((
        AccountId::from_uuid(row.try_get("account_id")?),
        SessionFacts {
            id: SessionId::from_uuid(row.try_get("id")?),
            family_id: row.try_get("family_id")?,
            expires_at: row.try_get("expires_at")?,
            revoked_at: row.try_get("revoked_at")?,
        },
    )))
}

/// Marks one session revoked. Idempotent: an already-revoked session keeps its first reason.
pub async fn revoke_session<'e, E>(
    executor: E,
    id: SessionId,
    reason: &str,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "UPDATE session SET revoked_at = $3, revoked_reason = $2 \
         WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(id.as_uuid())
    .bind(reason)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Revokes every live session in a family. The response to detected reuse.
pub async fn revoke_family<'e, E>(
    executor: E,
    family_id: uuid::Uuid,
    reason: &str,
    now: Timestamp,
) -> Result<u64, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "UPDATE session SET revoked_at = $3, revoked_reason = $2 \
         WHERE family_id = $1 AND revoked_at IS NULL",
    )
    .bind(family_id)
    .bind(reason)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected())
}

/// Revokes every live session for an account, optionally sparing one.
///
/// `except` exists for enabling MFA: §12.1 requires that to revoke other sessions, and
/// signing the user out of the device they are currently using would be a poor way to
/// reward them for turning on a security feature.
pub async fn revoke_all_for_account<'e, E>(
    executor: E,
    account_id: AccountId,
    except: Option<SessionId>,
    reason: &str,
    now: Timestamp,
) -> Result<u64, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "UPDATE session SET revoked_at = $4, revoked_reason = $3 \
         WHERE account_id = $1 AND revoked_at IS NULL AND ($2::uuid IS NULL OR id <> $2)",
    )
    .bind(account_id.as_uuid())
    .bind(except.map(SessionId::into_uuid))
    .bind(reason)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected())
}

/// Lists an account's live sessions, newest first.
pub async fn list_sessions<'e, E>(
    executor: E,
    account_id: AccountId,
    now: Timestamp,
) -> Result<Vec<SessionRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT id, device_label, host(ip_prefix) AS ip_prefix, created_at, last_seen_at, \
                expires_at, revoked_at \
         FROM session WHERE account_id = $1 AND revoked_at IS NULL AND expires_at > $2 \
         ORDER BY last_seen_at DESC",
    )
    .bind(account_id.as_uuid())
    .bind(now)
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(SessionRow {
                id: SessionId::from_uuid(row.try_get("id")?),
                device_label: row.try_get("device_label")?,
                ip_prefix: row.try_get("ip_prefix")?,
                created_at: row.try_get("created_at")?,
                last_seen_at: row.try_get("last_seen_at")?,
                expires_at: row.try_get("expires_at")?,
                revoked_at: row.try_get("revoked_at")?,
            })
        })
        .collect()
}

pub async fn touch_session<'e, E>(
    executor: E,
    id: SessionId,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query("UPDATE session SET last_seen_at = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(now)
        .execute(executor)
        .await?;
    Ok(())
}

// ------------------------------------------------------------------ security events

/// Records a security event.
///
/// Account-level, unlike the per-space audit log: a refresh reuse concerns an account that
/// may belong to no space at all.
pub async fn record_security_event<'e, E>(
    executor: E,
    account_id: Option<AccountId>,
    kind: &str,
    detail: Option<serde_json::Value>,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO security_event (id, account_id, kind, detail, created_at) \
         VALUES ($1, $2, $3::security_event_kind, $4, $5)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(account_id.map(AccountId::into_uuid))
    .bind(kind)
    .bind(detail)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}
