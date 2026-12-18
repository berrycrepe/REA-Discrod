//! Full-text search over posts. RECON_SPEC.md §15 Phase 7, §12.6 rule 3.
//!
//! # Why the channel set is an argument
//!
//! §12.6 rule 3 requires capability filtering **inside** the query, not applied to a superset
//! afterwards: "the search query joins against the set of channels the actor can view,
//! computed per query; it never filters a superset afterwards." The reason is that filtering
//! afterwards leaks through counts and through pagination — a page that comes back short, or a
//! total that does not match what is shown, both answer "is there something here I cannot see".
//!
//! So this function takes the visible channel ids and makes them part of the `WHERE` clause.
//! It cannot be called without them, which is the point: there is no code path that searches
//! everything and trims later.

use hearth_domain::clock::Timestamp;
use hearth_domain::ids::{AccountId, ChannelId, PostId};
use hearth_domain::search::{Cursor, Has, Query};

use crate::StoreError;

/// One hit.
#[derive(Debug, Clone)]
pub struct Hit {
    pub post_id: PostId,
    pub channel_id: ChannelId,
    pub seq: i64,
    pub author_id: Option<AccountId>,
    pub body: Option<String>,
    pub created_at: Timestamp,
    pub rank: f32,
    /// A `ts_headline` excerpt with matches marked by `<mark>` … `</mark>`.
    pub excerpt: Option<String>,
}

impl Hit {
    #[must_use]
    pub fn cursor(&self) -> Cursor {
        Cursor {
            rank: self.rank,
            created_at: self.created_at,
            id: *self.post_id.as_uuid(),
        }
    }
}

/// A page of hits.
#[derive(Debug, Clone)]
pub struct Page {
    pub hits: Vec<Hit>,
    /// Present when another page exists. Derived from fetching `limit + 1` rows, so it is a
    /// fact rather than a guess — reporting "maybe more" when there is none makes a client
    /// render a spinner that never resolves.
    pub next_cursor: Option<Cursor>,
}

/// Runs the search.
///
/// `visible` is the channel set the actor may view, already resolved. An empty set short
/// circuits to an empty page without touching the database: a caller who can see nothing finds
/// nothing, and `= ANY('{}')` would be a pointless round trip.
pub async fn search<'e, E>(
    executor: E,
    query: &Query,
    visible: &[ChannelId],
) -> Result<Page, StoreError>
where
    E: sqlx::PgExecutor<'e>,
{
    use sqlx::Row;

    if visible.is_empty() {
        return Ok(Page {
            hits: Vec::new(),
            next_cursor: None,
        });
    }

    let ids: Vec<uuid::Uuid> = visible.iter().map(|c| *c.as_uuid()).collect();

    // Ordering is (rank DESC, created_at DESC, id DESC) throughout, and the cursor predicate
    // is the matching lexicographic comparison. Written as an explicit row comparison rather
    // than Postgres's ROW() syntax because the first component is a computed expression, which
    // ROW() cannot reference by alias in a WHERE clause.
    //
    // Every predicate below is a bound parameter. The query text in particular goes to
    // `websearch_to_tsquery`, which is total — unlike `to_tsquery` it never raises on
    // malformed input — so there is no syntax to sanitize and nothing is interpolated.
    let sql = "
        WITH q AS (SELECT websearch_to_tsquery('simple', $1) AS tsq)
        SELECT p.id, p.channel_id, p.seq, p.author_id, p.body, p.created_at,
               ts_rank_cd(p.tsv, q.tsq) AS rank,
               ts_headline('simple', coalesce(p.body, ''), q.tsq,
                           'StartSel=<mark>, StopSel=</mark>, MaxFragments=2, \
                            MaxWords=24, MinWords=8, FragmentDelimiter= … ') AS excerpt
          FROM post p, q
         WHERE p.channel_id = ANY($2)
           AND p.deleted_at IS NULL
           AND p.kind = 'user'
           AND p.tsv @@ q.tsq
           AND ($3::UUID   IS NULL OR p.author_id = $3)
           AND ($4::TIMESTAMPTZ IS NULL OR p.created_at < $4)
           AND ($5::TIMESTAMPTZ IS NULL OR p.created_at > $5)
           AND ($6::BOOLEAN IS NULL OR p.has_link = $6)
           AND ($7::BOOLEAN IS NULL OR EXISTS (
                   SELECT 1 FROM attachment a WHERE a.post_id = p.id) = $7)
           AND ($8::REAL IS NULL OR (
                   ts_rank_cd(p.tsv, q.tsq) < $8
                OR (ts_rank_cd(p.tsv, q.tsq) = $8 AND p.created_at < $9)
                OR (ts_rank_cd(p.tsv, q.tsq) = $8 AND p.created_at = $9 AND p.id < $10)))
         ORDER BY rank DESC, p.created_at DESC, p.id DESC
         LIMIT $11";

    let (has_link, has_attachment) = match query.has {
        Some(Has::Link) => (Some(true), None),
        Some(Has::Attachment) => (None, Some(true)),
        None => (None, None),
    };

    let rows = sqlx::query(sql)
        .bind(&query.text)
        .bind(&ids)
        .bind(query.author_id.map(|a| *a.as_uuid()))
        .bind(query.before)
        .bind(query.after)
        .bind(has_link)
        .bind(has_attachment)
        .bind(query.cursor.map(|c| c.rank))
        .bind(query.cursor.map(|c| c.created_at))
        .bind(query.cursor.map(|c| c.id))
        // One extra row, to learn whether another page exists without a second query.
        .bind(query.limit + 1)
        .fetch_all(executor)
        .await?;

    let mut hits: Vec<Hit> = rows
        .iter()
        .map(|r| {
            Ok(Hit {
                post_id: PostId::from_uuid(r.try_get("id")?),
                channel_id: ChannelId::from_uuid(r.try_get("channel_id")?),
                seq: r.try_get("seq")?,
                author_id: r
                    .try_get::<Option<uuid::Uuid>, _>("author_id")?
                    .map(AccountId::from_uuid),
                body: r.try_get("body")?,
                created_at: r.try_get("created_at")?,
                rank: r.try_get("rank")?,
                excerpt: r.try_get("excerpt")?,
            })
        })
        .collect::<Result<_, StoreError>>()?;

    let next_cursor = if hits.len() as i64 > query.limit {
        hits.pop();
        hits.last().map(Hit::cursor)
    } else {
        None
    };

    Ok(Page { hits, next_cursor })
}
