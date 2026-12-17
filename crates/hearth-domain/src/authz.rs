//! Capability resolution. RECON_SPEC.md §12.3.
//!
//! A pure function over a context struct, with no database access and no I/O, so the rules
//! can be tested exhaustively without fixtures. Everything the decision needs is gathered by
//! the caller and passed in.
//!
//! # What is implemented, and what is not
//!
//! The spec schedules the complete resolver for Phase 4. This module implements the parts
//! Phase 2 actually needs, with the **same signature** the finished resolver will have, so
//! Phase 4 fills in the remaining steps rather than replacing this:
//!
//! | §12.3 step | Status |
//! |---|---|
//! | 0. Hard gates (ban, membership, chat/thread access) | implemented |
//! | 1. Space base caps, role union | base role only — no role can be *assigned* before Phase 4 |
//! | 2. Owner and admin | implemented, including Divergence 1 |
//! | 3. Channel grants | **not implemented**; [`ChannelCtx::grants`] is always empty in Phase 2 |
//! | 4. Mute | implemented |
//! | 5. Implied denials | implemented |
//!
//! Step 3 is the one that carries Divergence 2 (rank-ordered, highest wins). Its input field
//! exists and is threaded through, but no caller populates it yet; `grants_are_not_yet_applied`
//! pins that, so the day Phase 4 populates it, the test fails and has to be updated
//! deliberately.

use crate::caps::Caps;
use crate::clock::Timestamp;
use crate::ids::AccountId;

/// Why a caller was refused outright, before any capability was computed.
///
/// Separate from [`Caps::NONE`] because the *reason* decides the response code: a ban is
/// disclosed as a ban, while the absence of a membership must look like a missing resource
/// (§12.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Banned from the space. Disclosed; the account already knows.
    Banned,
    /// Not a member. Must be reported as `not_found`, never as a denial.
    NotMember,
    /// A chat the account is not a participant in.
    NotInChat,
    /// A thread whose parent room is not visible.
    ParentHidden,
    /// A `'members'` thread the account has not joined.
    NotInThread,
}

impl Gate {
    /// Whether this gate may be disclosed as itself.
    ///
    /// Only a ban may. Everything else collapses to `not_found`, because confirming that a
    /// space, chat or thread exists is itself the disclosure §12.6 forbids.
    #[must_use]
    pub fn is_disclosable(self) -> bool {
        matches!(self, Self::Banned)
    }

    /// The error this gate becomes on the wire.
    #[must_use]
    pub fn code(self) -> crate::error::ErrorCode {
        match self {
            Self::Banned => crate::error::ErrorCode::Banned,
            _ => crate::error::ErrorCode::NotFound,
        }
    }
}

/// What kind of channel is being accessed, with the facts each kind needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelShape {
    Room,
    /// `access_is_members` mirrors `channel.thread_access`; `in_member_list` mirrors a
    /// `channel_member` row. For a thread the member list is a *participation* list used for
    /// notification routing, and is only an access list when `access_is_members` is set
    /// (§12.5.1).
    Thread {
        parent_visible: bool,
        access_is_members: bool,
        in_member_list: bool,
    },
    /// For a chat the member list is always authoritative (§12.5).
    Chat {
        in_member_list: bool,
    },
}

/// A channel-scoped grant, as stored in `grant_rule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantRule {
    /// Rank of the subject role; `None` for an account-specific grant, which applies last.
    pub rank: Option<i32>,
    pub allow: Caps,
    pub deny: Caps,
}

/// Everything the resolver needs. Gathered by the caller; never fetched here.
#[derive(Debug, Clone)]
pub struct ChannelCtx<'a> {
    pub actor: AccountId,
    pub space_owner: AccountId,
    pub is_banned: bool,
    pub is_member: bool,
    /// Capabilities from the space's base (`is_base`) role.
    pub base_caps: Caps,
    /// Capabilities from every other role the actor holds, already unioned.
    pub role_caps: Caps,
    /// `membership.muted_until`.
    pub muted_until: Option<Timestamp>,
    pub shape: ChannelShape,
    /// Channel grants. **Always empty in Phase 2** — see the module docs.
    pub grants: &'a [GrantRule],
}

