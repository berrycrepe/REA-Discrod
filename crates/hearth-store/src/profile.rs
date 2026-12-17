//! Profile persistence. RECON_SPEC.md §1.2.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, AssetId};

use crate::StoreError;

#[derive(Debug, Clone)]
pub struct ProfileRow {
    pub account_id: AccountId,
    pub handle: String,
    pub display_name: String,
    pub bio: Option<String>,
    pub pronouns: Option<String>,
    pub accent: Option<i32>,
    pub avatar_asset_id: Option<AssetId>,
}

/// Fetches a profile joined with its account's handle.
///
/// Joined rather than returned separately because every caller needs both: a profile without
/// a handle cannot be rendered or linked to.
pub async fn find_profile<'e, E>(
    executor: E,
    account_id: AccountId,
) -> Result<Option<ProfileRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT p.account_id, a.handle::text AS handle, p.display_name, p.bio, p.pronouns, \
                p.accent, p.avatar_asset_id \
         FROM profile p JOIN account a ON a.id = p.account_id \
         WHERE p.account_id = $1 AND a.deleted_at IS NULL",
    )
    .bind(account_id.as_uuid())
    .fetch_optional(executor)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(ProfileRow {
        account_id: AccountId::from_uuid(row.try_get("account_id")?),
        handle: row.try_get("handle")?,
        display_name: row.try_get("display_name")?,
        bio: row.try_get("bio")?,
        pronouns: row.try_get("pronouns")?,
        accent: row.try_get("accent")?,
        avatar_asset_id: row
            .try_get::<Option<uuid::Uuid>, _>("avatar_asset_id")?
            .map(AssetId::from_uuid),
    }))
}

/// A partial profile update.
///
/// `Option<Option<T>>` distinguishes the three cases a PATCH must tell apart: absent (leave
/// alone), present-and-null (clear), present-and-set (replace). Collapsing the outer and
/// inner `None` would make it impossible to clear a bio.
#[derive(Debug, Clone, Default)]
pub struct ProfilePatch {
    pub display_name: Option<String>,
    pub bio: Option<Option<String>>,
    pub pronouns: Option<Option<String>>,
    pub accent: Option<Option<i32>>,
}

impl ProfilePatch {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.display_name.is_none()
            && self.bio.is_none()
            && self.pronouns.is_none()
            && self.accent.is_none()
    }
}

/// Applies a partial update.
///
/// `COALESCE($n, column)` leaves a field alone when the parameter is null; the separate
/// `$n_set` booleans are what allow an explicit clear, which `COALESCE` alone cannot express.
pub async fn update_profile<'e, E>(
    executor: E,
    account_id: AccountId,
    patch: &ProfilePatch,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "UPDATE profile SET \
            display_name = COALESCE($2, display_name), \
            bio       = CASE WHEN $3 THEN $4 ELSE bio END, \
            pronouns  = CASE WHEN $5 THEN $6 ELSE pronouns END, \
            accent    = CASE WHEN $7 THEN $8 ELSE accent END, \
            updated_at = $9 \
         WHERE account_id = $1",
    )
    .bind(account_id.as_uuid())
    .bind(patch.display_name.as_deref())
    .bind(patch.bio.is_some())
    .bind(patch.bio.clone().flatten())
    .bind(patch.pronouns.is_some())
    .bind(patch.pronouns.clone().flatten())
    .bind(patch.accent.is_some())
    .bind(patch.accent.flatten())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}
