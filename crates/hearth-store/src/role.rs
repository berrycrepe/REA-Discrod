//! Roles, role assignment, grants and the audit log. RECON_SPEC.md §12.3, §12.4, §16 Q9.
//!
//! Time arrives as a parameter, as everywhere else in this crate: one clock governs every
//! path, so a test can assert on expiry without racing the wall clock.

use hearth_domain::authz::{GrantRule, GrantSubject};
use hearth_domain::caps::Caps;
use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, RoleId, ShelfId, SpaceId};
use hearth_domain::rank::Rank;

use crate::StoreError;

fn caps_from_i64(raw: i64) -> Caps {
    Caps::from_i64(raw)
}

// ---------------------------------------------------------------- roles

#[derive(Debug, Clone)]
pub struct RoleRow {
    pub id: RoleId,
    pub space_id: SpaceId,
    pub name: String,
    pub color: Option<i32>,
    pub rank: i32,
    pub caps: Caps,
    pub is_base: bool,
    pub mentionable: bool,
    pub managed: bool,
}

fn role_from_row(row: &sqlx::postgres::PgRow) -> Result<RoleRow, sqlx::Error> {
    use sqlx::Row;
    Ok(RoleRow {
        id: RoleId::from_uuid(row.try_get("id")?),
        space_id: SpaceId::from_uuid(row.try_get("space_id")?),
        name: row.try_get("name")?,
        color: row.try_get("color")?,
        rank: row.try_get("rank")?,
        caps: caps_from_i64(row.try_get("caps")?),
        is_base: row.try_get("is_base")?,
        mentionable: row.try_get("mentionable")?,
        managed: row.try_get("managed")?,
    })
}

const ROLE_COLUMNS: &str = "id, space_id, name, color, rank, caps, is_base, mentionable, managed";

pub async fn list_roles<'e, E>(executor: E, space_id: SpaceId) -> Result<Vec<RoleRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows = sqlx::query(&format!(
        "SELECT {ROLE_COLUMNS} FROM role WHERE space_id = $1 ORDER BY rank DESC"
    ))
    .bind(space_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(role_from_row)
        .collect::<Result<_, _>>()
        .map_err(Into::into)
}

pub async fn find_role<'e, E>(executor: E, id: RoleId) -> Result<Option<RoleRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(&format!("SELECT {ROLE_COLUMNS} FROM role WHERE id = $1"))
        .bind(id.as_uuid())
        .fetch_optional(executor)
        .await?;
    row.as_ref()
        .map(role_from_row)
        .transpose()
        .map_err(Into::into)
}

/// Creates a role directly above the base role, pushing every other role up one.
///
/// At the **bottom**, not the top. A role created at the top is a role its creator does not
/// outrank, so §12.4 would forbid every non-owner from creating one at all — making
/// `ROLE_MANAGE` useless to everyone except the account that already holds everything.
/// Phase 4 found this the moment a manager tried it. Starting at the bottom is also the safe
/// default: a new role begins with authority over nobody.
///
/// The shift is one statement, which a plain unique index tolerates (see `0004_grants.sql`).
pub async fn create_role(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    space_id: SpaceId,
    name: &str,
    color: Option<i32>,
    caps: Caps,
) -> Result<RoleRow, StoreError> {
    sqlx::query("UPDATE role SET rank = rank + 1 WHERE space_id = $1 AND NOT is_base")
        .bind(space_id.as_uuid())
        .execute(&mut **tx)
        .await?;

    let row = sqlx::query(&format!(
        "INSERT INTO role (id, space_id, name, color, rank, caps) \
         VALUES ($1, $2, $3, $4, 1, $5) RETURNING {ROLE_COLUMNS}"
    ))
    .bind(uuid::Uuid::now_v7())
    .bind(space_id.as_uuid())
    .bind(name)
    .bind(color)
    .bind(caps.to_i64())
    .fetch_one(&mut **tx)
    .await?;
    role_from_row(&row).map_err(Into::into)
}

/// Updates a role's presentation and capabilities. `rank` is not editable here: moving a role
/// goes through [`reorder_roles`], which can see the whole order at once.
pub async fn update_role<'e, E>(
    executor: E,
    id: RoleId,
    name: Option<&str>,
    color: Option<Option<i32>>,
    caps: Option<Caps>,
    mentionable: Option<bool>,
) -> Result<RoleRow, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(&format!(
        "UPDATE role SET \
            name        = COALESCE($2, name), \
            color       = CASE WHEN $3 THEN $4 ELSE color END, \
            caps        = COALESCE($5, caps), \
            mentionable = COALESCE($6, mentionable) \
         WHERE id = $1 RETURNING {ROLE_COLUMNS}"
    ))
    .bind(id.as_uuid())
    .bind(name)
    .bind(color.is_some())
    .bind(color.flatten())
    .bind(caps.map(Caps::to_i64))
    .bind(mentionable)
    .fetch_optional(executor)
    .await?
    .ok_or(StoreError::NotFound)?;
    role_from_row(&row).map_err(Into::into)
}

