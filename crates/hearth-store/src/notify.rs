//! Cursors, notification preferences, mentions and the delivery queue.
//! RECON_SPEC.md §8.4, §15 Phase 6.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, PostId, RoleId, SpaceId};
use hearth_domain::notify::{Level, Pref};

use crate::StoreError;

// ------------------------------------------------------------------ cursors

#[derive(Debug, Clone)]
pub struct CursorRow {
    pub channel_id: ChannelId,
    pub read_seq: i64,
    pub mention_count: i32,
    pub updated_at: Timestamp,
}

/// Moves a cursor forward, never backward, and clears mentions up to that point.
///
/// The max-merge is done **in SQL** rather than read-modify-write, so two devices reporting
/// concurrently cannot interleave into a lost update. `GREATEST` is the whole mechanism;
/// [`hearth_domain::cursor::merge`] states the same rule for callers that need to reason about
/// it without a database.
///
/// `mention_count` is reset to zero only when the cursor actually advances to or past the
/// channel head — a partial read should not clear a badge for messages still unread. Returns
/// the row as it now stands.
pub async fn advance_cursor<'e, E>(
    executor: E,
    account_id: AccountId,
    channel_id: ChannelId,
    read_seq: i64,
    seq_head: i64,
    now: Timestamp,
) -> Result<CursorRow, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "INSERT INTO cursor (account_id, channel_id, read_seq, mention_count, updated_at)
         -- A brand-new cursor has counted no mentions, whatever position it starts at.
         VALUES ($1, $2, $3, 0, $5)
         ON CONFLICT (account_id, channel_id) DO UPDATE
            SET read_seq = GREATEST(cursor.read_seq, EXCLUDED.read_seq),
                mention_count = CASE
                    WHEN GREATEST(cursor.read_seq, EXCLUDED.read_seq) >= $4 THEN 0
                    ELSE cursor.mention_count
                END,
                updated_at = EXCLUDED.updated_at
         RETURNING channel_id, read_seq, mention_count, updated_at",
    )
    .bind(account_id.as_uuid())
    .bind(channel_id.as_uuid())
    .bind(read_seq)
    .bind(seq_head)
    .bind(now)
    .fetch_one(executor)
    .await?;
    Ok(CursorRow {
        channel_id: ChannelId::from_uuid(row.try_get("channel_id")?),
        read_seq: row.try_get("read_seq")?,
        mention_count: row.try_get("mention_count")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Every cursor for one account. Filtering by visibility is the API's job (§12.6 rule 8).
pub async fn cursors_for<'e, E>(
    executor: E,
    account_id: AccountId,
) -> Result<Vec<CursorRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT channel_id, read_seq, mention_count, updated_at
           FROM cursor WHERE account_id = $1 ORDER BY updated_at DESC",
    )
    .bind(account_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(CursorRow {
                channel_id: ChannelId::from_uuid(r.try_get("channel_id")?),
                read_seq: r.try_get("read_seq")?,
                mention_count: r.try_get("mention_count")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .collect()
}

/// Bumps `mention_count` for one account in one channel, creating the row if needed.
///
/// `read_seq` defaults to 0 on insert rather than to the current head: a mention that arrives
/// for someone with no cursor means they have read nothing here, not everything.
pub async fn increment_mentions<'e, E>(
    executor: E,
    account_id: AccountId,
    channel_id: ChannelId,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO cursor (account_id, channel_id, read_seq, mention_count, updated_at)
         VALUES ($1, $2, 0, 1, $3)
         ON CONFLICT (account_id, channel_id) DO UPDATE
            SET mention_count = cursor.mention_count + 1, updated_at = EXCLUDED.updated_at",
    )
    .bind(account_id.as_uuid())
    .bind(channel_id.as_uuid())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ preferences

fn pref_from_row(row: &sqlx::postgres::PgRow) -> Result<Pref, StoreError> {
    use sqlx::Row;
    let level: Option<String> = row.try_get("level")?;
    Ok(Pref {
        // A level that does not parse is treated as unset rather than as an error: the column
        // is an enum, so this can only happen mid-migration, and failing a read is worse.
        level: level.as_deref().and_then(Level::parse),
        suppress_broadcast: row.try_get("suppress_broadcast")?,
        suppress_roles: row.try_get("suppress_roles")?,
        muted_until: row.try_get("muted_until")?,
    })
}

/// The three scopes that apply to one channel, broadest first, ready for
/// [`hearth_domain::notify::resolve`].
///
/// One query rather than three. A chat has no space, so `space_id` is optional and its slot
/// comes back as `None`.
pub async fn prefs_for_channel<'e, E>(
    executor: E,
    account_id: AccountId,
    space_id: Option<SpaceId>,
    channel_id: ChannelId,
) -> Result<[Option<Pref>; 3], StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT scope_kind::text AS scope_kind, scope_id, level::text AS level,
                suppress_broadcast, suppress_roles, muted_until
           FROM notify_pref
          WHERE account_id = $1
            AND ( (scope_kind = 'global')
               OR (scope_kind = 'space'   AND scope_id = $2)
               OR (scope_kind = 'channel' AND scope_id = $3) )",
    )
    .bind(account_id.as_uuid())
    .bind(space_id.map(|s| *s.as_uuid()))
    .bind(channel_id.as_uuid())
    .fetch_all(executor)
    .await?;

    let mut out: [Option<Pref>; 3] = [None, None, None];
    for row in &rows {
        let kind: String = row.try_get("scope_kind")?;
        let slot = match kind.as_str() {
            "global" => 0,
            "space" => 1,
            _ => 2,
        };
        out[slot] = Some(pref_from_row(row)?);
    }
    Ok(out)
}

