//! Wire types for chats, threads and blocks. RECON_SPEC.md §10.1, §12.5.

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct CreateChatRequest {
    /// Everyone but the caller; the caller is added automatically. 1–15 entries, so the chat
    /// holds 2–16 (§12.5).
    pub participant_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ChatResponse {
    pub id: String,
    pub kind: &'static str,
    pub participant_ids: Vec<String>,
    pub seq_head: i64,
    /// True when an existing 1:1 was reused rather than a new chat created. Reported so a
    /// client can tell "opened" from "created" without comparing timestamps.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub existing: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateThreadRequest {
    #[serde(default)]
    pub name: Option<String>,
    /// `room` (default) or `members` (§12.5.1).
    #[serde(default)]
    pub access: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ThreadResponse {
    pub id: String,
    pub parent_id: String,
    pub root_post_id: String,
    pub name: Option<String>,
    pub access: String,
    pub seq_head: i64,
    /// Whether the caller is in `channel_member`. For a `'room'` thread this is a
    /// *participation* flag affecting notifications only; for a `'members'` thread it is
    /// what grants access (§12.5.1).
    pub following: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub existing: bool,
}

#[derive(Debug, Serialize)]
pub struct BlockResponse {
    pub account_id: String,
    pub created_at: String,
}