/// Deletes a role. The base role cannot be deleted: a space with no base role gives every
/// member `Caps::NONE`, which locks out everyone but the owner.
pub async fn delete_role<'e, E>(executor: E, id: RoleId) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query("DELETE FROM role WHERE id = $1 AND NOT is_base")
        .bind(id.as_uuid())
        .execute(executor)
        .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// Rewrites every non-base rank in a space as **one statement**.
///
/// `ordered` is lowest-first and must name exactly the space's non-base roles; the caller
/// checks that. One statement rather than one per role because a per-role loop transiently
/// collides on `ux_role_rank` — verified against PostgreSQL 18.6, see `0004_grants.sql`.
pub async fn reorder_roles(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    space_id: SpaceId,
    ordered: &[RoleId],
) -> Result<(), StoreError> {
    let ids: Vec<uuid::Uuid> = ordered.iter().map(|r| *r.as_uuid()).collect();
    // Rank 0 is reserved for the base role, so the first entry lands at 1.
    let ranks: Vec<i32> = (1..=i32::try_from(ids.len()).unwrap_or(i32::MAX)).collect();

    let done = sqlx::query(
        "UPDATE role r SET rank = v.rank \
         FROM (SELECT * FROM UNNEST($1::UUID[], $2::INT[]) AS t(id, rank)) AS v \
         WHERE r.id = v.id AND r.space_id = $3 AND NOT r.is_base",
    )
    .bind(&ids)
    .bind(&ranks)
    .bind(space_id.as_uuid())
    .execute(&mut **tx)
    .await?;

    if done.rows_affected() as usize != ids.len() {
        // A role id that is not in this space, or is the base role. Refusing the whole
        // reorder is the only safe answer: a partial order is worse than none.
        return Err(StoreError::NotFound);
    }
    Ok(())
}

// ---------------------------------------------------------------- assignment

pub async fn assign_role<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
    role_id: RoleId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query(
        "INSERT INTO member_role (space_id, account_id, role_id) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(role_id.as_uuid())
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn remove_role<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
    role_id: RoleId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query(
        "DELETE FROM member_role WHERE space_id = $1 AND account_id = $2 AND role_id = $3",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(role_id.as_uuid())
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn roles_of<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<Vec<RoleRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows = sqlx::query(&format!(
        "SELECT {} FROM role r JOIN member_role mr ON mr.role_id = r.id \
         WHERE mr.space_id = $1 AND mr.account_id = $2 ORDER BY r.rank DESC",
        ROLE_COLUMNS
            .split(", ")
            .map(|c| format!("r.{c}"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(role_from_row)
        .collect::<Result<_, _>>()
        .map_err(Into::into)
}

/// The actor's standing in a space (§12.4).
///
/// The base role is rank 0 and every member holds it implicitly, so a member with no
/// assigned roles stands at `Rank::Role(0)` rather than `Rank::None`. `Rank::None` is
/// reserved for a non-member, which the gates reject before any rank question is asked.
pub async fn rank_of<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<Rank, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT (s.owner_id = $2) AS is_owner, \
                (SELECT MAX(r.rank) FROM member_role mr JOIN role r ON r.id = mr.role_id \
                 WHERE mr.space_id = s.id AND mr.account_id = $2) AS top \
         FROM space s WHERE s.id = $1",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .fetch_optional(executor)
    .await?
    .ok_or(StoreError::NotFound)?;

    let is_owner: bool = row.try_get("is_owner")?;
    let top: Option<i32> = row.try_get("top")?;
    Ok(Rank::of(is_owner, Some(top.unwrap_or(0))))
}

// ---------------------------------------------------------------- grants

/// A grant as stored, with its subject still visible.
///
/// [`GrantRule`] deliberately drops the subject's identity — the resolver only needs the
/// tier — so this is the shape the grant *editor* reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredGrant {
    pub subject_kind: SubjectKind,
    pub subject_id: uuid::Uuid,
    pub allow: Caps,
    pub deny: Caps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Role,
    Account,
}

impl SubjectKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Role => "role",
            Self::Account => "account",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "role" => Some(Self::Role),
            "account" => Some(Self::Account),
            _ => None,
        }
    }
}

