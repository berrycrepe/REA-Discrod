//! Blocking. RECON_SPEC.md §12.5.2.
//!
//! Directional in storage, **symmetric in effect**: one row means neither account can reach
//! the other in a 1:1 chat. Storing it directionally is what lets the blocker's own list show
//! who *they* blocked, which is the only view anyone is entitled to — §12.5.2 rule 6 forbids
//! telling the blocked account anything at all.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId};

use crate::StoreError;

/// Blocks `blocked` for `actor`. Idempotent.
pub async fn block<'e, E>(
    executor: E,
    actor: AccountId,
    blocked: AccountId,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query(
        "INSERT INTO block (account_id, blocked_id, created_at) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(actor.as_uuid())
    .bind(blocked.as_uuid())
    .bind(now)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn unblock<'e, E>(
    executor: E,
    actor: AccountId,
    blocked: AccountId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    let done = sqlx::query("DELETE FROM block WHERE account_id = $1 AND blocked_id = $2")
        .bind(actor.as_uuid())
        .bind(blocked.as_uuid())
        .execute(executor)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// Who `actor` has blocked. Never who has blocked `actor` — that view does not exist.
pub async fn list_blocked<'e, E>(
    executor: E,
    actor: AccountId,
) -> Result<Vec<(AccountId, Timestamp)>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT blocked_id, created_at FROM block WHERE account_id = $1 ORDER BY created_at DESC",
    )
    .bind(actor.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            Ok((
                AccountId::from_uuid(r.try_get("blocked_id")?),
                r.try_get("created_at")?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(Into::into)
}

/// Whether a block exists between two accounts in **either** direction.
///
/// Both orderings, because the effect is symmetric: the account that did the blocking cannot
/// message the one it blocked either. Making the blocker able to keep talking while the
/// blocked account cannot reply would be a harassment tool, not a block.
pub async fn blocked_between<'e, E>(
    executor: E,
    a: AccountId,
    b: AccountId,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT EXISTS ( \
            SELECT 1 FROM block \
             WHERE (account_id = $1 AND blocked_id = $2) \
                OR (account_id = $2 AND blocked_id = $1) \
         ) AS present",
    )
    .bind(a.as_uuid())
    .bind(b.as_uuid())
    .fetch_one(executor)
    .await?;
    Ok(row.try_get("present")?)
}

/// Whether any pair of participants in a **1:1** chat has a block between them.
///
/// Group chats are deliberately excluded by the caller, not here (§12.5.2 rule 3): enforcing
/// a posting ban inside a group would let one participant silence another for everyone, so a
/// group block is a client-side collapse and not a server-side refusal. This function is
/// written over the member list rather than taking two ids so the caller cannot accidentally
/// check only the pair it happens to know about.
pub async fn chat_has_block<'e, E>(executor: E, channel_id: ChannelId) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT EXISTS ( \
            SELECT 1 \
              FROM channel_member m1 \
              JOIN channel_member m2 \
                ON m2.channel_id = m1.channel_id AND m2.account_id <> m1.account_id \
              JOIN block b \
                ON b.account_id = m1.account_id AND b.blocked_id = m2.account_id \
             WHERE m1.channel_id = $1 \
         ) AS present",
    )
    .bind(channel_id.as_uuid())
    .fetch_one(executor)
    .await?;
    Ok(row.try_get("present")?)
}
