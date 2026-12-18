//! Spaces, membership, shelves. RECON_SPEC.md §8.3, §2.
//!
//! Time arrives as a parameter here for the same reason as in [`crate::identity`]: one clock
//! governs every path.

use hearth_domain::caps::Caps;
use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, RoleId, ShelfId, SpaceId};

use crate::StoreError;

#[derive(Debug, Clone)]
pub struct SpaceRow {
    pub id: SpaceId,
    pub slug: Option<String>,
    pub name: String,
    pub owner_id: AccountId,
    pub gate: String,
    pub created_at: Timestamp,
}

/// Membership facts the resolver needs, fetched in one query.
///
/// Returned together because §12.3's step 0 needs all of them and a separate query per fact
/// would be three round-trips on the hot path of every request.
#[derive(Debug, Clone)]
pub struct MemberFacts {
    pub is_member: bool,
    pub is_banned: bool,
    pub muted_until: Option<Timestamp>,
    pub base_caps: Caps,
    pub role_caps: Caps,
    pub owner_id: AccountId,
}

/// Reads a stored capability bitset.
///
/// `Caps::from_i64` truncates anything outside the defined 48-bit space, so a row written by
/// something that bypassed `Caps` cannot smuggle a reserved bit into a decision. Wrapped in a
/// named function so that behaviour is stated once rather than assumed at each call site.
fn caps_from_i64(raw: i64) -> Caps {
    Caps::from_i64(raw)
}

/// Creates a space, its base role, and the owner's membership in one transaction.
///
/// All three or none. A space without a base role would give every member `Caps::NONE` and
/// look like a permissions bug; a space whose owner is not a member would fail §12.3 step 0
/// for the person who just created it.
pub async fn create_space(
    tx: &mut sqlx::PgTransaction<'_>,
    id: SpaceId,
    name: &str,
    owner_id: AccountId,
    gate: &str,
    now: Timestamp,
) -> Result<RoleId, StoreError> {
    sqlx::query(
        "INSERT INTO space (id, name, owner_id, gate, created_at) \
         VALUES ($1, $2, $3, $4::space_gate, $5)",
    )
    .bind(id.as_uuid())
    .bind(name)
    .bind(owner_id.as_uuid())
    .bind(gate)
    .bind(now)
    .execute(&mut **tx)
    .await?;

    let base_role = RoleId::new();
    // Rank 0 for the base role: `ux_role_rank` makes ranks unique per space, and reserving 0
    // for "everyone" means every created role can take a positive rank without colliding.
    sqlx::query(
        "INSERT INTO role (id, space_id, name, rank, caps, is_base) \
         VALUES ($1, $2, 'everyone', 0, $3, TRUE)",
    )
    .bind(base_role.as_uuid())
    .bind(id.as_uuid())
    .bind(Caps::BASE_DEFAULT.to_i64())
    .execute(&mut **tx)
    .await?;

    sqlx::query("INSERT INTO membership (space_id, account_id, joined_at) VALUES ($1, $2, $3)")
        .bind(id.as_uuid())
        .bind(owner_id.as_uuid())
        .bind(now)
        .execute(&mut **tx)
        .await?;

    Ok(base_role)
}

pub async fn find_space<'e, E>(executor: E, id: SpaceId) -> Result<Option<SpaceRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT id, slug::text AS slug, name, owner_id, gate::text AS gate, created_at \
         FROM space WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id.as_uuid())
    .fetch_optional(executor)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(SpaceRow {
        id: SpaceId::from_uuid(row.try_get("id")?),
        slug: row.try_get("slug")?,
        name: row.try_get("name")?,
        owner_id: AccountId::from_uuid(row.try_get("owner_id")?),
        gate: row.try_get("gate")?,
        created_at: row.try_get("created_at")?,
    }))
}