/// Grants that bear on one actor in one channel, already reduced to resolver tiers.
///
/// The query filters to the actor's own roles and account, so the resolver never sees a
/// grant that cannot apply to them — which also means a grant naming a role the actor does
/// not hold cannot be inferred from a capability change.
pub async fn grants_for_actor<'e, E>(
    executor: E,
    channel_id: ChannelId,
    shelf_id: Option<ShelfId>,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<(Vec<GrantRule>, Vec<GrantRule>), StoreError>
where
    E: sqlx::PgExecutor<'e> + Copy,
{
    use sqlx::Row;
    // One query for both scopes: `scope` distinguishes them, so the shelf tier costs no
    // extra round trip. `tier` is computed in SQL because only the database knows which role
    // is the base role.
    let rows = sqlx::query(
        "WITH mine AS ( \
            SELECT r.id, r.is_base FROM role r \
            JOIN member_role mr ON mr.role_id = r.id \
            WHERE mr.space_id = $3 AND mr.account_id = $4 \
            UNION ALL \
            SELECT r.id, r.is_base FROM role r WHERE r.space_id = $3 AND r.is_base \
         ) \
         SELECT 'channel' AS scope, \
                CASE WHEN g.subject_kind = 'account' THEN 'member' \
                     WHEN m.is_base THEN 'base' ELSE 'role' END AS tier, \
                g.allow, g.deny \
           FROM grant_rule g \
           LEFT JOIN mine m ON m.id = g.subject_id AND g.subject_kind = 'role' \
          WHERE g.channel_id = $1 \
            AND ( (g.subject_kind = 'account' AND g.subject_id = $4) \
               OR (g.subject_kind = 'role'    AND m.id IS NOT NULL) ) \
         UNION ALL \
         SELECT 'shelf' AS scope, \
                CASE WHEN g.subject_kind = 'account' THEN 'member' \
                     WHEN m.is_base THEN 'base' ELSE 'role' END AS tier, \
                g.allow, g.deny \
           FROM shelf_grant g \
           LEFT JOIN mine m ON m.id = g.subject_id AND g.subject_kind = 'role' \
          WHERE $2::UUID IS NOT NULL AND g.shelf_id = $2 \
            AND ( (g.subject_kind = 'account' AND g.subject_id = $4) \
               OR (g.subject_kind = 'role'    AND m.id IS NOT NULL) )",
    )
    .bind(channel_id.as_uuid())
    .bind(shelf_id.as_ref().map(ShelfId::as_uuid))
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .fetch_all(executor)
    .await?;

    let mut shelf = Vec::new();
    let mut channel = Vec::new();
    for row in &rows {
        let scope: String = row.try_get("scope")?;
        let tier: String = row.try_get("tier")?;
        let rule = GrantRule {
            subject: match tier.as_str() {
                "base" => GrantSubject::BaseRole,
                "member" => GrantSubject::Member,
                _ => GrantSubject::Role,
            },
            allow: caps_from_i64(row.try_get("allow")?),
            deny: caps_from_i64(row.try_get("deny")?),
        };
        if scope == "shelf" {
            shelf.push(rule);
        } else {
            channel.push(rule);
        }
    }
    Ok((shelf, channel))
}

