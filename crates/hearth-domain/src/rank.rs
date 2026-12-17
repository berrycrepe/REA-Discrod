//! Who may act on whom. RECON_SPEC.md §12.4.
//!
//! Rank is a total order inside a space: `ux_role_rank` makes `(space_id, rank)` unique, so
//! no two roles tie and every comparison here is decidable. Rank governs **authority over
//! people**. It does not govern capability resolution — that was Divergence 2, now reverted
//! (see [`crate::authz`]).
//!
//! The rule throughout is *strictly greater*. Equal rank is not authority: two moderators at
//! the same rank cannot act on each other, which is the property that stops a peer coup.

use crate::caps::Caps;
use crate::error::{DomainError, ErrorCode};

/// An actor's standing in a space.
///
/// `Owner` is above every role, including a role ranked `i32::MAX`, which is why this is an
/// enum rather than an integer with a sentinel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rank {
    /// The space owner. Above everything, always.
    Owner,
    /// The highest `rank` among the roles held. The base role is `0`.
    Role(i32),
    /// No roles at all — below the base role, per §12.4.
    None,
}

impl Rank {
    /// Builds a rank from the highest role rank held, or `None` for no roles.
    #[must_use]
    pub const fn of(is_owner: bool, highest_role_rank: Option<i32>) -> Self {
        if is_owner {
            Self::Owner
        } else {
            match highest_role_rank {
                Some(r) => Self::Role(r),
                None => Self::None,
            }
        }
    }

    /// Where this rank sorts. `None` is `-1` so it falls below the base role at `0`.
    const fn key(self) -> (u8, i32) {
        match self {
            Self::Owner => (1, 0),
            Self::Role(r) => (0, r),
            Self::None => (0, -1),
        }
    }

    /// Whether `self` strictly outranks `other`.
    #[must_use]
    pub fn outranks(self, other: Self) -> bool {
        // Two owners cannot arise in one space, so `Owner` vs `Owner` can only be an actor
        // compared with themself, which must be false: nobody outranks themself.
        if matches!((self, other), (Self::Owner, Self::Owner)) {
            return false;
        }
        self.key() > other.key()
    }

    /// Whether `self` strictly outranks a role at `role_rank`.
    #[must_use]
    pub fn outranks_role(self, role_rank: i32) -> bool {
        self.outranks(Self::Role(role_rank))
    }
}

/// The error a rank failure becomes. Always `rank_too_low`, never `not_found`: the actor can
/// already see the role and the member, so there is nothing left to conceal (§12.6).
fn too_low(what: &'static str) -> DomainError {
    DomainError::new(ErrorCode::RankTooLow).with_detail("blocked_by", what)
}

/// §12.4: assigning or removing role `role_rank` on a member standing at `target`.
///
/// Both checks are needed. Without the role check an actor could hand out a role above their
/// own standing; without the target check they could strip a superior's roles one at a time
/// and then act on them freely.
pub fn may_change_member_role(
    actor: Rank,
    actor_caps: Caps,
    role_rank: i32,
    target: Rank,
) -> Result<(), DomainError> {
    if !actor_caps.contains(Caps::ROLE_MANAGE) {
        return Err(DomainError::new(ErrorCode::CapDenied).with_detail("capability", "ROLE_MANAGE"));
    }
    if !actor.outranks_role(role_rank) {
        return Err(too_low("role"));
    }
    if !actor.outranks(target) {
        return Err(too_low("member"));
    }
    Ok(())
}