/// Gathers §12.3 step 0 and step 1 facts for one account in one space.
///
/// Returns `None` only when the space does not exist or is deleted. A non-member gets
/// `Some(facts)` with `is_member: false`, because "the space exists and you are not in it" and
/// "there is no such space" are different states that the *caller* must collapse (§12.6), not
/// this function — a store that cannot tell them apart cannot audit a ban.
pub async fn member_facts<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<Option<MemberFacts>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT s.owner_id, \
                (m.account_id IS NOT NULL) AS is_member, \
                (b.account_id IS NOT NULL) AS is_banned, \
                m.muted_until, \
                COALESCE(base.caps, 0) AS base_caps, \
                COALESCE(( \
                    SELECT bit_or(r.caps) FROM member_role mr \
                    JOIN role r ON r.id = mr.role_id \
                    WHERE mr.space_id = s.id AND mr.account_id = $2 \
                ), 0) AS role_caps \
         FROM space s \
         LEFT JOIN membership m ON m.space_id = s.id AND m.account_id = $2 \
         LEFT JOIN space_ban b ON b.space_id = s.id AND b.account_id = $2 \
         LEFT JOIN role base ON base.space_id = s.id AND base.is_base \
         WHERE s.id = $1 AND s.deleted_at IS NULL",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .fetch_optional(executor)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(MemberFacts {
        is_member: row.try_get("is_member")?,
        is_banned: row.try_get("is_banned")?,
        muted_until: row.try_get("muted_until")?,
        base_caps: caps_from_i64(row.try_get("base_caps")?),
        role_caps: caps_from_i64(row.try_get("role_caps")?),
        owner_id: AccountId::from_uuid(row.try_get("owner_id")?),
    }))
}

/// Adds a membership. Idempotent: joining twice is not an error.
pub async fn join_space<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "INSERT INTO membership (space_id, account_id, joined_at) VALUES ($1, $2, $3) \
         ON CONFLICT (space_id, account_id) DO NOTHING",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn leave_space<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query("DELETE FROM membership WHERE space_id = $1 AND account_id = $2")
        .bind(space_id.as_uuid())
        .bind(account_id.as_uuid())
        .execute(executor)
        .await?;
    Ok(result.rows_affected() == 1)
}

#[derive(Debug, Clone)]
pub struct MemberRow {
    pub account_id: AccountId,
    pub handle: String,
    pub display_name: String,
    pub nickname: Option<String>,
    pub joined_at: Timestamp,
    pub muted_until: Option<Timestamp>,
}

pub async fn list_members<'e, E>(
    executor: E,
    space_id: SpaceId,
    limit: i64,
) -> Result<Vec<MemberRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT m.account_id, a.handle::text AS handle, p.display_name, m.nickname, \
                m.joined_at, m.muted_until \
         FROM membership m \
         JOIN account a ON a.id = m.account_id \
         JOIN profile p ON p.account_id = m.account_id \
         WHERE m.space_id = $1 AND a.deleted_at IS NULL \
         ORDER BY m.joined_at LIMIT $2",
    )
    .bind(space_id.as_uuid())
    .bind(limit.clamp(1, 200))
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(MemberRow {
                account_id: AccountId::from_uuid(row.try_get("account_id")?),
                handle: row.try_get("handle")?,
                display_name: row.try_get("display_name")?,
                nickname: row.try_get("nickname")?,
                joined_at: row.try_get("joined_at")?,
                muted_until: row.try_get("muted_until")?,
            })
        })
        .collect()
}

/// Spaces the account belongs to.
pub async fn list_my_spaces<'e, E>(
    executor: E,
    account_id: AccountId,
) -> Result<Vec<SpaceRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT s.id, s.slug::text AS slug, s.name, s.owner_id, s.gate::text AS gate, \
                s.created_at \
         FROM space s JOIN membership m ON m.space_id = s.id \
         WHERE m.account_id = $1 AND s.deleted_at IS NULL ORDER BY m.joined_at",
    )
    .bind(account_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(SpaceRow {
                id: SpaceId::from_uuid(row.try_get("id")?),
                slug: row.try_get("slug")?,
                name: row.try_get("name")?,
                owner_id: AccountId::from_uuid(row.try_get("owner_id")?),
                gate: row.try_get("gate")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect()
}

/// Renames a space and/or changes its gate.
pub async fn update_space<'e, E>(
    executor: E,
    id: SpaceId,
    name: Option<&str>,
    gate: Option<&str>,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "UPDATE space SET name = COALESCE($2, name), \
                          gate = COALESCE($3::space_gate, gate) \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id.as_uuid())
    .bind(name)
    .bind(gate)
    .execute(executor)
    .await?;
    Ok(())
}

/// Soft-deletes a space.
///
/// Soft, not hard: `ON DELETE CASCADE` from `space` reaches channels, posts and memberships,
/// so a hard delete would destroy every post in it with no recovery. The row stays and every
/// read path filters `deleted_at IS NULL`.
pub async fn delete_space<'e, E>(
    executor: E,
    id: SpaceId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result =
        sqlx::query("UPDATE space SET deleted_at = $2 WHERE id = $1 AND deleted_at IS NULL")
            .bind(id.as_uuid())
            .bind(now)
            .execute(executor)
            .await?;
    Ok(result.rows_affected() == 1)
}