/// Every grant in a space that bears on one actor, keyed by scope.
///
/// The per-channel [`grants_for_actor`] would be one query per room in a listing, and a
/// listing has to resolve every room to know which ones to omit (§12.6 rule 1). This is the
/// same filter widened to a space, so a listing costs one query however many rooms there are.
///
/// Returns `(channel grants by channel, shelf grants by shelf)`.
pub async fn grants_in_space<'e, E>(
    executor: E,
    space_id: SpaceId,
    account_id: AccountId,
) -> Result<(GrantsByScope<ChannelId>, GrantsByScope<ShelfId>), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "WITH mine AS ( \
            SELECT r.id, r.is_base FROM role r \
            JOIN member_role mr ON mr.role_id = r.id \
            WHERE mr.space_id = $1 AND mr.account_id = $2 \
            UNION ALL \
            SELECT r.id, r.is_base FROM role r WHERE r.space_id = $1 AND r.is_base \
         ) \
         SELECT 'channel' AS scope, g.channel_id AS scope_id, \
                CASE WHEN g.subject_kind = 'account' THEN 'member' \
                     WHEN m.is_base THEN 'base' ELSE 'role' END AS tier, \
                g.allow, g.deny \
           FROM grant_rule g \
           JOIN channel c ON c.id = g.channel_id AND c.space_id = $1 \
           LEFT JOIN mine m ON m.id = g.subject_id AND g.subject_kind = 'role' \
          WHERE ( (g.subject_kind = 'account' AND g.subject_id = $2) \
               OR (g.subject_kind = 'role'    AND m.id IS NOT NULL) ) \
         UNION ALL \
         SELECT 'shelf' AS scope, g.shelf_id AS scope_id, \
                CASE WHEN g.subject_kind = 'account' THEN 'member' \
                     WHEN m.is_base THEN 'base' ELSE 'role' END AS tier, \
                g.allow, g.deny \
           FROM shelf_grant g \
           JOIN shelf sh ON sh.id = g.shelf_id AND sh.space_id = $1 \
           LEFT JOIN mine m ON m.id = g.subject_id AND g.subject_kind = 'role' \
          WHERE ( (g.subject_kind = 'account' AND g.subject_id = $2) \
               OR (g.subject_kind = 'role'    AND m.id IS NOT NULL) )",
    )
    .bind(space_id.as_uuid())
    .bind(account_id.as_uuid())
    .fetch_all(executor)
    .await?;

    let mut channels: GrantsByScope<ChannelId> = std::collections::HashMap::new();
    let mut shelves: GrantsByScope<ShelfId> = std::collections::HashMap::new();
    for row in &rows {
        let scope: String = row.try_get("scope")?;
        let scope_id: uuid::Uuid = row.try_get("scope_id")?;
        let tier: String = row.try_get("tier")?;
        let rule = GrantRule {
            subject: match tier.as_str() {
                "base" => GrantSubject::BaseRole,
                "member" => GrantSubject::Member,
                _ => GrantSubject::Role,
            },
            allow: caps_from_i64(row.try_get("allow")?),
            deny: caps_from_i64(row.try_get("deny")?),
        };
        if scope == "shelf" {
            shelves
                .entry(ShelfId::from_uuid(scope_id))
                .or_default()
                .push(rule);
        } else {
            channels
                .entry(ChannelId::from_uuid(scope_id))
                .or_default()
                .push(rule);
        }
    }
    Ok((channels, shelves))
}

/// Grants grouped by the scope they sit on.
pub type GrantsByScope<K> = std::collections::HashMap<K, Vec<GrantRule>>;

/// Writes or clears one grant on a channel.
///
/// An all-zero rule is deleted rather than stored: a grant that neither allows nor denies is
/// indistinguishable from its absence at resolution time, and keeping it would show an
/// operator a row in the editor that does nothing.
pub async fn put_channel_grant<'e, E>(
    executor: E,
    channel_id: ChannelId,
    subject_kind: SubjectKind,
    subject_id: uuid::Uuid,
    allow: Caps,
    deny: Caps,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    if allow.is_empty() && deny.is_empty() {
        sqlx::query(
            "DELETE FROM grant_rule WHERE channel_id = $1 \
               AND subject_kind = $2::subject_kind AND subject_id = $3",
        )
        .bind(channel_id.as_uuid())
        .bind(subject_kind.as_str())
        .bind(subject_id)
        .execute(executor)
        .await?;
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO grant_rule (channel_id, subject_kind, subject_id, allow, deny) \
         VALUES ($1, $2::subject_kind, $3, $4, $5) \
         ON CONFLICT (channel_id, subject_kind, subject_id) \
         DO UPDATE SET allow = EXCLUDED.allow, deny = EXCLUDED.deny",
    )
    .bind(channel_id.as_uuid())
    .bind(subject_kind.as_str())
    .bind(subject_id)
    .bind(allow.to_i64())
    .bind(deny.to_i64())
    .execute(executor)
    .await?;
    Ok(())
}

