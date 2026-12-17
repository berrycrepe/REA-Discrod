//! Request and response bodies for `/v1/auth` and `/v1/me`. RECON_SPEC.md §10.1.
//!
//! Every identifier is documented as `String`, because that is exactly what it is on the
//! wire (RECON_SPEC.md §8.2: IDs always serialize as strings so no client can lose
//! precision). Deriving a schema on the newtypes themselves would mean an OpenAPI
//! dependency in `hearth-domain`, which stays free of transport concerns (§9.1).

use hearth_domain::ids::{AccountId, SessionId};

/// What a client gets after a successful sign-in.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct TokenPair {
    pub access_token: String,
    /// Seconds until the access token expires, so a client need not parse the JWT.
    pub expires_in: i64,
    /// Opaque, single-use. A client **must** persist this before acting on the response:
    /// losing it after the server has rotated looks identical to theft and ends the session
    /// (RECON_SPEC.md §12.1, and `hearth_domain::auth::refresh`).
    pub refresh_token: String,
    #[schema(value_type = String)]
    pub session_id: SessionId,
    #[schema(value_type = String)]
    pub account_id: AccountId,
}

/// Login either succeeds outright or demands a second factor.
///
/// One enum rather than two endpoints, so a client cannot forget to handle the MFA branch:
/// the untagged shapes are distinguishable by their keys and both must be matched.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
#[serde(untagged)]
pub enum LoginOutcome {
    Complete(Box<TokenPair>),
    MfaRequired {
        /// Always `true`, so the branch is obvious in a client switch.
        mfa_required: bool,
        /// Short-lived proof that the password was correct. Accepted only by
        /// `POST /v1/auth/mfa/verify`.
        challenge: String,
    },
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct RegisterRequest {
    pub handle: String,
    pub email: Option<String>,
    pub password: String,
    pub display_name: Option<String>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct LoginRequest {
    /// Handle or email.
    pub identifier: String,
    pub password: String,
    pub device_label: Option<String>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct MfaVerifyRequest {
    pub challenge: String,
    pub code: String,
    pub device_label: Option<String>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct LogoutRequest {
    /// Omitted to end only the current session.
    pub refresh_token: Option<String>,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct MfaConfirmRequest {
    pub code: String,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct MfaEnrollResponse {
    /// `otpauth://` URI for a QR code.
    pub provisioning_uri: String,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct MfaConfirmResponse {
    /// Shown exactly once. Never retrievable again.
    pub recovery_codes: Vec<String>,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct SessionSummary {
    #[schema(value_type = String)]
    pub id: SessionId,
    pub device_label: Option<String>,
    /// Truncated to a network prefix, never a full address (RECON_SPEC.md §0.5: no private
    /// user data beyond what the feature needs).
    pub ip_prefix: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub last_seen_at: chrono::DateTime<chrono::Utc>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    /// True for the session making this request, so a client can label "this device".
    pub current: bool,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct MeResponse {
    #[schema(value_type = String)]
    pub account_id: AccountId,
    pub handle: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub mfa_enabled: bool,
    pub display_name: String,
    pub bio: Option<String>,
    pub pronouns: Option<String>,
    pub accent: Option<i32>,
}

/// A partial profile update.
///
/// `Option<Option<T>>` with `double_option` so the three PATCH cases stay distinct: absent
/// leaves the field alone, explicit `null` clears it, a value replaces it.
#[derive(Debug, Default, serde::Deserialize, utoipa::ToSchema)]
pub struct ProfilePatchRequest {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub bio: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub pronouns: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub accent: Option<Option<i32>>,
}

pub(crate) fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}