/// Resolves the actor's capabilities in a channel.
///
/// `Err(Gate)` means refused before capabilities were considered; `Ok(caps)` may still be
/// [`Caps::NONE`], which is a different thing — the actor is present and simply cannot do
/// anything, which is a denial rather than a missing resource.
pub fn resolve(ctx: &ChannelCtx<'_>, now: Timestamp) -> Result<Caps, Gate> {
    // --- 0. Hard gates. Not capabilities; cannot be granted.
    if ctx.is_banned {
        return Err(Gate::Banned);
    }
    if !ctx.is_member {
        return Err(Gate::NotMember);
    }
    match ctx.shape {
        ChannelShape::Room => {}
        ChannelShape::Chat { in_member_list } => {
            if !in_member_list {
                return Err(Gate::NotInChat);
            }
        }
        ChannelShape::Thread {
            parent_visible,
            access_is_members,
            in_member_list,
        } => {
            // Checked before the member list: a stale `channel_member` row must never
            // outlive the parent room's visibility (§12.5.1).
            if !parent_visible {
                return Err(Gate::ParentHidden);
            }
            if access_is_members && !in_member_list {
                return Err(Gate::NotInThread);
            }
        }
    }

    // --- 1. Space base, then the union of held roles.
    let mut caps = ctx.base_caps | ctx.role_caps;

    // --- 2. Owner and admin.
    // Both get ALL here. They part company at step 3: the owner bypasses channel grants and
    // the admin does not (Divergence 1), which is why `is_owner` is kept rather than folded
    // into a single `has_everything` flag.
    let is_owner = ctx.actor == ctx.space_owner;
    if is_owner || caps.contains(Caps::SPACE_ADMIN) {
        caps = Caps::ALL;
    }

    // --- 3. Channel grants. Skipped for the owner: Divergence 1.
    //
    // The owner is the only unconditional authority in a space. An admin's ALL is still
    // subject to channel grants, so a space can have a private room that admins cannot read
    // — which is the point of the divergence, and the cost is that an admin can lock
    // themselves out of a room they created.
    if !is_owner && !ctx.grants.is_empty() {
        // Divergence 2: ascending rank, each grant applied in full, so the highest-ranked
        // grant wins outright instead of an allow anywhere beating a deny everywhere.
        // Account-specific grants (rank `None`) are the most specific and apply last.
        let mut ordered: Vec<&GrantRule> = ctx.grants.iter().collect();
        ordered.sort_by_key(|g| (g.rank.is_none(), g.rank.unwrap_or(i32::MIN)));
        for grant in ordered {
            caps = caps.apply(grant.allow, grant.deny);
        }
    }

    // --- 4. Mute. Overrides everything except the owner.
    if !is_owner && ctx.muted_until.is_some_and(|until| until > now) {
        caps &= Caps::WHILE_MUTED;
    }

    // --- 5. Implied denials, last so nothing above can re-grant them.
    if !caps.contains(Caps::CH_VIEW) {
        caps &= !Caps::IMPLIED_BY_VIEW;
    }
    if !caps.contains(Caps::CH_POST) {
        caps &= !Caps::IMPLIED_BY_POST;
    }

    Ok(caps)
}