/// Writes or clears one grant on a shelf (§16 Q9).
pub async fn put_shelf_grant<'e, E>(
    executor: E,
    shelf_id: ShelfId,
    subject_kind: SubjectKind,
    subject_id: uuid::Uuid,
    allow: Caps,
    deny: Caps,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    if allow.is_empty() && deny.is_empty() {
        sqlx::query(
            "DELETE FROM shelf_grant WHERE shelf_id = $1 \
               AND subject_kind = $2::subject_kind AND subject_id = $3",
        )
        .bind(shelf_id.as_uuid())
        .bind(subject_kind.as_str())
        .bind(subject_id)
        .execute(executor)
        .await?;
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO shelf_grant (shelf_id, subject_kind, subject_id, allow, deny) \
         VALUES ($1, $2::subject_kind, $3, $4, $5) \
         ON CONFLICT (shelf_id, subject_kind, subject_id) \
         DO UPDATE SET allow = EXCLUDED.allow, deny = EXCLUDED.deny",
    )
    .bind(shelf_id.as_uuid())
    .bind(subject_kind.as_str())
    .bind(subject_id)
    .bind(allow.to_i64())
    .bind(deny.to_i64())
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn list_channel_grants<'e, E>(
    executor: E,
    channel_id: ChannelId,
) -> Result<Vec<StoredGrant>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows = sqlx::query(
        "SELECT subject_kind::TEXT AS sk, subject_id, allow, deny FROM grant_rule \
         WHERE channel_id = $1 ORDER BY subject_kind, subject_id",
    )
    .bind(channel_id.as_uuid())
    .fetch_all(executor)
    .await?;
    stored_from_rows(&rows)
}

pub async fn list_shelf_grants<'e, E>(
    executor: E,
    shelf_id: ShelfId,
) -> Result<Vec<StoredGrant>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows = sqlx::query(
        "SELECT subject_kind::TEXT AS sk, subject_id, allow, deny FROM shelf_grant \
         WHERE shelf_id = $1 ORDER BY subject_kind, subject_id",
    )
    .bind(shelf_id.as_uuid())
    .fetch_all(executor)
    .await?;
    stored_from_rows(&rows)
}

fn stored_from_rows(rows: &[sqlx::postgres::PgRow]) -> Result<Vec<StoredGrant>, StoreError> {
    use sqlx::Row;
    rows.iter()
        .map(|row| {
            let sk: String = row.try_get("sk")?;
            Ok(StoredGrant {
                subject_kind: SubjectKind::parse(&sk).unwrap_or(SubjectKind::Role),
                subject_id: row.try_get("subject_id")?,
                allow: caps_from_i64(row.try_get("allow")?),
                deny: caps_from_i64(row.try_get("deny")?),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(Into::into)
}

// ---------------------------------------------------------------- audit

#[derive(Debug, Clone)]
pub struct AuditRow {
    pub id: uuid::Uuid,
    pub actor_id: Option<AccountId>,
    pub action: String,
    pub target_kind: Option<String>,
    pub target_id: Option<uuid::Uuid>,
    pub detail: Option<serde_json::Value>,
    pub created_at: Timestamp,
}

/// What to record. A struct rather than eight positional arguments, four of which are
/// optional and two of which are UUID-shaped — the shape where a transposition compiles.
#[derive(Debug, Clone)]
pub struct NewAudit<'a> {
    pub space_id: SpaceId,
    pub actor_id: AccountId,
    /// Dotted and past-tense-free: `role.create`, `grant.channel`, `member.roles`.
    pub action: &'a str,
    pub target_kind: Option<&'a str>,
    pub target_id: Option<uuid::Uuid>,
    pub detail: Option<serde_json::Value>,
}

/// Records an administrative action.
///
/// Takes an executor rather than a transaction so a caller can choose: inside the
/// transaction that made the change, when the entry must not survive a rollback, or outside
/// it. Every role and grant write uses the former.
pub async fn record_audit<'e, E>(
    executor: E,
    entry: NewAudit<'_>,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO audit_entry (id, space_id, actor_id, action, target_kind, target_id, detail, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(entry.space_id.as_uuid())
    .bind(entry.actor_id.as_uuid())
    .bind(entry.action)
    .bind(entry.target_kind)
    .bind(entry.target_id)
    .bind(entry.detail)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn list_audit<'e, E>(
    executor: E,
    space_id: SpaceId,
    before: Option<Timestamp>,
    limit: i64,
) -> Result<Vec<AuditRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT id, actor_id, action, target_kind, target_id, detail, created_at \
         FROM audit_entry WHERE space_id = $1 AND ($2::TIMESTAMPTZ IS NULL OR created_at < $2) \
         ORDER BY created_at DESC LIMIT $3",
    )
    .bind(space_id.as_uuid())
    .bind(before)
    .bind(limit)
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(AuditRow {
                id: row.try_get("id")?,
                actor_id: row
                    .try_get::<Option<uuid::Uuid>, _>("actor_id")?
                    .map(AccountId::from_uuid),
                action: row.try_get("action")?,
                target_kind: row.try_get("target_kind")?,
                target_id: row.try_get("target_id")?,
                detail: row.try_get("detail")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(Into::into)
}
