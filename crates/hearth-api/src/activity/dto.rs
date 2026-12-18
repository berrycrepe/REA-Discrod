//! Wire types for marks, pins, cursors and notification preferences.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema)]
pub struct MarkResponse {
    pub emoji: String,
    pub count: i64,
    /// Whether you are one of them.
    pub mine: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MarkAccountsResponse {
    pub emoji: String,
    pub account_ids: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PinResponse {
    pub post_id: String,
    pub by_account_id: String,
    pub created_at: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CursorRequest {
    pub read_seq: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CursorResponse {
    pub channel_id: String,
    pub read_seq: i64,
    pub mention_count: i32,
    /// `channel.seq_head`, so a client can compute unread without a second call.
    pub seq_head: i64,
    pub unread: bool,
}

/// A preference write. Every field is optional: omitting one leaves it inherited rather than
/// resetting it, which is what makes a channel-level mute expressible on its own.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct PrefRequest {
    pub level: Option<String>,
    pub suppress_broadcast: Option<bool>,
    pub suppress_roles: Option<bool>,
    /// RFC 3339. Explicit `null` clears the mute; omitting the field leaves it alone.
    #[serde(default, deserialize_with = "crate::activity::dto::double_option")]
    pub muted_until: Option<Option<String>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PrefResponse {
    pub scope_kind: String,
    pub scope_id: Option<String>,
    pub level: Option<String>,
    pub suppress_broadcast: Option<bool>,
    pub suppress_roles: Option<bool>,
    pub muted_until: Option<String>,
}

/// The preference actually in force for one channel, with the three scopes it came from.
#[derive(Debug, Serialize, ToSchema)]
pub struct ResolvedPrefResponse {
    pub level: String,
    pub suppress_broadcast: bool,
    pub suppress_roles: bool,
    pub muted_until: Option<String>,
    pub muted_now: bool,
    /// Which scopes contributed, broadest first. Present for the same reason §12.7 exposes a
    /// capability trace: "why am I not being notified" is otherwise unanswerable.
    pub from: Vec<String>,
}

/// Distinguishes an absent field from an explicit `null`.
pub fn double_option<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(de).map(Some)
}
