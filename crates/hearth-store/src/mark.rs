//! Marks and pins. RECON_SPEC.md §8.5, §10.1.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, PostId};

use crate::StoreError;

/// One emoji on a post, with who used it.
#[derive(Debug, Clone)]
pub struct MarkSummary {
    pub emoji: String,
    pub count: i64,
    /// Whether the asking account is among them.
    pub mine: bool,
}

/// Whether anyone has already used this emoji on this post.
///
/// Drives the §8.5 add/join split, so it is read inside the same transaction as the insert —
/// read outside it, two accounts adding the same new emoji at once would both see "absent" and
/// both be charged `CH_MARK_ADD`, which is the wrong capability for the second one.
pub async fn emoji_present<'e, E>(
    executor: E,
    post_id: PostId,
    emoji: &str,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let present: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM mark WHERE post_id = $1 AND emoji = $2 LIMIT 1")
            .bind(post_id.as_uuid())
            .bind(emoji)
            .fetch_optional(executor)
            .await?;
    Ok(present.is_some())
}

/// Adds a mark. Returns false when it was already there.
pub async fn add_mark<'e, E>(
    executor: E,
    post_id: PostId,
    account_id: AccountId,
    emoji: &str,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "INSERT INTO mark (post_id, account_id, emoji, created_at)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(post_id.as_uuid())
    .bind(account_id.as_uuid())
    .bind(emoji)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Removes a mark. Returns false when it was not there.
pub async fn remove_mark<'e, E>(
    executor: E,
    post_id: PostId,
    account_id: AccountId,
    emoji: &str,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result =
        sqlx::query("DELETE FROM mark WHERE post_id = $1 AND account_id = $2 AND emoji = $3")
            .bind(post_id.as_uuid())
            .bind(account_id.as_uuid())
            .bind(emoji)
            .execute(executor)
            .await?;
    Ok(result.rows_affected() > 0)
}

/// Every emoji on one post, most used first then alphabetical.
///
/// Ordered in SQL rather than in Rust so a long reaction row paginates identically whoever
/// asks, and `mine` is computed in the same pass rather than by a second query per emoji.
pub async fn marks_for_post<'e, E>(
    executor: E,
    post_id: PostId,
    asking: AccountId,
) -> Result<Vec<MarkSummary>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT emoji, count(*) AS n, bool_or(account_id = $2) AS mine
           FROM mark WHERE post_id = $1
          GROUP BY emoji
          ORDER BY n DESC, emoji ASC",
    )
    .bind(post_id.as_uuid())
    .bind(asking.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(MarkSummary {
                emoji: r.try_get("emoji")?,
                count: r.try_get("n")?,
                mine: r.try_get("mine")?,
            })
        })
        .collect()
}

/// Marks for many posts at once, keyed by post.
///
/// A timeline page would otherwise issue one query per post. Returned as pairs rather than a
/// map so the caller decides the map type.
pub async fn marks_for_posts<'e, E>(
    executor: E,
    post_ids: &[PostId],
    asking: AccountId,
) -> Result<Vec<(PostId, MarkSummary)>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    if post_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<uuid::Uuid> = post_ids.iter().map(|p| *p.as_uuid()).collect();
    let rows = sqlx::query(
        "SELECT post_id, emoji, count(*) AS n, bool_or(account_id = $2) AS mine
           FROM mark WHERE post_id = ANY($1)
          GROUP BY post_id, emoji
          ORDER BY post_id, n DESC, emoji ASC",
    )
    .bind(&ids)
    .bind(asking.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok((
                PostId::from_uuid(r.try_get("post_id")?),
                MarkSummary {
                    emoji: r.try_get("emoji")?,
                    count: r.try_get("n")?,
                    mine: r.try_get("mine")?,
                },
            ))
        })
        .collect()
}

/// Who used one emoji on one post, oldest first, capped by the caller.
pub async fn mark_accounts<'e, E>(
    executor: E,
    post_id: PostId,
    emoji: &str,
    limit: i64,
) -> Result<Vec<AccountId>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT account_id FROM mark WHERE post_id = $1 AND emoji = $2
          ORDER BY created_at, account_id LIMIT $3",
    )
    .bind(post_id.as_uuid())
    .bind(emoji)
    .bind(limit)
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(AccountId::from_uuid).collect())
}

// ------------------------------------------------------------------ pins

/// A pinned post.
#[derive(Debug, Clone)]
pub struct PinRow {
    pub post_id: PostId,
    pub by_account_id: AccountId,
    pub created_at: Timestamp,
}

/// Pins a post. Returns false when it was already pinned.
pub async fn add_pin<'e, E>(
    executor: E,
    channel_id: ChannelId,
    post_id: PostId,
    by: AccountId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query(
        "INSERT INTO pin (channel_id, post_id, by_account_id, created_at)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(channel_id.as_uuid())
    .bind(post_id.as_uuid())
    .bind(by.as_uuid())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn remove_pin<'e, E>(
    executor: E,
    channel_id: ChannelId,
    post_id: PostId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let result = sqlx::query("DELETE FROM pin WHERE channel_id = $1 AND post_id = $2")
        .bind(channel_id.as_uuid())
        .bind(post_id.as_uuid())
        .execute(executor)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// A channel's pins, newest first.
pub async fn pins_for_channel<'e, E>(
    executor: E,
    channel_id: ChannelId,
) -> Result<Vec<PinRow>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT post_id, by_account_id, created_at FROM pin
          WHERE channel_id = $1 ORDER BY created_at DESC, post_id",
    )
    .bind(channel_id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(PinRow {
                post_id: PostId::from_uuid(r.try_get("post_id")?),
                by_account_id: AccountId::from_uuid(r.try_get("by_account_id")?),
                created_at: r.try_get("created_at")?,
            })
        })
        .collect()
}
