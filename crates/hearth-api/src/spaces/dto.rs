//! Request and response bodies for spaces, rooms and posts. RECON_SPEC.md §10.1.
//!
//! Identifiers are documented as `String` for the reason given in `auth::dto`.

use hearth_domain::ids::{AccountId, ChannelId, PostId, ShelfId, SpaceId};

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct CreateSpaceRequest {
    pub name: String,
    /// `open`, `verified_email` or `invite_only`. Defaults to `open`.
    pub gate: Option<String>,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct SpaceResponse {
    #[schema(value_type = String)]
    pub id: SpaceId,
    pub name: String,
    pub slug: Option<String>,
    #[schema(value_type = String)]
    pub owner_id: AccountId,
    pub gate: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// The caller's capabilities in this space, as decimal strings (§8.5).
    pub my_caps: String,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct PatchSpaceRequest {
    pub name: Option<String>,
    pub gate: Option<String>,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct MemberResponse {
    #[schema(value_type = String)]
    pub account_id: AccountId,
    pub handle: String,
    pub display_name: String,
    pub nickname: Option<String>,
    pub joined_at: chrono::DateTime<chrono::Utc>,
    pub muted_until: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct BanRequest {
    #[schema(value_type = String)]
    pub account_id: AccountId,
    pub reason: Option<String>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct CreateShelfRequest {
    pub name: String,
    pub position: Option<i32>,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ShelfResponse {
    #[schema(value_type = String)]
    pub id: ShelfId,
    pub name: String,
    pub position: i32,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct CreateRoomRequest {
    pub name: String,
    pub topic: Option<String>,
    #[schema(value_type = Option<String>)]
    pub shelf_id: Option<ShelfId>,
    pub position: Option<i32>,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ChannelResponse {
    #[schema(value_type = String)]
    pub id: ChannelId,
    pub kind: String,
    #[schema(value_type = Option<String>)]
    pub space_id: Option<SpaceId>,
    #[schema(value_type = Option<String>)]
    pub shelf_id: Option<ShelfId>,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub slow_mode_secs: i32,
    pub position: Option<i32>,
    /// Highest post `seq` in this channel; 0 when empty. A client resumes from here.
    pub seq_head: i64,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct PatchChannelRequest {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "crate::auth::dto::double_option")]
    pub topic: Option<Option<String>>,
    pub slow_mode_secs: Option<i32>,
    pub position: Option<i32>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct CreatePostRequest {
    pub body: String,
    #[schema(value_type = Option<String>)]
    pub reply_to_id: Option<PostId>,
    /// Whether a reply notifies the author being replied to. Defaults to true.
    pub reply_pings: Option<bool>,
    /// Assets to attach, in the order given. Each must have been uploaded by this account.
    #[serde(default)]
    pub attachment_ids: Vec<String>,
    /// Display names for the attachments, positionally. Shorter than `attachment_ids` is
    /// fine; missing names fall back to the asset id.
    #[serde(default)]
    pub attachment_names: Vec<String>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct PatchPostRequest {
    pub body: String,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct PostResponse {
    #[schema(value_type = String)]
    pub id: PostId,
    #[schema(value_type = String)]
    pub channel_id: ChannelId,
    pub seq: i64,
    #[schema(value_type = Option<String>)]
    pub author_id: Option<AccountId>,
    pub kind: String,
    /// `None` for a deleted post. The row survives as a tombstone so `seq` stays dense.
    pub body: Option<String>,
    #[schema(value_type = Option<String>)]
    pub reply_to_id: Option<PostId>,
    pub reply_pings: bool,
    /// The quoted post, rendered. `None` when this post quotes nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_preview: Option<ReplyPreview>,
    /// Files on this post, **clean assets only**. RECON_SPEC.md §15 Phase 8.
    ///
    /// An attachment whose asset is `pending` or `rejected` is absent from this list rather
    /// than present-and-marked: a placeholder would tell a reader that a file exists and is
    /// being checked, which is information about content that may yet be refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::media::dto::AttachmentResponse>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub edited_at: Option<chrono::DateTime<chrono::Utc>>,
    pub deleted_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// A quoted post as the reader is allowed to see it. RECON_SPEC.md §12.6 rule 5.
///
/// When `available` is false every other field is absent — no author, no body, no timestamp.
/// That is the whole point: a reply is visible to anyone who can read the channel it is in,
/// but the post it quotes may since have been deleted, and in a `'members'` thread or after a
/// grant change it may belong to someone who can no longer be named here. Returning the id
/// alone is not a leak (the client already has it from `reply_to_id`); returning the body
/// would be.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct ReplyPreview {
    pub post_id: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl ReplyPreview {
    /// The redacted form. Used for a deleted post and for one the reader may not see, which
    /// are deliberately indistinguishable — telling them apart would answer "did something
    /// exist here" for a reader who is not entitled to know.
    #[must_use]
    pub fn unavailable(post_id: PostId) -> Self {
        Self {
            post_id: post_id.to_string(),
            available: false,
            author_id: None,
            body: None,
            created_at: None,
        }
    }

    #[must_use]
    pub fn of(post: &hearth_store::post::PostRow) -> Self {
        if post.deleted_at.is_some() {
            return Self::unavailable(post.id);
        }
        Self {
            post_id: post.id.to_string(),
            available: true,
            author_id: post.author_id.map(|a| a.to_string()),
            body: post.body.clone(),
            created_at: Some(post.created_at.to_rfc3339()),
        }
    }
}

impl From<hearth_store::post::PostRow> for PostResponse {
    fn from(p: hearth_store::post::PostRow) -> Self {
        Self {
            id: p.id,
            channel_id: p.channel_id,
            seq: p.seq,
            author_id: p.author_id,
            kind: p.kind,
            body: p.body,
            reply_to_id: p.reply_to_id,
            reply_pings: p.reply_pings,
            // Left unset by the bare conversion: filling it needs a database read and a
            // visibility decision, so only the handlers that can make one set it. A client
            // seeing `reply_to_id` with no preview knows to fetch it, which is the honest
            // state rather than a silently empty quote.
            reply_preview: None,
            // Same reasoning as `reply_preview`: the gate on an attachment is a database
            // read, and an empty list here means "not loaded", which only a handler that
            // has run `attach_files` can turn into the truth.
            attachments: Vec::new(),
            created_at: p.created_at,
            edited_at: p.edited_at,
            deleted_at: p.deleted_at,
        }
    }
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct PostPage {
    pub posts: Vec<PostResponse>,
    /// Pass as `before` for the next older page; `None` at the channel's beginning.
    pub next_before: Option<i64>,
}

/// Query for `GET /v1/channels/{id}/posts`.
///
/// `before` and `around` are mutually exclusive; supplying both is a validation error rather
/// than a silent precedence rule nobody can remember.
#[derive(Debug, Default, serde::Deserialize, utoipa::ToSchema)]
pub struct PostsQuery {
    pub before: Option<i64>,
    pub around: Option<i64>,
    pub limit: Option<i64>,
}
