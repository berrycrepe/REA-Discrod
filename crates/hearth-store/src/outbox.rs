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
