//! Channels. RECON_SPEC.md §8.3, §8.6 D2.
//!
//! One table, three kinds. Rooms arrived in Phase 2, chats and threads in Phase 5, and they
//! reuse every function here — `find_channel`, the post queries, `seq` allocation, resume —
//! which is the whole point of the single-table decision (§8.6 D2).

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, PostId, ShelfId, SpaceId};

use crate::StoreError;

#[derive(Debug, Clone)]
pub struct ChannelRow {
    pub id: ChannelId,
    pub kind: String,
    pub space_id: Option<SpaceId>,
    pub shelf_id: Option<ShelfId>,
    pub parent_id: Option<ChannelId>,
    pub root_post_id: Option<PostId>,
    pub thread_access: Option<String>,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub slow_mode_secs: i32,
    pub seq_head: i64,
    pub position: Option<i32>,
    pub archived_at: Option<Timestamp>,
}

const COLUMNS: &str = "id, kind::text AS kind, space_id, shelf_id, parent_id, root_post_id, \
                       thread_access::text AS thread_access, name, topic, slow_mode_secs, \
                       seq_head, position, archived_at";

/// The same columns, qualified to `c`.
///
/// Needed by any query that joins `shelf`: both tables have `id`, `name` and `position`, so
/// the unqualified list is ambiguous and Postgres rejects it outright.
const COLUMNS_C: &str = "c.id, c.kind::text AS kind, c.space_id, c.shelf_id, c.parent_id, \
                         c.root_post_id, c.thread_access::text AS thread_access, c.name, \
                         c.topic, c.slow_mode_secs, c.seq_head, c.position, c.archived_at";

fn to_row(row: &sqlx::postgres::PgRow) -> Result<ChannelRow, StoreError> {
    use sqlx::Row;
    Ok(ChannelRow {
        id: ChannelId::from_uuid(row.try_get("id")?),
        kind: row.try_get("kind")?,
        space_id: row
            .try_get::<Option<uuid::Uuid>, _>("space_id")?
            .map(SpaceId::from_uuid),
        shelf_id: row
            .try_get::<Option<uuid::Uuid>, _>("shelf_id")?
            .map(ShelfId::from_uuid),
        parent_id: row
            .try_get::<Option<uuid::Uuid>, _>("parent_id")?
            .map(ChannelId::from_uuid),
        root_post_id: row
            .try_get::<Option<uuid::Uuid>, _>("root_post_id")?
            .map(PostId::from_uuid),
        thread_access: row.try_get("thread_access")?,
        name: row.try_get("name")?,
        topic: row.try_get("topic")?,
        slow_mode_secs: row.try_get("slow_mode_secs")?,
        seq_head: row.try_get("seq_head")?,
        position: row.try_get("position")?,
        archived_at: row.try_get("archived_at")?,
    })
}

/// A room to create.
///
/// A struct rather than a parameter list because four of the fields are identifiers and two
/// are optional: positionally, `shelf_id` and `space_id` are interchangeable to the compiler
/// and catastrophic to transpose.
#[derive(Debug, Clone)]
pub struct NewRoom<'a> {
    pub id: ChannelId,
    pub space_id: SpaceId,
    pub shelf_id: Option<ShelfId>,
    pub name: &'a str,
    pub topic: Option<&'a str>,
    pub position: i32,
}

pub async fn create_room<'e, E>(
    executor: E,
    room: NewRoom<'_>,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let NewRoom {
        id,
        space_id,
        shelf_id,
        name,
        topic,
        position,
    } = room;
    sqlx::query(
        "INSERT INTO channel (id, kind, space_id, shelf_id, name, topic, position, created_at) \
         VALUES ($1, 'room', $2, $3, $4, $5, $6, $7)",
    )
    .bind(id.as_uuid())
    .bind(space_id.as_uuid())
    .bind(shelf_id.map(ShelfId::into_uuid))
    .bind(name)
    .bind(topic)
    .bind(position)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn find_channel<'e, E>(
    executor: E,
    id: ChannelId,
) -> Result<Option<ChannelRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!("SELECT {COLUMNS} FROM channel WHERE id = $1 AND deleted_at IS NULL");
    let row = sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_row).transpose()
}

