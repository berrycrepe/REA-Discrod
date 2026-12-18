//! Transactional outbox. RECON_SPEC.md §9, §13.
//!
//! Every state change that clients must learn about writes an `event` row **in the same
//! transaction as the change itself**. Publishing to the bus happens after the commit and is
//! allowed to fail: the `event` table is the durable record, and a client that missed a
//! publish recovers by resuming from its last `seq` (§13).
//!
//! The alternative — publish inside the transaction — is worse in both directions. A publish
//! that succeeds before a rollback announces something that never happened; a publish that
//! fails after a commit either loses the notification or, if it fails the request, reports a
//! failure for work that was in fact done.

use hearth_domain::clock::Timestamp;

use crate::StoreError;

/// Which stream an event belongs to.
///
/// Mirrors the `stream_kind` enum. Clients subscribe per stream and resume per stream, so
/// the choice here decides who hears about a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Space,
    Channel,
    Account,
}

impl StreamKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Space => "space",
            Self::Channel => "channel",
            Self::Account => "account",
        }
    }
}

/// An event appended to a stream.
#[derive(Debug, Clone)]
pub struct Appended {
    pub seq: i64,
}

/// Appends an event, allocating the stream's next sequence number.
///
/// Must be called inside the same transaction as the change it describes. The signature takes
/// a transaction rather than an executor for exactly that reason: an `event` row written on a
/// pool connection would be a separate transaction, which is the bug this module exists to
/// prevent.
///
/// The `UPDATE ... RETURNING` holds a row lock on the stream for the remainder of the
/// transaction, so appends to one stream serialize and appends to different streams do not.
pub async fn append(
    tx: &mut sqlx::PgTransaction<'_>,
    kind: StreamKind,
    stream_id: uuid::Uuid,
    event_kind: &str,
    payload: serde_json::Value,
    now: Timestamp,
) -> Result<Appended, StoreError> {
    use sqlx::Row;

    // Upsert-then-increment in one statement. `ON CONFLICT DO UPDATE` is what makes the first
    // event on a stream and the thousandth take the identical path; creating the counter row
    // when the stream is created instead would mean every stream-creating code path has to
    // remember to do it, and one of them eventually would not.
    let seq: i64 = sqlx::query(
        "INSERT INTO stream_head (stream_kind, stream_id, head) \
         VALUES ($1::stream_kind, $2, 1) \
         ON CONFLICT (stream_kind, stream_id) \
         DO UPDATE SET head = stream_head.head + 1 \
         RETURNING head",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .fetch_one(&mut **tx)
    .await?
    .try_get("head")?;

    sqlx::query(
        "INSERT INTO event (stream_kind, stream_id, seq, kind, payload, created_at) \
         VALUES ($1::stream_kind, $2, $3, $4, $5, $6)",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .bind(seq)
    .bind(event_kind)
    .bind(payload)
    .bind(now)
    .execute(&mut **tx)
    .await?;

    Ok(Appended { seq })
}

/// Reads a stream's events after `after_seq`, for resume (§13).
pub async fn read_after<'e, E>(
    executor: E,
    kind: StreamKind,
    stream_id: uuid::Uuid,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<(i64, String, serde_json::Value)>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT seq, kind, payload FROM event \
         WHERE stream_kind = $1::stream_kind AND stream_id = $2 AND seq > $3 \
         ORDER BY seq LIMIT $4",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .bind(after_seq)
    .bind(limit.clamp(1, 1000))
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| Ok((r.try_get("seq")?, r.try_get("kind")?, r.try_get("payload")?)))
        .collect()
}

/// An event read back out of the log, for publishing.
#[derive(Debug, Clone)]
pub struct PendingEvent {
    pub stream_kind: StreamKind,
    pub stream_id: uuid::Uuid,
    pub seq: i64,
    pub kind: String,
    pub payload: serde_json::Value,
    pub created_at: Timestamp,
}

impl StreamKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "space" => Some(Self::Space),
            "channel" => Some(Self::Channel),
            "account" => Some(Self::Account),
            _ => None,
        }
    }
}