/// §12.4: editing a role, including the no-escalation rule.
///
/// `adding` must be a subset of what the actor themself holds. This is the check that stops
/// privilege escalation through role editing: without it, `ROLE_MANAGE` alone would be
/// equivalent to every capability, since the holder could simply write `SPACE_ADMIN` into a
/// role and assign it to themself.
pub fn may_edit_role(
    actor: Rank,
    actor_caps: Caps,
    role_rank: i32,
    adding: Caps,
) -> Result<(), DomainError> {
    if !actor_caps.contains(Caps::ROLE_MANAGE) {
        return Err(DomainError::new(ErrorCode::CapDenied).with_detail("capability", "ROLE_MANAGE"));
    }
    if !actor.outranks_role(role_rank) {
        return Err(too_low("role"));
    }
    let escalating = adding - actor_caps;
    if !escalating.is_empty() {
        return Err(DomainError::new(ErrorCode::RankTooLow)
            .with_detail("escalates", escalating.first_name().unwrap_or("unknown")));
    }
    Ok(())
}

/// §12.4, creation: `ROLE_MANAGE` plus the no-escalation rule, and **no rank check**.
///
/// A new role is created at the bottom of the order, below every existing role and below its
/// creator, so there is no standing to compare against. Checking the creator against the new
/// role's rank is not merely redundant but wrong: the insert shifts every other role up, so
/// any rank compared beforehand is stale by the time the role exists. Phase 4 made that
/// mistake and it locked managers out of role creation entirely.
pub fn may_create_role(actor_caps: Caps, caps: Caps) -> Result<(), DomainError> {
    if !actor_caps.contains(Caps::ROLE_MANAGE) {
        return Err(DomainError::new(ErrorCode::CapDenied).with_detail("capability", "ROLE_MANAGE"));
    }
    let escalating = caps - actor_caps;
    if !escalating.is_empty() {
        return Err(DomainError::new(ErrorCode::RankTooLow)
            .with_detail("escalates", escalating.first_name().unwrap_or("unknown")));
    }
    Ok(())
}

/// §12.4: moving roles. No role may land at or above the actor's own standing.
pub fn may_reorder_to(actor: Rank, actor_caps: Caps, new_rank: i32) -> Result<(), DomainError> {
    if !actor_caps.contains(Caps::ROLE_MANAGE) {
        return Err(DomainError::new(ErrorCode::CapDenied).with_detail("capability", "ROLE_MANAGE"));
    }
    if !actor.outranks_role(new_rank) {
        return Err(too_low("role"));
    }
    Ok(())
}