pub async fn list_rooms<'e, E>(
    executor: E,
    space_id: SpaceId,
) -> Result<Vec<ChannelRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    // Ordered by shelf position then room position, with unshelved rooms last: a client
    // should not have to re-sort, and NULLS LAST keeps loose rooms out of the middle.
    let sql = format!(
        "SELECT {COLUMNS_C} FROM channel c \
         LEFT JOIN shelf sh ON sh.id = c.shelf_id \
         WHERE c.space_id = $1 AND c.kind = 'room' AND c.deleted_at IS NULL \
         ORDER BY sh.position NULLS LAST, c.position NULLS LAST, c.created_at"
    );
    let rows = sqlx::query(&sql)
        .bind(space_id.as_uuid())
        .fetch_all(executor)
        .await?;
    rows.iter().map(to_row).collect()
}

/// Updates a room's presentation fields.
///
/// `topic` is `Option<Option<&str>>` so an explicit clear is expressible; the others cannot
/// meaningfully be cleared.
pub async fn update_channel<'e, E>(
    executor: E,
    id: ChannelId,
    name: Option<&str>,
    topic: Option<Option<&str>>,
    slow_mode_secs: Option<i32>,
    position: Option<i32>,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "UPDATE channel SET \
            name = COALESCE($2, name), \
            topic = CASE WHEN $3 THEN $4 ELSE topic END, \
            slow_mode_secs = COALESCE($5, slow_mode_secs), \
            position = COALESCE($6, position) \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id.as_uuid())
    .bind(name)
    .bind(topic.is_some())
    .bind(topic.flatten())
    .bind(slow_mode_secs)
    .bind(position)
    .execute(executor)
    .await?;
    Ok(())
}

/// Soft-deletes a channel, for the same reason spaces are soft-deleted.
pub async fn delete_channel<'e, E>(
    executor: E,
    id: ChannelId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result =
        sqlx::query("UPDATE channel SET deleted_at = $2 WHERE id = $1 AND deleted_at IS NULL")
            .bind(id.as_uuid())
            .bind(now)
            .execute(executor)
            .await?;
    Ok(result.rows_affected() == 1)
}

/// Whether an account is in a channel's explicit member list.
///
/// Meaningless for rooms, where the table is empty by design (§8.3); the resolver only asks
/// for threads and chats.
pub async fn is_channel_member<'e, E>(
    executor: E,
    channel_id: ChannelId,
    account_id: hearth_domain::ids::AccountId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query("SELECT 1 FROM channel_member WHERE channel_id = $1 AND account_id = $2")
        .bind(channel_id.as_uuid())
        .bind(account_id.as_uuid())
        .fetch_optional(executor)
        .await?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------- chats (§12.5)

/// The dedupe key for a 1:1 chat: SHA-256 over sorted participant UUID bytes.
///
/// Sorted so the key does not depend on who opened the chat, and over raw 16-byte values
/// rather than their hyphenated text, so the digest cannot change with a formatting choice.
/// Group chats are **not** deduped — two groups with the same members are two different
/// conversations, which is what people expect of a group and not of a 1:1.
#[must_use]
pub fn participant_digest(participants: &[AccountId]) -> Vec<u8> {
    use sha2::Digest as _;
    let mut sorted: Vec<[u8; 16]> = participants
        .iter()
        .map(|a| *a.as_uuid().as_bytes())
        .collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut hasher = sha2::Sha256::new();
    for id in &sorted {
        hasher.update(id);
    }
    hasher.finalize().to_vec()
}

