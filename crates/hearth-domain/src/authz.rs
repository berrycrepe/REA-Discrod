//! Capability resolution. RECON_SPEC.md §12.3.
//!
//! A pure function over a context struct, with no database access and no I/O, so the rules
//! can be tested exhaustively without fixtures. Everything the decision needs is gathered by
//! the caller and passed in.
//!
//! # Grant resolution: the documented semantics, after a reversal
//!
//! Draft 2 of the spec specified **Divergence 2**: role grants applied one at a time in
//! ascending `rank`, so the highest-ranked role's decision won per bit. Draft 6 reverted it,
//! and this module implements the documented union semantics instead:
//!
//! > deny of the base role → allow of the base role → **union** of every role deny →
//! > **union** of every role allow → member deny → member allow
//!
//! so within the role tier an allow anywhere beats a deny anywhere, regardless of rank.
//!
//! The reversal's reasoning, recorded here because the behaviour looks wrong until you see
//! it: the *space* tier is allow-only — a role's `caps` can add capabilities but cannot
//! subtract them — so a channel-tier deny applies to a capability that was granted at the
//! space tier and strips it. Muting therefore works under the ordinary configuration, where
//! members hold `CH_POST` from the space base and a `Muted` role denies it on the channel.
//! The allow-wins surprise needs an operator to have granted a channel-tier *allow* for
//! `CH_POST` to some other role the member also holds, and
//! [`a_role_tier_allow_defeats_a_role_tier_deny`] pins that case rather than hiding it.
//! The escape hatch is the member tier, which is applied last and beats every role.
//!
//! Reverting also removed a real cost: resolution is no longer order-dependent, so a tier
//! reduces to two precomputed masks.
//!
//! `rank` still governs **who may act on whom** (§12.4). It no longer governs resolution.
//!
//! # Tiers
//!
//! §16 Q9: shelves carry grants that their rooms inherit, resolved as a coarser tier beneath
//! the channel's own. A room's own grants therefore override its shelf's, and the inheritance
//! is live rather than copied — there is no sync flag and no drift.
//!
//! | §12.3 step | Status |
//! |---|---|
//! | 0. Hard gates (ban, membership, chat/thread access) | implemented |
//! | 1. Space base caps, role union | implemented |
//! | 2. Owner and admin | implemented, including Divergence 1 |
//! | 3. Shelf grants, then channel grants | implemented |
//! | 4. Mute | implemented |
//! | 5. Implied denials | implemented |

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

/// Which tier within a scope a grant belongs to.
///
/// This replaced a `rank: Option<i32>` field when Divergence 2 was reverted. Rank cannot
/// express the documented semantics — role grants are unioned, so their relative order is
/// not merely unused but meaningless — and leaving a rank on the struct would have invited
/// the belief that ordering them changes the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GrantSubject {
    /// The space's base role (`is_base`), applied first and overridden by everything.
    BaseRole,
    /// Any other role the actor holds. Every such grant in a scope is unioned.
    Role,
    /// A grant naming the actor directly. Applied last; beats every role.
    Member,
}

/// One grant, as stored in `grant_rule` or `shelf_grant`.
///
/// `allow` and `deny` are disjoint; `ck_grant_disjoint` enforces it in the database, so
/// "which wins inside one rule" is not a question this code has to answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantRule {
    pub subject: GrantSubject,
    pub allow: Caps,
    pub deny: Caps,
}

/// Applies one scope's grants in the documented order (§5.1, S1/S6).
///
/// Base role, then the union of role denies and the union of role allows as a single step,
/// then the member grant. Deny precedes allow at each tier, which is why an allow at the
/// role tier beats a deny at the role tier.
#[must_use]
pub fn apply_tier(caps: Caps, grants: &[GrantRule]) -> Caps {
    let mut caps = caps;

    for g in grants
        .iter()
        .filter(|g| g.subject == GrantSubject::BaseRole)
    {
        caps = caps.apply(g.allow, g.deny);
    }

    // The role tier collapses to two masks. This is the step Divergence 2 used to split
    // apart, and collapsing it is what makes resolution order-independent again.
    let mut role_allow = Caps::NONE;
    let mut role_deny = Caps::NONE;
    for g in grants.iter().filter(|g| g.subject == GrantSubject::Role) {
        role_allow |= g.allow;
        role_deny |= g.deny;
    }
    if !role_allow.is_empty() || !role_deny.is_empty() {
        caps = caps.apply(role_allow, role_deny);
    }

    for g in grants.iter().filter(|g| g.subject == GrantSubject::Member) {
        caps = caps.apply(g.allow, g.deny);
    }

    caps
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
    /// Grants on the shelf holding this room, inherited live (§16 Q9). Empty for a channel
    /// with no shelf, and for chats and threads, which hang off no shelf.
    pub shelf_grants: &'a [GrantRule],
    /// Grants on the channel itself. Applied after the shelf's, so a room overrides its
    /// shelf.
    pub channel_grants: &'a [GrantRule],
}

