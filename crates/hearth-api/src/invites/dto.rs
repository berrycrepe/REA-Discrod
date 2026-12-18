//! Wire types for invites.

use serde::{Deserialize, Serialize};

/// What a client sends to mint an invite.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateInviteRequest {
    /// Optional room to land in. Must belong to the space.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// How many accounts may use it. Absent means unlimited.
    #[serde(default)]
    pub max_uses: Option<i32>,
    /// Lifetime in seconds. Absent means it never expires.
    #[serde(default)]
    pub expires_in_seconds: Option<i64>,
}

/// An invite as its creator or a manager sees it.
///
/// Carries the code, because whoever can see this is entitled to hand it out.
#[derive(Debug, Clone, Serialize)]
pub struct InviteResponse {
    pub code: String,
    pub space_id: String,
    pub channel_id: Option<String>,
    pub by_account_id: String,
    pub max_uses: Option<i32>,
    pub uses: i32,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub created_at: String,
    /// `usable`, `revoked`, `expired` or `exhausted`, as of this request.
    pub state: String,
}

/// What an unauthenticated visitor sees before joining.
///
/// Deliberately thin. Holding the code proves someone shared it, so the space's name and size
/// are fair to show — that is what the invite is *for* — but nothing about its members, its
/// rooms beyond the one being pointed at, or who made the invite. `uses` and `max_uses` are
/// left out too: a visitor deciding whether to join has no use for them, and they would tell
/// an unauthenticated caller how fast a space is growing.
#[derive(Debug, Clone, Serialize)]
pub struct InvitePreview {
    pub code: String,
    pub space_id: String,
    pub space_name: String,
    pub space_icon_asset_id: Option<String>,
    pub member_count: i64,
    /// The room the invite points at, if it points at one.
    pub channel_name: Option<String>,
    pub state: String,
    /// What joining will require beyond holding the code: `open`, `verified_email`.
    pub gate: String,
}

/// The result of accepting.
#[derive(Debug, Clone, Serialize)]
pub struct AcceptResponse {
    pub space_id: String,
    /// Where to go first, if the invite pointed somewhere.
    pub channel_id: Option<String>,
    /// False when the account was already a member, in which case no use was counted.
    pub joined: bool,
}