/// Creates a chat, or returns the existing one for the same 1:1 pair.
///
/// `Ok((id, true))` means a chat was created; `Ok((id, false))` means an existing 1:1 was
/// reused. The insert into `chat_key` is what makes the dedupe race-free: two concurrent
/// opens both try it, one loses on the unique primary key, and the loser reads the winner's
/// row instead of creating a second channel.
pub async fn create_chat(
    tx: &mut sqlx::PgTransaction<'_>,
    id: ChannelId,
    participants: &[AccountId],
    now: Timestamp,
) -> Result<(ChannelId, bool), StoreError> {
    use sqlx::Row;

    let dedupe = participants.len() == 2;
    if dedupe {
        let digest = participant_digest(participants);
        if let Some(row) =
            sqlx::query("SELECT channel_id FROM chat_key WHERE participant_digest = $1")
                .bind(&digest)
                .fetch_optional(&mut **tx)
                .await?
        {
            return Ok((ChannelId::from_uuid(row.try_get("channel_id")?), false));
        }
    }

    sqlx::query("INSERT INTO channel (id, kind, created_at) VALUES ($1, 'chat', $2)")
        .bind(id.as_uuid())
        .bind(now)
        .execute(&mut **tx)
        .await?;

    for account in participants {
        sqlx::query(
            "INSERT INTO channel_member (channel_id, account_id, added_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(id.as_uuid())
        .bind(account.as_uuid())
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }

    if dedupe {
        let digest = participant_digest(participants);
        // ON CONFLICT DO NOTHING rather than a plain insert: the loser of a concurrent open
        // must not fail the whole transaction. It is detected by the row count below.
        let done = sqlx::query(
            "INSERT INTO chat_key (participant_digest, channel_id) VALUES ($1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(&digest)
        .bind(id.as_uuid())
        .execute(&mut **tx)
        .await?;
        if done.rows_affected() == 0 {
            // Someone else created this pair's chat between our SELECT and our INSERT. Their
            // channel is the real one; ours must not be left orphaned, so the caller rolls
            // back and retries. Signalled as a conflict rather than silently returning the
            // other channel, because this transaction has already written a channel row.
            return Err(StoreError::Conflict);
        }
    }

    Ok((id, true))
}

/// The chats an account participates in, most recently active first.
///
/// Ordered by `seq_head` rather than `created_at`: a chat list sorted by creation date is
/// useless after a week.
pub async fn list_chats<'e, E>(
    executor: E,
    account_id: AccountId,
) -> Result<Vec<ChannelRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "SELECT {COLUMNS_C} FROM channel c \
         JOIN channel_member cm ON cm.channel_id = c.id \
         WHERE cm.account_id = $1 AND c.kind = 'chat' AND c.deleted_at IS NULL \
         ORDER BY c.seq_head DESC, c.created_at DESC"
    );
    let rows = sqlx::query(&sql)
        .bind(account_id.as_uuid())
        .fetch_all(executor)
        .await?;
    rows.iter().map(to_row).collect()
}

/// Everyone in a channel's member list.
pub async fn channel_members<'e, E>(
    executor: E,
    channel_id: ChannelId,
) -> Result<Vec<AccountId>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT account_id FROM channel_member WHERE channel_id = $1 ORDER BY added_at, account_id",
    )
    .bind(channel_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| Ok(AccountId::from_uuid(r.try_get("account_id")?)))
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(Into::into)
}

// ---------------------------------------------------------------- threads (§12.5.1)

/// Creates a thread rooted at `root_post_id`.
///
/// The deferred `fk_channel_root_post` constraint is why this works in one transaction even
/// though the thread references a post and the post's channel references the thread's parent:
/// the FK is checked at COMMIT (see `0001_init.sql`).
/// A thread to be created.
#[derive(Debug, Clone, Copy)]
pub struct NewThread<'a> {
    pub id: ChannelId,
    pub parent_id: ChannelId,
    pub space_id: SpaceId,
    pub root_post_id: PostId,
    pub name: Option<&'a str>,
    /// `room` or `members` (§12.5.1).
    pub access: &'a str,
    /// Added to `channel_member` immediately: §12.5.1's first membership path.
    pub creator: AccountId,
}

