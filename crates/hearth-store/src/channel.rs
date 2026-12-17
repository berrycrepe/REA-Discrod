//! Channels. RECON_SPEC.md §8.3, §8.6 D2.
//!
//! One table, three kinds. Phase 2 creates only rooms; threads and chats arrive in Phase 5
//! and reuse every function here, which is the whole point of the single-table decision.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{ChannelId, PostId, ShelfId, SpaceId};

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