// ------------------------------------------------------------------ shelves

#[derive(Debug, Clone)]
pub struct ShelfRow {
    pub id: ShelfId,
    pub name: String,
    pub position: i32,
}

pub async fn create_shelf<'e, E>(
    executor: E,
    id: ShelfId,
    space_id: SpaceId,
    name: &str,
    position: i32,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query("INSERT INTO shelf (id, space_id, name, position) VALUES ($1, $2, $3, $4)")
        .bind(id.as_uuid())
        .bind(space_id.as_uuid())
        .bind(name)
        .bind(position)
        .execute(executor)
        .await?;
    Ok(())
}

pub async fn list_shelves<'e, E>(
    executor: E,
    space_id: SpaceId,
) -> Result<Vec<ShelfRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows =
        sqlx::query("SELECT id, name, position FROM shelf WHERE space_id = $1 ORDER BY position")
            .bind(space_id.as_uuid())
            .fetch_all(executor)
            .await?;
    rows.iter()
        .map(|row| {
            Ok(ShelfRow {
                id: ShelfId::from_uuid(row.try_get("id")?),
                name: row.try_get("name")?,
                position: row.try_get("position")?,
            })
        })
        .collect()
}

/// Bans an account and removes its membership in one transaction.
///
/// Both: a ban that leaves the membership behind would pass §12.3's membership check while
/// failing its ban check, and the order of those two checks would start to matter.
/// The space a shelf belongs to, or `None` if there is no such shelf.
///
/// Needed by the shelf-grant endpoints (§16 Q9), which have to establish the space before
/// they can resolve the caller's capabilities in it.
pub async fn shelf_space<'e, E>(
    executor: E,
    shelf_id: ShelfId,
) -> Result<Option<SpaceId>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query("SELECT space_id FROM shelf WHERE id = $1")
        .bind(shelf_id.as_uuid())
        .fetch_optional(executor)
        .await?;
    Ok(match row {
        Some(r) => Some(SpaceId::from_uuid(r.try_get("space_id")?)),
        None => None,
    })
}

pub async fn ban_account(
    tx: &mut sqlx::PgTransaction<'_>,
    space_id: SpaceId,
    account_id: AccountId,
    by: AccountId,
    reason: Option<&str>,
    now: Timestamp,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO space_ban (space_id, account_id, by_account_id, reason, created_at) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (space_id, account_id) DO NOTHING",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(by.as_uuid())
    .bind(reason)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM membership WHERE space_id = $1 AND account_id = $2")
        .bind(space_id.as_uuid())
        .bind(account_id.as_uuid())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn unban_account<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query("DELETE FROM space_ban WHERE space_id = $1 AND account_id = $2")
        .bind(space_id.as_uuid())
        .bind(account_id.as_uuid())
        .execute(executor)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Every member's account id, unlimited.
///
/// Separate from [`list_members`], which clamps to 200 for a paged listing. Notification
/// fan-out needs the whole set or it silently drops recipients, so the cap belongs on the
/// listing endpoint rather than on the data.
pub async fn member_ids<'e, E>(executor: E, space_id: SpaceId) -> Result<Vec<AccountId>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT m.account_id FROM membership m
           JOIN account a ON a.id = m.account_id
          WHERE m.space_id = $1 AND a.deleted_at IS NULL",
    )
    .bind(space_id.as_uuid())
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(AccountId::from_uuid).collect())
}