pub async fn create_thread(
    tx: &mut sqlx::PgTransaction<'_>,
    thread: NewThread<'_>,
    now: Timestamp,
) -> Result<(), StoreError> {
    let NewThread {
        id,
        parent_id,
        space_id,
        root_post_id,
        name,
        access,
        creator,
    } = thread;

    sqlx::query(
        "INSERT INTO channel (id, kind, space_id, parent_id, root_post_id, thread_access, name, created_at) \
         VALUES ($1, 'thread', $2, $3, $4, $5::thread_access, $6, $7)",
    )
    .bind(id.as_uuid())
    .bind(space_id.as_uuid())
    .bind(parent_id.as_uuid())
    .bind(root_post_id.as_uuid())
    .bind(access)
    .bind(name)
    .bind(now)
    .execute(&mut **tx)
    .await?;

    // §12.5.1, path 1: the creator is added. For a 'members' thread this is what makes the
    // thread reachable at all by its own author.
    add_channel_member(&mut **tx, id, creator, now).await?;
    Ok(())
}

/// The thread already rooted at a post, if any.
///
/// A post has at most one thread: `ux_channel_root_post` enforces it, so "create a thread on
/// this post" is idempotent by looking here first rather than by an idempotency key.
pub async fn thread_for_post<'e, E>(
    executor: E,
    post_id: PostId,
) -> Result<Option<ChannelRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "SELECT {COLUMNS} FROM channel \
         WHERE root_post_id = $1 AND kind = 'thread' AND deleted_at IS NULL"
    );
    let row = sqlx::query(&sql)
        .bind(post_id.as_uuid())
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_row).transpose()
}

/// Threads under a room.
///
/// Returns **every** thread, including `'members'` threads the caller may not see: filtering
/// by access is the caller's job, because only the API layer can resolve capabilities. The
/// callers that forget are what §12.6's negative tests are for.
pub async fn list_threads<'e, E>(
    executor: E,
    parent_id: ChannelId,
) -> Result<Vec<ChannelRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "SELECT {COLUMNS} FROM channel \
         WHERE parent_id = $1 AND kind = 'thread' AND deleted_at IS NULL \
         ORDER BY created_at DESC"
    );
    let rows = sqlx::query(&sql)
        .bind(parent_id.as_uuid())
        .fetch_all(executor)
        .await?;
    rows.iter().map(to_row).collect()
}

/// Adds someone to a channel's member list. Idempotent.
///
/// Returns whether a row was created, so a caller can decide whether to emit an event
/// without a second query.
pub async fn add_channel_member<'e, E>(
    executor: E,
    channel_id: ChannelId,
    account_id: AccountId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query(
        "INSERT INTO channel_member (channel_id, account_id, added_at) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(channel_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn remove_channel_member<'e, E>(
    executor: E,
    channel_id: ChannelId,
    account_id: AccountId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query("DELETE FROM channel_member WHERE channel_id = $1 AND account_id = $2")
        .bind(channel_id.as_uuid())
        .bind(account_id.as_uuid())
        .execute(executor)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// Every live channel in a space — rooms and threads alike.
///
/// Search needs both kinds in one pass: [`list_rooms`] filters to `kind = 'room'`, and calling
/// [`list_threads`] per room would be one query per room. Ordering is by kind then creation so
/// the caller sees rooms before the threads hanging off them.
pub async fn channels_in_space<'e, E>(
    executor: E,
    space_id: SpaceId,
) -> Result<Vec<ChannelRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "SELECT {COLUMNS_C} FROM channel c \
         WHERE c.space_id = $1 AND c.deleted_at IS NULL AND c.kind IN ('room', 'thread') \
         ORDER BY c.kind, c.created_at"
    );
    let rows = sqlx::query(&sql)
        .bind(space_id.as_uuid())
        .fetch_all(executor)
        .await?;
    rows.iter().map(to_row).collect()
}

/// Which of these channels the account is a member of.
///
/// One query instead of one per channel, for resolving a batch of threads and chats.
pub async fn memberships_among<'e, E>(
    executor: E,
    account_id: AccountId,
    channel_ids: &[ChannelId],
) -> Result<Vec<ChannelId>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    if channel_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<uuid::Uuid> = channel_ids.iter().map(|c| *c.as_uuid()).collect();
    let rows: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT channel_id FROM channel_member WHERE account_id = $1 AND channel_id = ANY($2)",
    )
    .bind(account_id.as_uuid())
    .bind(&ids)
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(ChannelId::from_uuid).collect())
}