/// Resolves the actor's capabilities in a channel.
///
/// `Err(Gate)` means refused before capabilities were considered; `Ok(caps)` may still be
/// [`Caps::NONE`], which is a different thing — the actor is present and simply cannot do
/// anything, which is a denial rather than a missing resource.
pub fn resolve(ctx: &ChannelCtx<'_>, now: Timestamp) -> Result<Caps, Gate> {
    resolve_inner(ctx, now, &mut Recorder::off())
}

/// One step of a resolution, for §12.7's exposed trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    /// What this step was, in words an operator can act on.
    pub label: String,
    /// The capability set **after** the step.
    pub caps: Caps,
}

/// A resolution with its reasoning (§12.7).
///
/// Exposed because a permission system nobody can explain is a permission system nobody can
/// operate. The reversal of Divergence 2 made resolution order-independent, which weakens the
/// original argument for the trace — but the tiers still interact in ways that surprise
/// people, and "which of my six roles denied this" is still the question support gets asked.
#[derive(Debug, Clone)]
pub struct Trace {
    pub steps: Vec<TraceStep>,
    pub outcome: Result<Caps, Gate>,
}

/// Collects trace steps, or does nothing at all when tracing is off.
///
/// The label is built behind a closure so the untraced path — which is every authorization
/// check the server makes — allocates nothing.
struct Recorder {
    steps: Option<Vec<TraceStep>>,
}

impl Recorder {
    const fn off() -> Self {
        Self { steps: None }
    }
    const fn on() -> Self {
        Self {
            steps: Some(Vec::new()),
        }
    }
    fn push<F: FnOnce() -> String>(&mut self, label: F, caps: Caps) {
        if let Some(steps) = &mut self.steps {
            steps.push(TraceStep {
                label: label(),
                caps,
            });
        }
    }
    fn finish(self) -> Vec<TraceStep> {
        self.steps.unwrap_or_default()
    }
}

/// Resolves and records every step (§12.7).
///
/// Runs the identical code path as [`resolve`] — not a reimplementation that could drift
/// from it, which would make the trace actively misleading.
#[must_use]
pub fn resolve_traced(ctx: &ChannelCtx<'_>, now: Timestamp) -> Trace {
    let mut rec = Recorder::on();
    let outcome = resolve_inner(ctx, now, &mut rec);
    Trace {
        steps: rec.finish(),
        outcome,
    }
}