/// Events committed but not yet confirmed published, oldest first within each stream.
///
/// Drives from `stream_head`, which holds one row per stream, rather than scanning the
/// partitioned event log: the question "which streams are behind" is answered by comparing two
/// small tables, and only then are the events themselves fetched.
///
/// Ordered by `(stream_kind, stream_id, seq)` so a caller publishing in the returned order
/// never delivers seq 6 before seq 5 on the same stream. Across streams the order is
/// arbitrary, which is correct — §13.1 sequences per stream and makes no cross-stream promise.
pub async fn unpublished<'e, E>(executor: E, limit: i64) -> Result<Vec<PendingEvent>, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row as _;
    let rows = sqlx::query(
        "SELECT e.stream_kind::TEXT AS stream_kind, e.stream_id, e.seq, e.kind, e.payload,
                e.created_at
           FROM stream_head h
           LEFT JOIN outbox_cursor c
                  ON c.stream_kind = h.stream_kind AND c.stream_id = h.stream_id
           JOIN event e
                  ON e.stream_kind = h.stream_kind AND e.stream_id = h.stream_id
                 AND e.seq > COALESCE(c.published_seq, 0)
          WHERE h.head > COALESCE(c.published_seq, 0)
          ORDER BY e.stream_kind, e.stream_id, e.seq
          LIMIT $1",
    )
    .bind(limit)
    .fetch_all(executor)
    .await?;

    rows.iter()
        .map(|row| {
            let raw: String = row.try_get("stream_kind")?;
            Ok(PendingEvent {
                // An unrecognised stream kind is schema drift, not a missing row. Skipping it
                // silently would strand every event on that stream forever.
                stream_kind: StreamKind::parse(&raw).ok_or_else(|| {
                    StoreError::Database(sqlx::Error::Decode(
                        format!("unknown stream_kind: {raw}").into(),
                    ))
                })?,
                stream_id: row.try_get("stream_id")?,
                seq: row.try_get("seq")?,
                kind: row.try_get("kind")?,
                payload: row.try_get("payload")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect()
}

/// Records that a stream is published up to `seq`.
///
/// `GREATEST` rather than a plain assignment, so two workers racing cannot move a stream's
/// watermark *backwards* and cause a replay. A replay would be survivable — delivery is
/// at-least-once by design (§13) and clients dedupe by seq — but a watermark that can regress
/// turns a transient double-publish into a permanent one.
pub async fn mark_published<'e, E>(
    executor: E,
    kind: StreamKind,
    stream_id: uuid::Uuid,
    seq: i64,
    now: Timestamp,
) -> Result<(), StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO outbox_cursor (stream_kind, stream_id, published_seq, updated_at)
         VALUES ($1::stream_kind, $2, $3, $4)
         ON CONFLICT (stream_kind, stream_id) DO UPDATE
            SET published_seq = GREATEST(outbox_cursor.published_seq, EXCLUDED.published_seq),
                updated_at = EXCLUDED.updated_at",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .bind(seq)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(())
}

/// How far a stream has been published. For tests and for operational inspection.
pub async fn published_seq<'e, E>(
    executor: E,
    kind: StreamKind,
    stream_id: uuid::Uuid,
) -> Result<i64, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row as _;
    let row = sqlx::query(
        "SELECT published_seq FROM outbox_cursor WHERE stream_kind = $1::stream_kind
          AND stream_id = $2",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .fetch_optional(executor)
    .await?;
    Ok(match row {
        Some(r) => r.try_get("published_seq")?,
        None => 0,
    })
}

/// Advances the watermark **only if this seq is the next one**, after a successful inline
/// publish. RECON_SPEC.md §9.3.
///
/// The conditional is the whole point. A handler publishes after its commit, and two
/// concurrent posts in one channel can finish their publishes in either order — seq 5's
/// publish may land before seq 4's. An unconditional advance would move the watermark to 5
/// and strand seq 4 as published-forever, which is the one failure the log exists to prevent.
/// Requiring contiguity means an out-of-order inline publish simply does not advance anything
/// and the worker picks the stream up instead. The cost is a duplicate for those events, which
/// at-least-once delivery already requires clients to tolerate (§13.1); the alternative is a
/// lost event, which it does not.
///
/// Returns whether the watermark moved. A `false` is ordinary, not an error.
///
/// # Errors
/// Database failures.
pub async fn mark_published_inline<'e, E>(
    executor: E,
    kind: StreamKind,
    stream_id: uuid::Uuid,
    seq: i64,
    now: Timestamp,
) -> Result<bool, StoreError>
where
    E: sqlx::PgExecutor<'e> + Copy,
{
    let updated = sqlx::query(
        "UPDATE outbox_cursor
            SET published_seq = $3, updated_at = $4
          WHERE stream_kind = $1::stream_kind
            AND stream_id = $2
            AND published_seq = $3 - 1",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .bind(seq)
    .bind(now)
    .execute(executor)
    .await?;
    if updated.rows_affected() == 1 {
        return Ok(true);
    }

    // No row yet. Only seq 1 may create one: inserting at a higher seq would declare
    // everything below it published without anything having published it.
    if seq != 1 {
        return Ok(false);
    }
    let inserted = sqlx::query(
        "INSERT INTO outbox_cursor (stream_kind, stream_id, published_seq, updated_at)
         VALUES ($1::stream_kind, $2, 1, $3)
         ON CONFLICT (stream_kind, stream_id) DO NOTHING",
    )
    .bind(kind.as_str())
    .bind(stream_id)
    .bind(now)
    .execute(executor)
    .await?;
    Ok(inserted.rows_affected() == 1)
}