/// §12.4: kick, ban, mute, rename — anything done *to a person*.
pub fn may_act_on_member(
    actor: Rank,
    actor_caps: Caps,
    needed: Caps,
    target: Rank,
) -> Result<(), DomainError> {
    if !actor_caps.contains(needed) {
        return Err(DomainError::new(ErrorCode::CapDenied)
            .with_detail("capability", needed.first_name().unwrap_or("unknown")));
    }
    if !actor.outranks(target) {
        return Err(too_low("member"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_outranks_every_role_including_the_maximum() {
        assert!(Rank::Owner.outranks(Rank::Role(i32::MAX)));
        assert!(Rank::Owner.outranks_role(i32::MAX));
    }

    #[test]
    fn no_roles_sits_below_the_base_role() {
        assert!(Rank::Role(0).outranks(Rank::None));
        assert!(!Rank::None.outranks(Rank::Role(0)));
    }

    #[test]
    fn equal_rank_is_not_authority() {
        // The peer-coup guard: two moderators at the same rank cannot touch each other.
        assert!(!Rank::Role(5).outranks(Rank::Role(5)));
        assert!(!Rank::None.outranks(Rank::None));
        assert!(
            !Rank::Owner.outranks(Rank::Owner),
            "nobody outranks themself"
        );
    }

    #[test]
    fn role_manage_is_required_before_any_rank_question() {
        // Order matters for disclosure: a member without ROLE_MANAGE should be told they
        // lack the capability, not told about the rank of a role they cannot administer.
        let err =
            may_change_member_role(Rank::Owner, Caps::NONE, 0, Rank::None).expect_err("denied");
        assert_eq!(err.code, ErrorCode::CapDenied);
    }

    #[test]
    fn a_manager_cannot_assign_a_role_at_or_above_their_own_standing() {
        let caps = Caps::ROLE_MANAGE;
        assert!(may_change_member_role(Rank::Role(5), caps, 4, Rank::Role(1)).is_ok());
        assert!(may_change_member_role(Rank::Role(5), caps, 5, Rank::Role(1)).is_err());
        assert!(may_change_member_role(Rank::Role(5), caps, 6, Rank::Role(1)).is_err());
    }

    #[test]
    fn a_manager_cannot_strip_roles_from_a_superior() {
        let err = may_change_member_role(Rank::Role(5), Caps::ROLE_MANAGE, 1, Rank::Role(9))
            .expect_err("denied");
        assert_eq!(err.code, ErrorCode::RankTooLow);
        assert!(err
            .detail
            .iter()
            .any(|(k, v)| k == "blocked_by" && v == "member"));
    }

    #[test]
    fn a_role_cannot_be_given_capabilities_the_editor_lacks() {
        // The escalation guard. Without it ROLE_MANAGE would imply everything.
        let caps = Caps::ROLE_MANAGE | Caps::CH_POST;
        assert!(may_edit_role(Rank::Role(5), caps, 1, Caps::CH_POST).is_ok());
        let err = may_edit_role(Rank::Role(5), caps, 1, Caps::SPACE_ADMIN).expect_err("denied");
        assert_eq!(err.code, ErrorCode::RankTooLow);
        assert!(
            err.detail
                .iter()
                .any(|(k, v)| k == "escalates" && v == "SPACE_ADMIN"),
            "{:?}",
            err.detail
        );
    }

    #[test]
    fn the_owner_can_grant_anything() {
        assert!(may_edit_role(Rank::Owner, Caps::ALL, 0, Caps::ALL).is_ok());
    }

    #[test]
    fn creating_a_role_needs_no_rank_but_still_cannot_escalate() {
        let caps = Caps::ROLE_MANAGE | Caps::CH_POST;
        // Even the lowest-standing manager may create a role.
        assert!(may_create_role(caps, Caps::CH_POST).is_ok());
        assert!(may_create_role(caps, Caps::NONE).is_ok());
        let err = may_create_role(caps, Caps::SPACE_ADMIN).expect_err("denied");
        assert_eq!(err.code, ErrorCode::RankTooLow);
        assert!(
            may_create_role(Caps::NONE, Caps::NONE).is_err(),
            "needs ROLE_MANAGE"
        );
    }

    #[test]
    fn a_role_cannot_be_moved_to_or_above_the_mover() {
        let caps = Caps::ROLE_MANAGE;
        assert!(may_reorder_to(Rank::Role(5), caps, 4).is_ok());
        assert!(may_reorder_to(Rank::Role(5), caps, 5).is_err());
    }

    #[test]
    fn acting_on_a_member_needs_both_the_capability_and_the_standing() {
        let caps = Caps::MEMBER_KICK;
        assert!(may_act_on_member(Rank::Role(5), caps, Caps::MEMBER_KICK, Rank::Role(1)).is_ok());
        assert_eq!(
            may_act_on_member(Rank::Role(5), caps, Caps::MEMBER_KICK, Rank::Role(7))
                .expect_err("denied")
                .code,
            ErrorCode::RankTooLow
        );
        assert_eq!(
            may_act_on_member(Rank::Role(5), Caps::NONE, Caps::MEMBER_KICK, Rank::Role(1))
                .expect_err("denied")
                .code,
            ErrorCode::CapDenied
        );
    }

    #[test]
    fn nobody_can_act_on_the_owner() {
        for actor in [Rank::Role(i32::MAX), Rank::Role(0), Rank::None] {
            assert!(
                may_act_on_member(actor, Caps::ALL, Caps::MEMBER_BAN, Rank::Owner).is_err(),
                "{actor:?} acted on the owner"
            );
        }
    }

    #[test]
    fn rank_of_reads_the_owner_flag_first() {
        assert_eq!(Rank::of(true, None), Rank::Owner);
        assert_eq!(Rank::of(false, Some(3)), Rank::Role(3));
        assert_eq!(Rank::of(false, None), Rank::None);
    }
}
