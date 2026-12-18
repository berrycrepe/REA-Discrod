//! The search endpoint. RECON_SPEC.md §10.1, §12.6 rule 3.

use axum::extract::{Query as AxumQuery, State};
use axum::Json;
use hearth_domain::ids::{AccountId, ChannelId, SpaceId};
use hearth_domain::search::{self, Cursor, Has, Query};
use hearth_domain::{DomainError, ErrorCode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access;
use crate::auth::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn bad(field: &str, message: &str) -> ApiError {
    ApiError::new(
        DomainError::new(ErrorCode::ValidationFailed)
            .with_detail("field", field)
            .with_message(message),
    )
}

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    pub q: String,
    pub space_id: Option<String>,
    pub channel_id: Option<String>,
    pub author_id: Option<String>,
    pub has: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchHit {
    pub post_id: String,
    pub channel_id: String,
    /// The post's `seq`, so a client can jump to context with
    /// `GET /v1/channels/{cid}/posts?around=<seq>`.
    pub seq: i64,
    pub author_id: Option<String>,
    pub body: Option<String>,
    /// Matches wrapped in `<mark>`. The client escapes everything else.
    pub excerpt: Option<String>,
    pub created_at: String,
    pub rank: f32,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    /// Pass back as `cursor`. Absent at the end of the results.
    pub next_cursor: Option<String>,
    /// How many channels the query actually covered.
    ///
    /// Deliberately **not** a total hit count. A total would have to be computed over the same
    /// restricted set to be truthful, and a client comparing it against the page it received
    /// would learn nothing it cannot already see. This number, by contrast, is the actor's own
    /// access surface — it tells them *why* a search came back empty without telling them
    /// anything about what they cannot reach.
    pub channels_searched: usize,
}

fn parse_id(raw: Option<&String>, field: &str) -> ApiResult<Option<uuid::Uuid>> {
    match raw {
        None => Ok(None),
        Some(s) => s
            .parse()
            .map(Some)
            .map_err(|_| bad(field, "That is not a valid id.")),
    }
}

fn parse_time(
    raw: Option<&String>,
    field: &str,
) -> ApiResult<Option<chrono::DateTime<chrono::Utc>>> {
    match raw {
        None => Ok(None),
        Some(s) => chrono::DateTime::parse_from_rfc3339(s)
            .map(|t| Some(t.with_timezone(&chrono::Utc)))
            .map_err(|_| bad(field, "Use an RFC 3339 timestamp.")),
    }
}

/// `GET /v1/search`
///
/// The capability set is resolved **before** the query and becomes part of its `WHERE` clause
/// (§12.6 rule 3). There is no code path here that searches broadly and trims afterwards.
pub async fn search(
    State(state): State<AppState>,
    caller: Caller,
    AxumQuery(params): AxumQuery<SearchParams>,
) -> ApiResult<Json<SearchResponse>> {
    let text = search::validate_text(&params.q).map_err(ApiError::new)?;
    let space_id = parse_id(params.space_id.as_ref(), "space_id")?.map(SpaceId::from_uuid);
    let channel_id = parse_id(params.channel_id.as_ref(), "channel_id")?.map(ChannelId::from_uuid);
    let author_id = parse_id(params.author_id.as_ref(), "author_id")?.map(AccountId::from_uuid);

    let has = match params.has.as_deref() {
        None => None,
        Some(raw) => Some(Has::parse(raw).ok_or_else(|| bad("has", "Use attachment or link."))?),
    };
    let cursor = match params.cursor.as_deref() {
        None => None,
        Some(raw) => Some(Cursor::decode(raw).map_err(ApiError::new)?),
    };

    let before = parse_time(params.before.as_ref(), "before")?;
    let after = parse_time(params.after.as_ref(), "after")?;
    if let (Some(b), Some(a)) = (before, after) {
        if a >= b {
            return Err(bad("after", "`after` must come before `before`."));
        }
    }

    let visible =
        access::searchable_channels(&state, caller.account_id, space_id, channel_id).await?;

    let query = Query {
        text,
        space_id,
        channel_id,
        author_id,
        has,
        before,
        after,
        limit: search::clamp_limit(params.limit),
        cursor,
    };

    let page = hearth_store::search::search(&state.db, &query, &visible).await?;

    Ok(Json(SearchResponse {
        hits: page
            .hits
            .into_iter()
            .map(|h| SearchHit {
                post_id: h.post_id.to_string(),
                channel_id: h.channel_id.to_string(),
                seq: h.seq,
                author_id: h.author_id.map(|a| a.to_string()),
                body: h.body,
                excerpt: h.excerpt,
                created_at: h.created_at.to_rfc3339(),
                rank: h.rank,
            })
            .collect(),
        next_cursor: page.next_cursor.map(|c| c.encode()),
        channels_searched: visible.len(),
    }))
}