/// Writes one preference row. A fully-unset preference deletes it rather than storing a no-op.
pub async fn put_pref<'e, E>(
    executor: E,
    account_id: AccountId,
    scope_kind: &str,
    scope_id: Option<uuid::Uuid>,
    pref: &Pref,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    if pref.level.is_none()
        && pref.suppress_broadcast.is_none()
        && pref.suppress_roles.is_none()
        && pref.muted_until.is_none()
    {
        sqlx::query(
            "DELETE FROM notify_pref WHERE account_id = $1 AND scope_kind = $2::notify_scope
               AND scope_id IS NOT DISTINCT FROM $3",
        )
        .bind(account_id.as_uuid())
        .bind(scope_kind)
        .bind(scope_id)
        .execute(executor)
        .await?;
        return Ok(());
    }

    // `notify_pref` has **no primary key**: the global scope stores `scope_id IS NULL`, and a
    // primary key would force it NOT NULL. Uniqueness comes instead from two *partial* unique
    // indexes created in 0001, `ux_notify_pref` (scope_id IS NOT NULL) and
    // `ux_notify_pref_global` (scope_id IS NULL).
    //
    // That is why this is two statements rather than one. A partial unique index can only
    // serve as an `ON CONFLICT` arbiter when the statement repeats its predicate, and the two
    // predicates are mutually exclusive, so no single `ON CONFLICT` clause can name both. An
    // `ON CONFLICT (account_id, scope_kind, scope_id)` with no `WHERE` matches neither index
    // and fails outright — which is exactly what it did.
    let sql = if scope_id.is_some() {
        "INSERT INTO notify_pref
            (account_id, scope_kind, scope_id, level, suppress_broadcast, suppress_roles,
             muted_until)
         VALUES ($1, $2::notify_scope, $3, $4::notify_level, $5, $6, $7)
         ON CONFLICT (account_id, scope_kind, scope_id) WHERE scope_id IS NOT NULL DO UPDATE
            SET level = COALESCE($4::notify_level, notify_pref.level),
                suppress_broadcast = COALESCE($5, notify_pref.suppress_broadcast),
                suppress_roles = COALESCE($6, notify_pref.suppress_roles),
                muted_until = $7"
    } else {
        "INSERT INTO notify_pref
            (account_id, scope_kind, scope_id, level, suppress_broadcast, suppress_roles,
             muted_until)
         VALUES ($1, $2::notify_scope, $3, $4::notify_level, $5, $6, $7)
         ON CONFLICT (account_id) WHERE scope_id IS NULL DO UPDATE
            SET level = COALESCE($4::notify_level, notify_pref.level),
                suppress_broadcast = COALESCE($5, notify_pref.suppress_broadcast),
                suppress_roles = COALESCE($6, notify_pref.suppress_roles),
                muted_until = $7"
    };
    sqlx::query(sql)
        .bind(account_id.as_uuid())
        .bind(scope_kind)
        .bind(scope_id)
        .bind(pref.level.map(|l| l.as_str()))
        .bind(pref.suppress_broadcast)
        .bind(pref.suppress_roles)
        .bind(pref.muted_until)
        .execute(executor)
        .await?;
    Ok(())
}

