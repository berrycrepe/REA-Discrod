//! Invites. RECON_SPEC.md §8.3, §10.1.
//!
//! The use counter is the only interesting part. `max_uses` is a promise that at most that
//! many accounts get in, so counting it has to be exact under concurrent accepts — see
//! [`lock_invite`].

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, SpaceId};
use hearth_domain::invite::InviteFacts;

use crate::StoreError;

/// A stored invite.
#[derive(Debug, Clone)]
pub struct InviteRow {
    pub code: String,
    pub space_id: SpaceId,
    pub channel_id: Option<ChannelId>,
    pub by_account_id: AccountId,
    pub max_uses: Option<i32>,
    pub uses: i32,
    pub expires_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

impl InviteRow {
    /// The facts the domain's usability rule needs.
    #[must_use]
    pub const fn facts(&self) -> InviteFacts {
        InviteFacts {
            revoked_at: self.revoked_at,
            expires_at: self.expires_at,
            uses: self.uses,
            max_uses: self.max_uses,
        }
    }
}

/// What to create.
#[derive(Debug, Clone)]
pub struct NewInvite {
    pub code: String,
    pub space_id: SpaceId,
    pub channel_id: Option<ChannelId>,
    pub by_account_id: AccountId,
    pub max_uses: Option<i32>,
    pub expires_at: Option<Timestamp>,
}

fn to_row(row: &sqlx::postgres::PgRow) -> Result<InviteRow, sqlx::Error> {
    use sqlx::Row;
    Ok(InviteRow {
        code: row.try_get("code")?,
        space_id: SpaceId::from_uuid(row.try_get("space_id")?),
        channel_id: row
            .try_get::<Option<uuid::Uuid>, _>("channel_id")?
            .map(ChannelId::from_uuid),
        by_account_id: AccountId::from_uuid(row.try_get("by_account_id")?),
        max_uses: row.try_get("max_uses")?,
        uses: row.try_get("uses")?,
        expires_at: row.try_get("expires_at")?,
        revoked_at: row.try_get("revoked_at")?,
        created_at: row.try_get("created_at")?,
    })
}

const COLUMNS: &str = "code, space_id, channel_id, by_account_id, max_uses, uses, \
                       expires_at, revoked_at, created_at";

/// The same columns, qualified to `invite i`.
///
/// Required by any query that joins `space` or `channel`: all three tables have `space_id`
/// and `created_at`, so the unqualified list is ambiguous and Postgres refuses it outright.
/// The aliases keep the base names, so the row mapper is unchanged.
const COLUMNS_I: &str = "i.code AS code, i.space_id AS space_id, i.channel_id AS channel_id, \
                         i.by_account_id AS by_account_id, i.max_uses AS max_uses, \
                         i.uses AS uses, i.expires_at AS expires_at, \
                         i.revoked_at AS revoked_at, i.created_at AS created_at";

/// Creates an invite.
///
/// Returns [`StoreError::Conflict`] if the code is taken, which the caller answers by minting
/// another. At 50 bits that is vanishingly unlikely, but a primary-key collision surfacing as
/// a 500 would be a silly way to find out.
///
/// # Errors
/// Database failures; `Conflict` on a duplicate code.
pub async fn create_invite<'e, E>(
    executor: E,
    new: &NewInvite,
    now: Timestamp,
) -> Result<InviteRow, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(&format!(
        "INSERT INTO invite (code, space_id, channel_id, by_account_id, max_uses, expires_at, \
                             created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING {COLUMNS}"
    ))
    .bind(&new.code)
    .bind(new.space_id.as_uuid())
    .bind(new.channel_id.as_ref().map(ChannelId::as_uuid))
    .bind(new.by_account_id.as_uuid())
    .bind(new.max_uses)
    .bind(new.expires_at)
    .bind(now)
    .fetch_one(executor)
    .await
    .map_err(|err| match &err {
        sqlx::Error::Database(db) if db.is_unique_violation() => StoreError::Conflict,
        _ => StoreError::from(err),
    })?;
    to_row(&row).map_err(StoreError::from)
}

/// Reads one invite by its canonical code.
///
/// # Errors
/// Database failures.
pub async fn find_invite<'e, E>(executor: E, code: &str) -> Result<Option<InviteRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(&format!("SELECT {COLUMNS} FROM invite WHERE code = $1"))
        .bind(code)
        .fetch_optional(executor)
        .await?;
    row.as_ref()
        .map(to_row)
        .transpose()
        .map_err(StoreError::from)
}