fn resolve_inner(ctx: &ChannelCtx<'_>, now: Timestamp, rec: &mut Recorder) -> Result<Caps, Gate> {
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

    // --- 1. Space base, then the union of held roles. Allow-only: a role's `caps` adds
    // capabilities and can never subtract them. Subtraction happens only at step 3.
    let mut caps = ctx.base_caps;
    rec.push(|| "space base role".into(), caps);
    caps |= ctx.role_caps;
    rec.push(|| "union of assigned roles".into(), caps);

    // --- 2. Owner and admin.
    // Both get ALL here. They part company at step 3: the owner bypasses channel grants and
    // the admin does not (Divergence 1), which is why `is_owner` is kept rather than folded
    // into a single `has_everything` flag.
    let is_owner = ctx.actor == ctx.space_owner;
    if is_owner {
        caps = Caps::ALL;
        rec.push(|| "space owner: all capabilities".into(), caps);
    } else if caps.contains(Caps::SPACE_ADMIN) {
        caps = Caps::ALL;
        rec.push(
            || "SPACE_ADMIN: all capabilities (still subject to grants)".into(),
            caps,
        );
    }

    // --- 3. Channel grants. Skipped for the owner: Divergence 1.
    //
    // The owner is the only unconditional authority in a space. An admin's ALL is still
    // subject to channel grants, so a space can have a private room that admins cannot read
    // — which is the point of the divergence, and the cost is that an admin can lock
    // themselves out of a room they created.
    if is_owner {
        rec.push(|| "owner bypasses grants (Divergence 1)".into(), caps);
    } else {
        // Shelf first, then the channel, so a room overrides the shelf it sits on (§16 Q9).
        if !ctx.shelf_grants.is_empty() {
            caps = apply_tier(caps, ctx.shelf_grants);
            let n = ctx.shelf_grants.len();
            rec.push(move || format!("shelf grants ({n})"), caps);
        }
        if !ctx.channel_grants.is_empty() {
            caps = apply_tier(caps, ctx.channel_grants);
            let n = ctx.channel_grants.len();
            rec.push(move || format!("channel grants ({n})"), caps);
        }
    }

    // --- 4. Mute. Overrides everything except the owner.
    if !is_owner && ctx.muted_until.is_some_and(|until| until > now) {
        caps &= Caps::WHILE_MUTED;
        rec.push(|| "muted: reading only".into(), caps);
    }

    // --- 5. Implied denials, last so nothing above can re-grant them.
    if !caps.contains(Caps::CH_VIEW) {
        caps &= !Caps::IMPLIED_BY_VIEW;
        rec.push(|| "no CH_VIEW: implied denials".into(), caps);
    }
    if !caps.contains(Caps::CH_POST) {
        caps &= !Caps::IMPLIED_BY_POST;
        rec.push(|| "no CH_POST: implied denials".into(), caps);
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
            shelf_grants: &[],
            channel_grants: &[],
        }
    }

    const fn role_grant(allow: Caps, deny: Caps) -> GrantRule {
        GrantRule {
            subject: GrantSubject::Role,
            allow,
            deny,
        }
    }
    const fn member_grant(allow: Caps, deny: Caps) -> GrantRule {
        GrantRule {
            subject: GrantSubject::Member,
            allow,
            deny,
        }
    }
    const fn base_grant(allow: Caps, deny: Caps) -> GrantRule {
        GrantRule {
            subject: GrantSubject::BaseRole,
            allow,
            deny,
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

    // ---------------------------------------------------------------- grant tiers

    #[test]
    fn a_channel_deny_strips_a_capability_granted_at_the_space_tier() {
        // The case the Divergence 2 reversal rests on, and the ordinary way muting is set
        // up: CH_POST comes from the space base role, a `Muted` role denies it on the
        // channel, and the deny wins because the space tier is allow-only.
        let grants = [role_grant(Caps::NONE, Caps::CH_POST)];
        let mut ctx = member_ctx();
        ctx.channel_grants = &grants;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(caps.contains(Caps::CH_VIEW), "a mute must not blind");
        assert!(!caps.contains(Caps::CH_POST), "the channel deny must win");
    }

    #[test]
    fn a_role_tier_allow_defeats_a_role_tier_deny() {
        // The documented behaviour, and the surprising one. Pinned deliberately: this is the
        // exact case Divergence 2 existed to invert, and reverting means owning it. Rank is
        // irrelevant here by construction — there is no rank to set.
        let grants = [
            role_grant(Caps::NONE, Caps::CH_POST),
            role_grant(Caps::CH_POST, Caps::NONE),
        ];
        let mut ctx = member_ctx();
        ctx.channel_grants = &grants;
        assert!(
            resolve(&ctx, now())
                .expect("allowed")
                .contains(Caps::CH_POST),
            "role allows are unioned and applied after role denies"
        );
    }

    #[test]
    fn role_grant_order_does_not_change_the_answer() {
        // The property the revert bought: a tier is two masks, so permuting it is a no-op.
        let a = role_grant(Caps::NONE, Caps::CH_POST);
        let b = role_grant(Caps::CH_ATTACH, Caps::NONE);
        let c = role_grant(Caps::CH_POST, Caps::CH_ATTACH);
        let mut ctx = member_ctx();
        let forward = [a, b, c];
        ctx.channel_grants = &forward;
        let first = resolve(&ctx, now()).expect("allowed");
        let backward = [c, b, a];
        ctx.channel_grants = &backward;
        assert_eq!(first, resolve(&ctx, now()).expect("allowed"));
    }

    #[test]
    fn a_member_grant_beats_every_role() {
        // The escape hatch: whatever the roles decided, naming the account settles it.
        let grants = [
            role_grant(Caps::CH_POST, Caps::NONE),
            member_grant(Caps::NONE, Caps::CH_POST),
        ];
        let mut ctx = member_ctx();
        ctx.channel_grants = &grants;
        assert!(
            !resolve(&ctx, now())
                .expect("allowed")
                .contains(Caps::CH_POST),
            "a member deny must beat a role allow"
        );
    }

    #[test]
    fn the_base_role_grant_is_the_weakest_tier() {
        let grants = [
            base_grant(Caps::NONE, Caps::CH_POST),
            role_grant(Caps::CH_POST, Caps::NONE),
        ];
        let mut ctx = member_ctx();
        ctx.channel_grants = &grants;
        assert!(
            resolve(&ctx, now())
                .expect("allowed")
                .contains(Caps::CH_POST),
            "a role must override the base role"
        );
    }

    #[test]
    fn a_channel_grant_overrides_its_shelf() {
        // §16 Q9: the shelf is a coarser tier, so the room has the last word.
        let shelf = [role_grant(Caps::NONE, Caps::CH_POST)];
        let channel = [role_grant(Caps::CH_POST, Caps::NONE)];
        let mut ctx = member_ctx();
        ctx.shelf_grants = &shelf;
        ctx.channel_grants = &channel;
        assert!(
            resolve(&ctx, now())
                .expect("allowed")
                .contains(Caps::CH_POST),
            "the room must be able to re-grant what its shelf denied"
        );
    }

    #[test]
    fn a_shelf_grant_applies_when_the_channel_is_silent() {
        // The whole point of the tier: configure once, inherit everywhere, no copying.
        let shelf = [role_grant(Caps::NONE, Caps::CH_POST)];
        let mut ctx = member_ctx();
        ctx.shelf_grants = &shelf;
        assert!(!resolve(&ctx, now())
            .expect("allowed")
            .contains(Caps::CH_POST));
    }

    #[test]
    fn a_shelf_deny_of_view_hides_the_room() {
        // Inheritance has to reach the implied denials, or a shelf-hidden room would still
        // be postable to.
        let shelf = [role_grant(Caps::NONE, Caps::CH_VIEW)];
        let mut ctx = member_ctx();
        ctx.shelf_grants = &shelf;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(!caps.contains(Caps::CH_VIEW));
        assert!(!caps.contains(Caps::CH_POST), "implied denials must follow");
    }

    #[test]
    fn grants_do_not_apply_to_the_owner() {
        // Divergence 1, kept.
        let grants = [member_grant(Caps::NONE, Caps::ALL)];
        let shelf = [member_grant(Caps::NONE, Caps::ALL)];
        let mut ctx = member_ctx();
        ctx.actor = ctx.space_owner;
        ctx.channel_grants = &grants;
        ctx.shelf_grants = &shelf;
        assert_eq!(resolve(&ctx, now()), Ok(Caps::ALL));
    }

    #[test]
    fn grants_do_apply_to_an_admin() {
        // The other half of Divergence 1, and the surprising half: ALL is not unconditional.
        let grants = [member_grant(Caps::NONE, Caps::CH_VIEW)];
        let mut ctx = member_ctx();
        ctx.role_caps = Caps::SPACE_ADMIN;
        ctx.channel_grants = &grants;
        let caps = resolve(&ctx, now()).expect("allowed");
        assert!(
            !caps.contains(Caps::CH_VIEW),
            "an admin must be deniable per channel"
        );
    }

    #[test]
    fn an_empty_tier_changes_nothing() {
        assert_eq!(apply_tier(Caps::CH_VIEW, &[]), Caps::CH_VIEW);
    }

    // ---------------------------------------------------------------- trace (§12.7)

    #[test]
    fn the_trace_ends_at_the_same_answer_as_the_plain_resolver() {
        // The trace must never be a second implementation. If these ever disagree the trace
        // is worse than useless, because it would be used to explain a decision it did not
        // make.
        let shelf = [role_grant(Caps::NONE, Caps::CH_ATTACH)];
        let channel = [role_grant(Caps::CH_ATTACH, Caps::CH_POST)];
        let mut ctx = member_ctx();
        ctx.shelf_grants = &shelf;
        ctx.channel_grants = &channel;
        let traced = resolve_traced(&ctx, now());
        assert_eq!(traced.outcome, resolve(&ctx, now()));
        let last = traced.steps.last().expect("at least one step");
        assert_eq!(Ok(last.caps), traced.outcome);
    }

    #[test]
    fn the_trace_names_every_tier_that_acted() {
        let shelf = [role_grant(Caps::NONE, Caps::CH_ATTACH)];
        let channel = [role_grant(Caps::NONE, Caps::CH_POST)];
        let mut ctx = member_ctx();
        ctx.shelf_grants = &shelf;
        ctx.channel_grants = &channel;
        let traced = resolve_traced(&ctx, now());
        let labels: Vec<&str> = traced.steps.iter().map(|s| s.label.as_str()).collect();
        assert!(
            labels.iter().any(|l| l.starts_with("shelf grants")),
            "{labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.starts_with("channel grants")),
            "{labels:?}"
        );
        assert!(labels.iter().any(|l| l.contains("base role")), "{labels:?}");
    }

    #[test]
    fn a_gated_trace_reports_the_gate_and_stops() {
        let mut ctx = member_ctx();
        ctx.is_member = false;
        let traced = resolve_traced(&ctx, now());
        assert_eq!(traced.outcome, Err(Gate::NotMember));
        assert!(
            traced.steps.is_empty(),
            "a gate must not leak partial capabilities: {:?}",
            traced.steps
        );
    }

    #[test]
    fn an_untraced_resolve_records_nothing() {
        // Guards the closure-behind-label optimisation: if `Recorder::off` ever started
        // collecting, every authorization check in the server would allocate.
        let mut rec = Recorder::off();
        let ctx = member_ctx();
        let _ = resolve_inner(&ctx, now(), &mut rec);
        assert!(rec.finish().is_empty());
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