/// Every preference row for one account.
pub async fn prefs_for_account<'e, E>(
    executor: E,
    account_id: AccountId,
) -> Result<Vec<(String, Option<uuid::Uuid>, Pref)>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT scope_kind::text AS scope_kind, scope_id, level::text AS level,
                suppress_broadcast, suppress_roles, muted_until
           FROM notify_pref WHERE account_id = $1 ORDER BY scope_kind, scope_id",
    )
    .bind(account_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok((
                r.try_get("scope_kind")?,
                r.try_get("scope_id")?,
                pref_from_row(r)?,
            ))
        })
        .collect()
}

// ------------------------------------------------------------------ mentions

/// Records what a post mentions. Idempotent, so re-running a post's fan-out is safe.
pub async fn record_mentions(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    post_id: PostId,
    mentions: &hearth_domain::mention::Mentions,
) -> Result<(), StoreError> {
    for account in &mentions.accounts {
        insert_mention(tx, post_id, "account", Some(*account.as_uuid())).await?;
    }
    for role in &mentions.roles {
        insert_mention(tx, post_id, "role", Some(*role.as_uuid())).await?;
    }
    for channel in &mentions.channels {
        insert_mention(tx, post_id, "channel", Some(*channel.as_uuid())).await?;
    }
    if mentions.broadcast {
        insert_mention(tx, post_id, "broadcast", None).await?;
    }
    Ok(())
}

async fn insert_mention(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    post_id: PostId,
    kind: &str,
    target: Option<uuid::Uuid>,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO post_mention (post_id, target_kind, target_id)
         VALUES ($1, $2::mention_kind, $3) ON CONFLICT DO NOTHING",
    )
    .bind(post_id.as_uuid())
    .bind(kind)
    .bind(target)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// What a post mentions, read back.
#[derive(Debug, Clone, Default)]
pub struct StoredMentions {
    pub accounts: Vec<AccountId>,
    pub roles: Vec<RoleId>,
    pub broadcast: bool,
}

pub async fn mentions_of<'e, E>(executor: E, post_id: PostId) -> Result<StoredMentions, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT target_kind::text AS k, target_id FROM post_mention WHERE post_id = $1",
    )
    .bind(post_id.as_uuid())
    .fetch_all(executor)
    .await?;
    let mut out = StoredMentions::default();
    for row in &rows {
        let kind: String = row.try_get("k")?;
        let target: Option<uuid::Uuid> = row.try_get("target_id")?;
        match (kind.as_str(), target) {
            ("account", Some(id)) => out.accounts.push(AccountId::from_uuid(id)),
            ("role", Some(id)) => out.roles.push(RoleId::from_uuid(id)),
            ("broadcast", _) => out.broadcast = true,
            _ => {}
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ delivery queue

/// A queued notification.
#[derive(Debug, Clone)]
pub struct JobRow {
    pub post_id: PostId,
    pub account_id: AccountId,
    pub channel_id: ChannelId,
    pub is_mention: bool,
    pub attempts: i32,
}

/// Enqueues one job. Returns false when one already existed for this (post, account).
///
/// Idempotent **production**: the primary key is the pair, so a retried fan-out cannot
/// double-send even if the consumer is careless.
pub async fn enqueue<'e, E>(
    executor: E,
    post_id: PostId,
    account_id: AccountId,
    channel_id: ChannelId,
    is_mention: bool,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "INSERT INTO notify_job
            (post_id, account_id, channel_id, is_mention, run_after, created_at)
         VALUES ($1, $2, $3, $4, $5, $5) ON CONFLICT DO NOTHING",
    )
    .bind(post_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(channel_id.as_uuid())
    .bind(is_mention)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Claims up to `limit` eligible jobs, skipping any another worker holds.
///
/// `FOR UPDATE SKIP LOCKED` means two workers never take the same job, and `attempts` is
/// bumped as part of claiming so a worker that dies mid-delivery leaves evidence rather than
/// a job that looks untouched.
pub async fn claim(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    limit: i64,
    now: Timestamp,
) -> Result<Vec<JobRow>, StoreError> {
    use sqlx::Row;
    let rows = sqlx::query(
        "WITH claimed AS (
            SELECT post_id, account_id FROM notify_job
             WHERE delivered_at IS NULL AND run_after <= $2
             ORDER BY run_after, created_at
             LIMIT $1 FOR UPDATE SKIP LOCKED
         )
         UPDATE notify_job j SET attempts = j.attempts + 1
           FROM claimed c
          WHERE j.post_id = c.post_id AND j.account_id = c.account_id
         RETURNING j.post_id, j.account_id, j.channel_id, j.is_mention, j.attempts",
    )
    .bind(limit)
    .bind(now)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(JobRow {
                post_id: PostId::from_uuid(r.try_get("post_id")?),
                account_id: AccountId::from_uuid(r.try_get("account_id")?),
                channel_id: ChannelId::from_uuid(r.try_get("channel_id")?),
                is_mention: r.try_get("is_mention")?,
                attempts: r.try_get("attempts")?,
            })
        })
        .collect()
}

