//! Posts. RECON_SPEC.md §8.2, §8.3, §13.4.
//!
//! # Ordering
//!
//! `post.seq` is per-channel, server-assigned, dense and gapless, and is the sort key, the
//! pagination key and the resume key. It is allocated by incrementing `channel.seq_head`
//! inside the insert transaction, which takes a row lock on the channel for the rest of that
//! transaction. Two concurrent posts to one channel therefore serialize and receive adjacent
//! sequence numbers; two posts to different channels do not contend at all.
//!
//! This is what makes pagination stable under concurrent insertion. Ordering by `created_at`
//! would depend on a clock, and offset pagination would skip or repeat rows whenever
//! something was inserted between two page fetches — which is why §10.1 forbids it outright.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, PostId};

use crate::StoreError;

#[derive(Debug, Clone)]
pub struct PostRow {
    pub id: PostId,
    pub channel_id: ChannelId,
    pub seq: i64,
    pub author_id: Option<AccountId>,
    pub kind: String,
    pub body: Option<String>,
    pub reply_to_id: Option<PostId>,
    pub reply_pings: bool,
    pub created_at: Timestamp,
    pub edited_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

const COLUMNS: &str = "id, channel_id, seq, author_id, kind::text AS kind, body, reply_to_id, \
                       reply_pings, created_at, edited_at, deleted_at";

fn to_row(row: &sqlx::postgres::PgRow) -> Result<PostRow, StoreError> {
    use sqlx::Row;
    Ok(PostRow {
        id: PostId::from_uuid(row.try_get("id")?),
        channel_id: ChannelId::from_uuid(row.try_get("channel_id")?),
        seq: row.try_get("seq")?,
        author_id: row
            .try_get::<Option<uuid::Uuid>, _>("author_id")?
            .map(AccountId::from_uuid),
        kind: row.try_get("kind")?,
        body: row.try_get("body")?,
        reply_to_id: row
            .try_get::<Option<uuid::Uuid>, _>("reply_to_id")?
            .map(PostId::from_uuid),
        reply_pings: row.try_get("reply_pings")?,
        created_at: row.try_get("created_at")?,
        edited_at: row.try_get("edited_at")?,
        deleted_at: row.try_get("deleted_at")?,
    })
}

/// What happened when a post was submitted.
#[derive(Debug, Clone)]
pub enum CreateOutcome {
    /// A new post. The caller must emit its event before committing.
    Created(PostRow),
    /// This exact submission has already been accepted; the stored post is returned
    /// unchanged and **no new event is emitted**, because nothing changed.
    Replayed(PostRow),
    /// The same idempotency key was reused with a different body. §13.4 treats this as a
    /// client bug rather than a retry, because silently accepting either body would make the
    /// outcome depend on which request arrived first.
    Mismatch(PostRow),
}

/// Inserts a post, allocating its `seq`.
///
/// Takes a transaction, not an executor: the `seq` allocation, the insert and the caller's
/// `event` append must be one atomic unit (§9's transactional outbox). Splitting them is the
/// failure the outbox pattern exists to prevent.
/// A post to create.
///
/// A struct for the same reason as [`crate::channel::NewRoom`]: `id`, `channel_id`,
/// `author_id`, `reply_to_id` and `idem_key` are all UUID-shaped, and nothing but the field
/// name distinguishes them.
#[derive(Debug, Clone)]
pub struct NewPost<'a> {
    pub id: PostId,
    pub channel_id: ChannelId,
    pub author_id: AccountId,
    pub body: &'a str,
    pub reply_to_id: Option<PostId>,
    pub reply_pings: bool,
    pub idem_key: uuid::Uuid,
}

pub async fn create_post(
    tx: &mut sqlx::PgTransaction<'_>,
    post: NewPost<'_>,
    now: Timestamp,
) -> Result<CreateOutcome, StoreError> {
    use sqlx::Row;

    let NewPost {
        id,
        channel_id,
        author_id,
        body,
        reply_to_id,
        reply_pings,
        idem_key,
    } = post;

    // Check for a replay before allocating a sequence number. Allocating first would burn a
    // `seq` on every duplicate, leaving gaps in a counter that clients use for resume and
    // whose density is the reason it exists.
    if let Some(existing) = find_by_idem(&mut **tx, channel_id, author_id, idem_key).await? {
        return Ok(if existing.body.as_deref() == Some(body) {
            CreateOutcome::Replayed(existing)
        } else {
            CreateOutcome::Mismatch(existing)
        });
    }

    // Locks the channel row for the rest of the transaction, which is what serializes
    // concurrent posts to this channel and makes `seq` dense.
    let seq: i64 = sqlx::query(
        "UPDATE channel SET seq_head = seq_head + 1 \
         WHERE id = $1 AND deleted_at IS NULL RETURNING seq_head",
    )
    .bind(channel_id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound)?
    .try_get("seq_head")?;

    let inserted = sqlx::query(
        "INSERT INTO post (id, channel_id, seq, author_id, body, reply_to_id, reply_pings, \
                           idem_key, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id.as_uuid())
    .bind(channel_id.as_uuid())
    .bind(seq)
    .bind(author_id.as_uuid())
    .bind(body)
    .bind(reply_to_id.map(PostId::into_uuid))
    .bind(reply_pings)
    .bind(idem_key)
    .bind(now)
    .execute(&mut **tx)
    .await;

    if let Err(sqlx::Error::Database(db)) = &inserted {
        if db.is_unique_violation() {
            // Lost a race with a concurrent identical submission: the pre-check above found
            // nothing, but the other transaction committed first. Report it as the replay it
            // is rather than as a 500. The burnt `seq` is rolled back with this transaction.
            if let Some(existing) = find_by_idem(&mut **tx, channel_id, author_id, idem_key).await?
            {
                return Ok(if existing.body.as_deref() == Some(body) {
                    CreateOutcome::Replayed(existing)
                } else {
                    CreateOutcome::Mismatch(existing)
                });
            }
        }
    }
    inserted?;

    Ok(CreateOutcome::Created(PostRow {
        id,
        channel_id,
        seq,
        author_id: Some(author_id),
        kind: "user".to_owned(),
        body: Some(body.to_owned()),
        reply_to_id,
        reply_pings,
        created_at: now,
        edited_at: None,
        deleted_at: None,
    }))
}

async fn find_by_idem<'e, E>(
    executor: E,
    channel_id: ChannelId,
    author_id: AccountId,
    idem_key: uuid::Uuid,
) -> Result<Option<PostRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "SELECT {COLUMNS} FROM post \
         WHERE channel_id = $1 AND author_id = $2 AND idem_key = $3"
    );
    let row = sqlx::query(&sql)
        .bind(channel_id.as_uuid())
        .bind(author_id.as_uuid())
        .bind(idem_key)
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_row).transpose()
}