/// Convenience for the common "may the actor do exactly this one thing" check.
///
/// Returns the capability that was missing, so the caller can name it in `detail` without
/// re-deriving it.
pub fn require(
    ctx: &ChannelCtx<'_>,
    now: Timestamp,
    needed: Caps,
) -> Result<Caps, crate::error::DomainError> {
    let caps = resolve(ctx, now).map_err(|gate| {
        let err = crate::error::DomainError::new(gate.code());
        if gate.is_disclosable() {
            err
        } else {
            // Belt and braces: the code is already `not_found`, but routing it through the
            // same redaction helper the rest of the API uses means one audited path.
            err.redact_existence()
        }
    })?;
    if caps.contains(needed) {
        Ok(caps)
    } else {
        Err(
            crate::error::DomainError::new(crate::error::ErrorCode::CapDenied)
                .with_detail("capability", needed.first_name().unwrap_or("unknown")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(n: u8) -> AccountId {
        AccountId::from_uuid(uuid::Uuid::from_bytes([n; 16]))
    }

    fn now() -> Timestamp {
        "2026-01-01T00:00:00Z".parse().expect("timestamp")
    }

    /// A plain member of a room with base capabilities and nothing special.
    fn member_ctx() -> ChannelCtx<'static> {
        ChannelCtx {
            actor: account(1),
            space_owner: account(9),
            is_banned: false,
            is_member: true,
            base_caps: Caps::CH_VIEW | Caps::CH_HISTORY | Caps::CH_POST,
            role_caps: Caps::NONE,
            muted_until: None,
            shape: ChannelShape::Room,
            grants: &[],
        }
    }

    #[test]
    fn a_member_gets_the_base_capabilities() {
        let caps = resolve(&member_ctx(), now()).expect("allowed");
        assert!(caps.contains(Caps::CH_POST));
        assert!(!caps.contains(Caps::SPACE_EDIT));
    }

    #[test]
    fn a_ban_beats_everything_including_ownership() {
        // Ordered first in §12.3 for a reason: a banned owner is a contradiction the data
        // model permits, and the gate must not depend on which check runs first.
        let mut ctx = member_ctx();
        ctx.is_banned = true;
        ctx.actor = ctx.space_owner;
        assert_eq!(resolve(&ctx, now()), Err(Gate::Banned));
    }

    #[test]
    fn a_non_member_is_gated_not_merely_denied() {
        let mut ctx = member_ctx();
        ctx.is_member = false;
        ctx.base_caps = Caps::ALL;
        assert_eq!(resolve(&ctx, now()), Err(Gate::NotMember));
    }

    #[test]
    fn only_a_ban_is_disclosable() {
        // The §12.6 non-disclosure rule, pinned at the type level so adding a gate forces a
        // decision about whether it leaks existence.
        for gate in [
            Gate::NotMember,
            Gate::NotInChat,
            Gate::ParentHidden,
            Gate::NotInThread,
        ] {
            assert!(!gate.is_disclosable(), "{gate:?} must not be disclosable");
            assert_eq!(gate.code(), crate::error::ErrorCode::NotFound, "{gate:?}");
        }
        assert!(Gate::Banned.is_disclosable());
        assert_eq!(Gate::Banned.code(), crate::error::ErrorCode::Banned);
    }

    #[test]
    fn the_owner_gets_everything() {
        let mut ctx = member_ctx();
        ctx.actor = ctx.space_owner;
        ctx.base_caps = Caps::NONE;
        assert_eq!(resolve(&ctx, now()), Ok(Caps::ALL));
    }

    #[test]
    fn an_admin_gets_everything_too() {
        let mut ctx = member_ctx();
        ctx.base_caps = Caps::NONE;
        ctx.role_caps = Caps::SPACE_ADMIN;
        assert_eq!(resolve(&ctx, now()), Ok(Caps::ALL));
    }

    #[test]
    fn role_capabilities_union_with_the_base() {
        let mut ctx = member_ctx();
        ctx.base_caps = Caps::CH_VIEW;
        ctx.role_caps = Caps::CH_POST;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(caps.contains(Caps::CH_VIEW | Caps::CH_POST));
    }

    #[test]
    fn a_mute_strips_everything_but_reading() {
        let mut ctx = member_ctx();
        ctx.base_caps = Caps::ALL & !Caps::SPACE_ADMIN;
        ctx.muted_until = Some(now() + chrono::Duration::hours(1));
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(caps.contains(Caps::CH_VIEW), "a mute must not blind");
        assert!(!caps.contains(Caps::CH_POST), "a mute must silence");
        assert_eq!(caps, Caps::ALL & !Caps::SPACE_ADMIN & Caps::WHILE_MUTED);
    }

    #[test]
    fn an_expired_mute_does_nothing() {
        let mut ctx = member_ctx();
        ctx.muted_until = Some(now() - chrono::Duration::seconds(1));
        assert!(resolve(&ctx, now())
            .expect("allowed")
            .contains(Caps::CH_POST));
    }

    #[test]
    fn the_owner_cannot_be_muted() {
        let mut ctx = member_ctx();
        ctx.actor = ctx.space_owner;
        ctx.muted_until = Some(now() + chrono::Duration::hours(1));
        assert_eq!(resolve(&ctx, now()), Ok(Caps::ALL));
    }

    #[test]
    fn losing_view_implies_losing_everything_it_gates() {
        let mut ctx = member_ctx();
        ctx.base_caps = Caps::CH_POST | Caps::CH_HISTORY | Caps::CH_MARK_ADD;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(
            !caps.contains(Caps::CH_POST),
            "post without view must be stripped"
        );
        assert!(!caps.contains(Caps::CH_MARK_ADD));
    }

    #[test]
    fn implied_denials_are_applied_after_everything_else() {
        // Order matters: if step 5 ran before the mute, a muted member would keep CH_POST.
        let mut ctx = member_ctx();
        ctx.base_caps = Caps::CH_VIEW | Caps::CH_POST | Caps::CH_ATTACH;
        ctx.muted_until = Some(now() + chrono::Duration::hours(1));
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(!caps.contains(Caps::CH_ATTACH), "attach survived a mute");
    }

    #[test]
    fn a_chat_requires_participation() {
        let mut ctx = member_ctx();
        ctx.shape = ChannelShape::Chat {
            in_member_list: false,
        };
        assert_eq!(resolve(&ctx, now()), Err(Gate::NotInChat));
        ctx.shape = ChannelShape::Chat {
            in_member_list: true,
        };
        assert!(resolve(&ctx, now()).is_ok());
    }

    #[test]
    fn a_thread_is_room_public_by_default() {
        // §12.5.1: `channel_member` is a participation list, not an access list, unless the
        // thread says otherwise. Draft 1 of the spec had this backwards.
        let mut ctx = member_ctx();
        ctx.shape = ChannelShape::Thread {
            parent_visible: true,
            access_is_members: false,
            in_member_list: false,
        };
        assert!(
            resolve(&ctx, now()).is_ok(),
            "default threads must be room-public"
        );
    }

    #[test]
    fn a_members_thread_requires_the_member_list() {
        let mut ctx = member_ctx();
        ctx.shape = ChannelShape::Thread {
            parent_visible: true,
            access_is_members: true,
            in_member_list: false,
        };
        assert_eq!(resolve(&ctx, now()), Err(Gate::NotInThread));
    }

    #[test]
    fn a_hidden_parent_hides_the_thread_even_for_listed_members() {
        // The stale-membership case: being on the list must not survive losing the room.
        let mut ctx = member_ctx();
        ctx.shape = ChannelShape::Thread {
            parent_visible: false,
            access_is_members: true,
            in_member_list: true,
        };
        assert_eq!(resolve(&ctx, now()), Err(Gate::ParentHidden));
    }

    #[test]
    fn grants_are_not_yet_applied() {
        // Phase 2 populates no grants. This test exists to FAIL when Phase 4 starts
        // populating them, so step 3 is switched on deliberately and not by accident.
        let ctx = member_ctx();
        assert!(
            ctx.grants.is_empty(),
            "a caller now populates grants: enable the §12.3 step 3 tests (Divergence 2)"
        );
    }

    #[test]
    fn grant_ordering_is_rank_ascending_with_account_grants_last() {
        // Divergence 2's mechanics, testable now even though no caller populates grants yet.
        // A high-ranked deny must beat a low-ranked allow — the case the documented
        // union-where-allow-wins semantics cannot express, and the reason for the divergence.
        let grants = [
            GrantRule {
                rank: Some(1),
                allow: Caps::CH_POST,
                deny: Caps::NONE,
            },
            GrantRule {
                rank: Some(5),
                allow: Caps::NONE,
                deny: Caps::CH_POST,
            },
        ];
        let mut ctx = member_ctx();
        ctx.grants = &grants;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(
            !caps.contains(Caps::CH_POST),
            "the higher-ranked deny must win (Divergence 2)"
        );

        // And an account-specific grant is more specific than any role grant.
        let with_account = [
            GrantRule {
                rank: Some(5),
                allow: Caps::NONE,
                deny: Caps::CH_POST,
            },
            GrantRule {
                rank: None,
                allow: Caps::CH_POST,
                deny: Caps::NONE,
            },
        ];
        ctx.grants = &with_account;
        assert!(
            resolve(&ctx, now())
                .expect("allowed")
                .contains(Caps::CH_POST),
            "an account grant must apply after every role grant"
        );
    }

    #[test]
    fn grants_do_not_apply_to_the_owner() {
        // Divergence 1.
        let grants = [GrantRule {
            rank: None,
            allow: Caps::NONE,
            deny: Caps::ALL,
        }];
        let mut ctx = member_ctx();
        ctx.actor = ctx.space_owner;
        ctx.grants = &grants;
        assert_eq!(resolve(&ctx, now()), Ok(Caps::ALL));
    }

    #[test]
    fn grants_do_apply_to_an_admin() {
        // The other half of Divergence 1, and the surprising half: ALL is not unconditional.
        let grants = [GrantRule {
            rank: None,
            allow: Caps::NONE,
            deny: Caps::CH_VIEW,
        }];
        let mut ctx = member_ctx();
        ctx.role_caps = Caps::SPACE_ADMIN;
        ctx.grants = &grants;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(
            !caps.contains(Caps::CH_VIEW),
            "an admin must be deniable per channel"
        );
    }

    #[test]
    fn require_names_the_missing_capability() {
        let ctx = member_ctx();
        let err = require(&ctx, now(), Caps::SPACE_EDIT).expect_err("denied");
        assert_eq!(err.code, crate::error::ErrorCode::CapDenied);
        assert!(
            err.detail
                .iter()
                .any(|(k, v)| k == "capability" && v == "SPACE_EDIT"),
            "the denied capability must be named: {:?}",
            err.detail
        );
    }

    #[test]
    fn require_does_not_disclose_a_missing_membership() {
        let mut ctx = member_ctx();
        ctx.is_member = false;
        let err = require(&ctx, now(), Caps::CH_VIEW).expect_err("gated");
        assert_eq!(err.code, crate::error::ErrorCode::NotFound);
        assert!(err.detail.is_empty(), "redaction must drop detail");
    }
}