/// Reads an invite and **locks its row** for the rest of the transaction.
///
/// This is what makes `max_uses` exact. Two accounts accepting the last seat of a two-use
/// invite at the same moment would otherwise both read `uses = 1`, both decide there is room,
/// and both get in. Taking the row lock before deciding serializes them, so the second one
/// sees `uses = 2` and is refused. The lock is held only across the membership insert and the
/// counter bump.
///
/// # Errors
/// Database failures.
pub async fn lock_invite(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    code: &str,
) -> Result<Option<InviteRow>, StoreError> {
    let row = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM invite WHERE code = $1 FOR UPDATE"
    ))
    .bind(code)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref()
        .map(to_row)
        .transpose()
        .map_err(StoreError::from)
}

/// Counts one use against an invite. Call only while holding its lock.
///
/// # Errors
/// Database failures.
pub async fn record_use(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    code: &str,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE invite SET uses = uses + 1 WHERE code = $1")
        .bind(code)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Lists a space's invites, newest first.
///
/// `only_by` restricts the list to one account's own invites, which is what someone holding
/// `INVITE_CREATE` without `INVITE_MANAGE` may see (§8.5 bit 6).
///
/// # Errors
/// Database failures.
pub async fn list_invites<'e, E>(
    executor: E,
    space_id: SpaceId,
    only_by: Option<AccountId>,
    limit: i64,
) -> Result<Vec<InviteRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM invite
          WHERE space_id = $1
            AND ($2::uuid IS NULL OR by_account_id = $2)
          ORDER BY created_at DESC, code
          LIMIT $3"
    ))
    .bind(space_id.as_uuid())
    .bind(only_by.as_ref().map(AccountId::as_uuid))
    .bind(limit)
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(to_row)
        .collect::<Result<_, _>>()
        .map_err(StoreError::from)
}

/// Revokes an invite. Returns whether this call was the one that revoked it.
///
/// Idempotent: revoking an already-revoked invite reports `false` rather than moving
/// `revoked_at`, so the audit trail keeps the time of the decision rather than the time of
/// the last click.
///
/// # Errors
/// Database failures.
pub async fn revoke_invite<'e, E>(
    executor: E,
    code: &str,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result =
        sqlx::query("UPDATE invite SET revoked_at = $2 WHERE code = $1 AND revoked_at IS NULL")
            .bind(code)
            .bind(now)
            .execute(executor)
            .await?;
    Ok(result.rows_affected() == 1)
}

/// Everything an unauthenticated invite preview needs, in one query.
#[derive(Debug, Clone)]
pub struct PreviewFacts {
    pub invite: InviteRow,
    pub space_name: String,
    pub space_icon_asset_id: Option<uuid::Uuid>,
    pub space_gate: String,
    pub member_count: i64,
    /// `None` when the invite points at no channel, or at one since deleted.
    pub channel_name: Option<String>,
}

/// Reads an invite together with the space facts a preview shows.
///
/// One query rather than three round-trips, because this endpoint is unauthenticated and
/// therefore the cheapest thing in the API to point a crawler at. A soft-deleted space yields
/// nothing: its invites must stop working the moment it is deleted, and letting the preview
/// render a deleted space would be the one place the deletion did not take effect.
///
/// # Errors
/// Database failures.
pub async fn preview_facts<'e, E>(
    executor: E,
    code: &str,
) -> Result<Option<PreviewFacts>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let Some(row) = sqlx::query(&format!(
        "SELECT {COLUMNS_I},
                s.name AS space_name,
                s.icon_asset_id AS space_icon_asset_id,
                s.gate::text AS space_gate,
                (SELECT count(*) FROM membership m WHERE m.space_id = s.id) AS member_count,
                c.name AS channel_name
           FROM invite i
           JOIN space s ON s.id = i.space_id AND s.deleted_at IS NULL
           LEFT JOIN channel c ON c.id = i.channel_id AND c.deleted_at IS NULL
          WHERE i.code = $1"
    ))
    .bind(code)
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(PreviewFacts {
        invite: to_row(&row).map_err(StoreError::from)?,
        space_name: row.try_get("space_name").map_err(StoreError::from)?,
        space_icon_asset_id: row
            .try_get("space_icon_asset_id")
            .map_err(StoreError::from)?,
        space_gate: row.try_get("space_gate").map_err(StoreError::from)?,
        member_count: row.try_get("member_count").map_err(StoreError::from)?,
        channel_name: row.try_get("channel_name").map_err(StoreError::from)?,
    }))
}
