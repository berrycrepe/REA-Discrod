//! Wire types for roles, grants, effective capabilities and the audit log.
//!
//! Capabilities cross the wire as **arrays of names**, not as numbers. §8.5 serialises a
//! stored bitset as a decimal string for compactness, but a permission editor that speaks in
//! opaque integers is unauditable: a reviewer reading a request body should be able to see
//! that it grants `CH_POST`, and a client should not have to ship a copy of the bit
//! assignments to render one.

use hearth_domain::caps::Caps;
use serde::{Deserialize, Serialize};

/// Turns a bitset into sorted capability names.
pub fn cap_names(caps: Caps) -> Vec<String> {
    let mut names: Vec<String> = caps.names().map(ToOwned::to_owned).collect();
    names.sort_unstable();
    names
}

/// Parses capability names, rejecting any the build does not define.
///
/// An unknown name is a validation error rather than a silent zero: silently dropping a
/// capability the client believed it was granting is the kind of failure that is discovered
/// only when someone posts in a room they should not have been able to.
pub fn parse_caps(names: &[String]) -> Result<Caps, hearth_domain::DomainError> {
    let mut caps = Caps::NONE;
    for name in names {
        let one = Caps::from_name(name).map_err(|_| {
            hearth_domain::DomainError::new(hearth_domain::ErrorCode::ValidationFailed)
                .with_detail("field", "caps")
                .with_detail("unknown", name.clone())
                .with_message("That capability does not exist.")
        })?;
        caps |= one;
    }
    Ok(caps)
}

#[derive(Debug, Serialize)]
pub struct RoleResponse {
    pub id: String,
    pub name: String,
    pub color: Option<i32>,
    pub rank: i32,
    pub caps: Vec<String>,
    pub is_base: bool,
    pub mentionable: bool,
    pub managed: bool,
}

impl From<hearth_store::role::RoleRow> for RoleResponse {
    fn from(r: hearth_store::role::RoleRow) -> Self {
        Self {
            id: r.id.to_string(),
            name: r.name,
            color: r.color,
            rank: r.rank,
            caps: cap_names(r.caps),
            is_base: r.is_base,
            mentionable: r.mentionable,
            managed: r.managed,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateRoleRequest {
    pub name: String,
    #[serde(default)]
    pub color: Option<i32>,
    #[serde(default)]
    pub caps: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct PatchRoleRequest {
    #[serde(default)]
    pub name: Option<String>,
    /// Absent leaves the colour alone; an explicit `null` clears it. The double option is
    /// what distinguishes those two, and they are genuinely different requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Option<i32>>,
    #[serde(default)]
    pub caps: Option<Vec<String>>,
    #[serde(default)]
    pub mentionable: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ReorderRequest {
    /// Every non-base role in the space, lowest rank first.
    pub order: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetMemberRolesRequest {
    pub roles: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct GrantResponse {
    pub subject_kind: String,
    pub subject_id: String,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct PutGrantRequest {
    /// `role` or `account`.
    pub subject_kind: String,
    pub subject_id: String,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct TraceStepResponse {
    pub step: String,
    pub caps: Vec<String>,
}

/// §12.7: the resolved set plus how it was reached.
#[derive(Debug, Serialize)]
pub struct EffectiveCapsResponse {
    pub account_id: String,
    pub channel_id: String,
    /// Absent when a hard gate refused before capabilities were considered.
    pub caps: Option<Vec<String>>,
    /// The gate that refused, as its wire code. Only ever `banned` — every other gate is
    /// reported as `not_found` by the handler and never reaches a response body (§12.6).
    pub gate: Option<String>,
    pub trace: Vec<TraceStepResponse>,
}

#[derive(Debug, Serialize)]
pub struct AuditResponse {
    pub id: String,
    pub actor_id: Option<String>,
    pub action: String,
    pub target_kind: Option<String>,
    /// Omitted when the entry names a channel the reader cannot view (§12.6 rule 6).
    pub target_id: Option<String>,
    pub detail: Option<serde_json::Value>,
    pub created_at: String,
}