/// Marks a job delivered. Returns false when it was already delivered — which is how a
/// redelivery is refused rather than merely discouraged.
pub async fn mark_delivered<'e, E>(
    executor: E,
    post_id: PostId,
    account_id: AccountId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "UPDATE notify_job SET delivered_at = $3
          WHERE post_id = $1 AND account_id = $2 AND delivered_at IS NULL",
    )
    .bind(post_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Pushes a failed job out for a later attempt.
pub async fn defer<'e, E>(
    executor: E,
    post_id: PostId,
    account_id: AccountId,
    run_after: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query("UPDATE notify_job SET run_after = $3 WHERE post_id = $1 AND account_id = $2")
        .bind(post_id.as_uuid())
        .bind(account_id.as_uuid())
        .bind(run_after)
        .execute(executor)
        .await?;
    Ok(())
}

/// Undelivered jobs for one account, for a client fetching its backlog.
pub async fn pending_for<'e, E>(
    executor: E,
    account_id: AccountId,
    limit: i64,
) -> Result<Vec<JobRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT post_id, account_id, channel_id, is_mention, attempts FROM notify_job
          WHERE account_id = $1 AND delivered_at IS NULL
          ORDER BY created_at DESC LIMIT $2",
    )
    .bind(account_id.as_uuid())
    .bind(limit)
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(JobRow {
                post_id: PostId::from_uuid(r.try_get("post_id")?),
                account_id: AccountId::from_uuid(r.try_get("account_id")?),
                channel_id: ChannelId::from_uuid(r.try_get("channel_id")?),
                is_mention: r.try_get("is_mention")?,
                attempts: r.try_get("attempts")?,
            })
        })
        .collect()
}

/// Members of a space who might want every post in this channel.
///
/// Deliberately a **superset**: it returns anyone with an explicit `all` at any of the three
/// scopes, without working out whether a more specific scope overrides it. The caller
/// re-resolves each candidate properly through [`hearth_domain::notify::decide`], so an extra
/// candidate costs one resolution and a missing one costs a lost notification. Getting that
/// asymmetry the wrong way round is how notification systems quietly break.
///
/// Rooms default to `mentions` (see the API's `default_level`), so in practice this returns
/// only the people who went and asked for everything.
pub async fn accounts_wanting_all<'e, E>(
    executor: E,
    space_id: SpaceId,
    channel_id: ChannelId,
) -> Result<Vec<AccountId>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT m.account_id
           FROM membership m
           JOIN notify_pref p ON p.account_id = m.account_id
          WHERE m.space_id = $1
            AND p.level = 'all'
            AND ( p.scope_kind = 'global'
               OR (p.scope_kind = 'space'   AND p.scope_id = $1)
               OR (p.scope_kind = 'channel' AND p.scope_id = $2) )",
    )
    .bind(space_id.as_uuid())
    .bind(channel_id.as_uuid())
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(AccountId::from_uuid).collect())
}