pub async fn find_post<'e, E>(executor: E, id: PostId) -> Result<Option<PostRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!("SELECT {COLUMNS} FROM post WHERE id = $1");
    let row = sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_row).transpose()
}

/// A page of posts, always returned oldest-first regardless of which direction it was read in.
///
/// Normalising the order here means a client renders every page the same way; returning
/// `before` pages reversed would push that detail onto every caller.
#[derive(Debug, Clone)]
pub struct Page {
    pub posts: Vec<PostRow>,
    /// `seq` to pass as the next `before`, or `None` at the start of the channel.
    pub next_before: Option<i64>,
}

/// Reads the page of posts immediately older than `before`, or the newest page when `None`.
///
/// Deleted posts are included as tombstones with `body = NULL`, deliberately: removing them
/// would leave holes in a dense sequence and a client would not be able to tell a deletion
/// from a page it had failed to fetch.
pub async fn page_before<'e, E>(
    executor: E,
    channel_id: ChannelId,
    before: Option<i64>,
    limit: i64,
) -> Result<Page, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let limit = limit.clamp(1, 100);
    let sql = format!(
        "SELECT {COLUMNS} FROM post \
         WHERE channel_id = $1 AND ($2::bigint IS NULL OR seq < $2) \
         ORDER BY seq DESC LIMIT $3"
    );
    let rows = sqlx::query(&sql)
        .bind(channel_id.as_uuid())
        .bind(before)
        .bind(limit)
        .fetch_all(executor)
        .await?;
    let mut posts: Vec<PostRow> = rows.iter().map(to_row).collect::<Result<_, _>>()?;
    posts.reverse();
    // Only offer a next cursor when the page was full. A short page means the channel's
    // beginning was reached, and handing back a cursor would invite one more empty round-trip.
    let next_before = if posts.len() as i64 == limit {
        posts.first().map(|p| p.seq)
    } else {
        None
    };
    Ok(Page { posts, next_before })
}

/// Reads a window centred on `around`, for jumping to a quoted or searched post.
///
/// Fetches both halves in one statement so the window cannot straddle a concurrent insert and
/// come back with a gap or a duplicate in the middle.
pub async fn page_around<'e, E>(
    executor: E,
    channel_id: ChannelId,
    around: i64,
    limit: i64,
) -> Result<Page, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let limit = limit.clamp(1, 100);
    let half = (limit / 2).max(1);
    let sql = format!(
        "SELECT * FROM ( \
            (SELECT {COLUMNS} FROM post WHERE channel_id = $1 AND seq <= $2 \
             ORDER BY seq DESC LIMIT $3) \
            UNION ALL \
            (SELECT {COLUMNS} FROM post WHERE channel_id = $1 AND seq > $2 \
             ORDER BY seq ASC LIMIT $4) \
         ) w ORDER BY seq"
    );
    let rows = sqlx::query(&sql)
        .bind(channel_id.as_uuid())
        .bind(around)
        .bind(half + 1)
        .bind(half)
        .fetch_all(executor)
        .await?;
    let posts: Vec<PostRow> = rows.iter().map(to_row).collect::<Result<_, _>>()?;
    let next_before = posts.first().map(|p| p.seq).filter(|seq| *seq > 1);
    Ok(Page { posts, next_before })
}

/// Edits a post's body. Returns `None` if there is nothing to edit.
pub async fn edit_post<'e, E>(
    executor: E,
    id: PostId,
    body: &str,
    now: Timestamp,
) -> Result<Option<PostRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "UPDATE post SET body = $2, edited_at = $3 \
         WHERE id = $1 AND deleted_at IS NULL RETURNING {COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(id.as_uuid())
        .bind(body)
        .bind(now)
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_row).transpose()
}

/// Soft-deletes a post, clearing its body.
///
/// The row survives so the channel's `seq` stays dense; the body is cleared because a
/// deletion that leaves the text in the database is not a deletion in any sense a user would
/// accept. `deleted_by_id` is recorded so moderation is auditable.
pub async fn delete_post<'e, E>(
    executor: E,
    id: PostId,
    by: AccountId,
    now: Timestamp,
) -> Result<Option<PostRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let sql = format!(
        "UPDATE post SET body = NULL, deleted_at = $3, deleted_by_id = $2 \
         WHERE id = $1 AND deleted_at IS NULL RETURNING {COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(id.as_uuid())
        .bind(by.as_uuid())
        .bind(now)
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_row).transpose()
}
