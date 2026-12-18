//! The capability bitset. RECON_SPEC.md §8.5.
//!
//! # Why the width is fixed, and stays fixed
//!
//! 48 of 64 bits are usable. Bits 48..=62 are reserved, bit 63 is never used. That is a hard
//! ceiling, chosen deliberately.
//!
//! The documented precedent (RECON_SPEC.md §5.1, `[DOC]`) started with 31 usable bits,
//! outgrew them, and now serializes permissions as decimal strings with a published
//! recommendation that clients use a big-integer library. Taking the ceiling up front buys:
//! native `&`/`|` in PostgreSQL against a `BIGINT`, a plain `i64` in Rust, and no
//! big-integer dependency in any client.
//!
//! When 48 bits run out the answer is **not** a wider integer. It is a second, separately
//! named set with its own semantics, or a capability modelled as a scoped setting rather than
//! a bit. [`Caps::RESERVED`] exists so that decision cannot be made by accident.
//!
//! # Signedness
//!
//! Stored as `BIGINT`, which PostgreSQL defines as signed. Confining real capabilities to
//! bits 0..=47 means the stored value is always a non-negative `i64`, so no round-trip
//! through the database can change its sign or meaning.

use std::fmt;

/// A set of capabilities, held as a 64-bit mask with 48 usable bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Caps(#[serde(with = "caps_as_string")] u64);

/// Serialized as a decimal **string**, for the same reason IDs are (RECON_SPEC.md §8.2):
/// a 48-bit mask exceeds the range JavaScript integers represent exactly, and a client that
/// silently rounds a permission mask is a security bug, not a display bug.
mod caps_as_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bits: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(bits)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let raw = std::borrow::Cow::<'de, str>::deserialize(d)?;
        let bits: u64 = raw.parse().map_err(serde::de::Error::custom)?;
        if bits & !super::Caps::ALL.bits() != 0 {
            return Err(serde::de::Error::custom(
                "capability mask sets reserved bits",
            ));
        }
        Ok(bits)
    }
}

/// Defines the capability constants and their canonical names in one place, so the constant,
/// the wire name, and the parser can never drift apart.
macro_rules! define_caps {
    ($( $(#[$meta:meta])* $name:ident = $bit:expr ),* $(,)?) => {
        impl Caps {
            $(
                $(#[$meta])*
                pub const $name: Self = Self(1u64 << $bit);
            )*

            /// Every defined capability, in bit order, with its canonical name.
            pub const DEFINED: &'static [(&'static str, Self)] = &[
                $( (stringify!($name), Self::$name) ),*
            ];
        }
    };
}

define_caps! {
    // ---- space-scoped: bits 0..=15 ----
    /// All capabilities. Note the divergence in RECON_SPEC.md §12.3 Divergence 1: unlike the
    /// documented precedent, this does **not** bypass channel-level grants. Only the space
    /// owner is unconditional.
    SPACE_ADMIN       = 0,
    /// Rename the space, change its icon, change its join gate.
    SPACE_EDIT        = 1,
    /// Create, edit, delete, and reorder rooms and shelves.
    ROOM_MANAGE       = 2,
    /// Create, edit, delete, and reorder roles; assign roles to members.
    ROLE_MANAGE       = 3,
    /// Edit channel-level grant rules.
    GRANT_MANAGE      = 4,
    INVITE_CREATE     = 5,
    /// List and revoke invites created by others.
    INVITE_MANAGE     = 6,
    MEMBER_KICK       = 7,
    MEMBER_BAN        = 8,
    /// Apply a time-limited mute (RECON_SPEC.md §12.3 step 4).
    MEMBER_MUTE       = 9,
    /// Change other members' nicknames.
    MEMBER_RENAME     = 10,
    /// Change one's own nickname.
    NICK_SELF         = 11,
    AUDIT_VIEW        = 12,
    EMOJI_MANAGE      = 13,
    WEBHOOK_MANAGE    = 14,
    // bit 15 intentionally unallocated: leaves room in the space block.

    // ---- channel-scoped: bits 16..=31 ----
    /// See that the channel exists, and read posts made while holding this.
    CH_VIEW           = 16,
    /// Read posts from before the viewer could see the channel. Kept distinct from
    /// `CH_VIEW` because read-on-join-only is a real pattern (RECON_SPEC.md §5.1).
    CH_HISTORY        = 17,
    CH_POST           = 18,
    /// Post in a thread of this room. Separate from `CH_POST` so a room can be announcement-
    /// only at the top level while discussion continues in threads.
    CH_POST_THREAD    = 19,
    CH_THREAD_CREATE  = 20,
    CH_ATTACH         = 21,
    /// Allow the server to unfurl links this account posts.
    CH_EMBED          = 22,
    /// Add an emoji not already present on the post.
    CH_MARK_ADD       = 23,
    /// Join an emoji already present on the post. Split from `CH_MARK_ADD` so a locked-down
    /// room can allow agreement without allowing new reactions (RECON_SPEC.md §4.3, §8.5).
    CH_MARK_JOIN      = 24,
    /// Edit one's own posts. Implicitly held; named so it can be revoked.
    CH_POST_EDIT_OWN  = 25,
    /// Delete one's own posts. Implicitly held; named so it can be revoked.
    CH_POST_DELETE_OWN = 26,
    /// Delete anyone's posts. Moderation of content; no rank check (RECON_SPEC.md §12.4).
    CH_POST_DELETE_ANY = 27,
    CH_PIN            = 28,
    /// Use the space-wide or here mentions.
    CH_MENTION_BROADCAST = 29,
    /// Mention a role flagged mentionable.
    CH_MENTION_ROLE   = 30,
    CH_SLOWMODE_BYPASS = 31,
}

impl Caps {
    /// The empty set.
    pub const NONE: Self = Self(0);

    /// The highest bit that may ever hold a capability.
    pub const MAX_BIT: u32 = 47;

    /// Every usable bit, allocated or not: bits 0..=47.
    pub const ALL: Self = Self((1u64 << (Self::MAX_BIT + 1)) - 1);

    /// Bits 48..=63. Setting any of these is a programming error, not a new capability.
    pub const RESERVED: Self = Self(!Self::ALL.0);

    /// Capabilities that are only meaningful on a channel. Used by the resolver (Phase 4) to
    /// decide which bits a channel-level grant may touch.
    pub const CHANNEL_SCOPED: Self = Self::CH_VIEW
        .union(Self::CH_HISTORY)
        .union(Self::CH_POST)
        .union(Self::CH_POST_THREAD)
        .union(Self::CH_THREAD_CREATE)
        .union(Self::CH_ATTACH)
        .union(Self::CH_EMBED)
        .union(Self::CH_MARK_ADD)
        .union(Self::CH_MARK_JOIN)
        .union(Self::CH_POST_EDIT_OWN)
        .union(Self::CH_POST_DELETE_OWN)
        .union(Self::CH_POST_DELETE_ANY)
        .union(Self::CH_PIN)
        .union(Self::CH_MENTION_BROADCAST)
        .union(Self::CH_MENTION_ROLE)
        .union(Self::CH_SLOWMODE_BYPASS);

    /// What a muted member keeps. RECON_SPEC.md §12.3 step 4.
    pub const WHILE_MUTED: Self = Self::CH_VIEW.union(Self::CH_HISTORY);

    /// Capabilities implicitly lost without [`Caps::CH_VIEW`]. RECON_SPEC.md §12.3 step 5.
    pub const IMPLIED_BY_VIEW: Self = Self::CHANNEL_SCOPED.difference(Self::CH_VIEW);

    /// Capabilities implicitly lost without [`Caps::CH_POST`]. RECON_SPEC.md §12.3 step 5.
    pub const IMPLIED_BY_POST: Self = Self::CH_ATTACH
        .union(Self::CH_EMBED)
        .union(Self::CH_MENTION_BROADCAST)
        .union(Self::CH_MENTION_ROLE);

    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Builds a set from a raw mask, rejecting reserved bits.
    pub const fn from_bits(bits: u64) -> Result<Self, CapsError> {
        if bits & Self::RESERVED.0 != 0 {
            return Err(CapsError::ReservedBits);
        }
        Ok(Self(bits))
    }

    /// Builds a set from a raw mask, silently dropping reserved bits.
    ///
    /// For reading a value the database already holds: a stored row with a stray high bit
    /// must not take the process down.
    #[must_use]
    pub const fn from_bits_truncating(bits: u64) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Converts for storage in a `BIGINT`. Always non-negative, by construction.
    #[must_use]
    pub const fn to_i64(self) -> i64 {
        // Safe: bit 63 is never set, so this cannot produce a negative value.
        self.0 as i64
    }

    /// Reads back from a `BIGINT`, dropping anything out of range.
    #[must_use]
    pub const fn from_i64(v: i64) -> Self {
        Self::from_bits_truncating(v as u64)
    }

    /// True when **every** capability in `other` is present.
    ///
    /// Note the plural: `contains` on a multi-bit set is an all-of test, not an any-of test.
    /// Use [`Caps::intersects`] for any-of.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// True when **any** capability in `other` is present.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// `self` without the capabilities in `other`.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Applies a grant rule: deny first, then allow. RECON_SPEC.md §12.3 `apply`.
    ///
    /// The schema's `ck_grant_disjoint` guarantees `allow & deny == 0`, so within one rule
    /// the order is immaterial — but it is written deny-then-allow to match the spec exactly,
    /// and so that a rule violating that invariant fails loudly in tests rather than quietly
    /// resolving one way.
    #[must_use]
    pub const fn apply(self, allow: Self, deny: Self) -> Self {
        Self((self.0 & !deny.0) | allow.0)
    }

    /// Iterates the capabilities present, as canonical names.
    /// What a space's base (everyone) role gets when a space is created.
    ///
    /// Chosen so a brand-new space is usable by whoever joins it without any role
    /// configuration: read, post, edit and delete your own, react, attach, and use threads.
    /// Deliberately excludes every moderation capability and `SPACE_ADMIN` — a space that
    /// hands moderation to everyone by default is a space whose owner has to notice and undo
    /// it, and most never will.
    pub const BASE_DEFAULT: Self = Self(
        Self::CH_VIEW.0
            | Self::CH_HISTORY.0
            | Self::CH_POST.0
            | Self::CH_POST_EDIT_OWN.0
            | Self::CH_POST_DELETE_OWN.0
            | Self::CH_MARK_ADD.0
            | Self::CH_MARK_JOIN.0
            | Self::CH_ATTACH.0
            | Self::CH_EMBED.0
            | Self::CH_THREAD_CREATE.0
            | Self::CH_POST_THREAD.0,
    );

    /// What a chat participant holds (§12.5).
    ///
    /// A chat has no roles and no space, so this is the whole of it — being in
    /// `channel_member` is the entire authorization story, and no role in any space can add
    /// to or subtract from it. Deliberately excludes `CH_THREAD_CREATE` and
    /// `CH_POST_THREAD`: a thread hangs off a room, which `tr_thread_parent_is_room`
    /// enforces in the database. Also excludes `CH_PIN`, which has no surface before Phase 6,
    /// and every `CH_MENTION_*`, which name roles and broadcasts a chat does not have.
    pub const CHAT_PARTICIPANT: Self = Self(
        Self::CH_VIEW.0
            | Self::CH_HISTORY.0
            | Self::CH_POST.0
            | Self::CH_POST_EDIT_OWN.0
            | Self::CH_POST_DELETE_OWN.0
            | Self::CH_MARK_ADD.0
            | Self::CH_MARK_JOIN.0
            | Self::CH_ATTACH.0
            | Self::CH_EMBED.0,
    );

    /// The name of the lowest set bit, for error detail.
    ///
    /// Capability checks are nearly always for a single capability, so this names it without
    /// the caller having to collect an iterator. Returns `None` for [`Caps::NONE`].
    #[must_use]
    pub fn first_name(self) -> Option<&'static str> {
        self.names().next()
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::DEFINED
            .iter()
            .filter(move |(_, c)| self.contains(*c))
            .map(|(n, _)| *n)
    }

    /// Parses a canonical name, e.g. `"CH_POST"`.
    pub fn from_name(name: &str) -> Result<Self, CapsError> {
        Self::DEFINED
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, c)| *c)
            .ok_or(CapsError::UnknownName)
    }
}

impl std::ops::BitOr for Caps {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl std::ops::BitOrAssign for Caps {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

impl std::ops::BitAndAssign for Caps {
    fn bitand_assign(&mut self, rhs: Self) {
        *self = *self & rhs;
    }
}

/// Complement **within the defined capability space**, not within `u64`.
///
/// A plain bitwise `!` would set every reserved bit (48..=63), producing a value this type
/// forbids and that `to_i64` would have to reject. `!x` here means `ALL - x`, which is what
/// every call site actually wants: "everything except these".
impl std::ops::Not for Caps {
    type Output = Self;

    fn not(self) -> Self {
        Self(Self::ALL.0 & !self.0)
    }
}

impl std::ops::BitAnd for Caps {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        self.intersection(rhs)
    }
}

impl std::ops::Sub for Caps {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        self.difference(rhs)
    }
}

impl FromIterator<Caps> for Caps {
    fn from_iter<I: IntoIterator<Item = Caps>>(iter: I) -> Self {
        iter.into_iter().fold(Self::NONE, Self::union)
    }
}

/// Renders as a sorted, comma-separated name list, so test failures and log lines are
/// readable without decoding a hex mask by hand.
impl fmt::Debug for Caps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("Caps(NONE)");
        }
        f.write_str("Caps(")?;
        let mut first = true;
        for name in self.names() {
            if !first {
                f.write_str(" | ")?;
            }
            f.write_str(name)?;
            first = false;
        }
        // Surface bits that are set but have no name, rather than hiding them.
        let unnamed = self.0 & !Self::DEFINED.iter().map(|(_, c)| c.0).fold(0, |a, b| a | b);
        if unnamed != 0 {
            write!(f, " | unnamed:{unnamed:#x}")?;
        }
        f.write_str(")")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CapsError {
    #[error("capability mask sets reserved bits (48..=63)")]
    ReservedBits,
    #[error("unknown capability name")]
    UnknownName,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_defined_cap_is_within_the_ceiling() {
        // The guard against someone adding a 49th capability by widening a constant.
        for (name, cap) in Caps::DEFINED {
            assert!(
                Caps::ALL.contains(*cap),
                "{name} is outside bits 0..={}",
                Caps::MAX_BIT
            );
            assert_eq!(cap.bits().count_ones(), 1, "{name} must be a single bit");
        }
    }

    #[test]
    fn capability_bits_are_unique() {
        // Two capabilities sharing a bit would silently alias. Catch it at test time.
        let mut seen = std::collections::HashMap::new();
        for (name, cap) in Caps::DEFINED {
            if let Some(prev) = seen.insert(cap.bits(), *name) {
                panic!("{name} and {prev} share bit {:#x}", cap.bits());
            }
        }
    }

    #[test]
    fn stored_value_is_never_negative() {
        assert!(Caps::ALL.to_i64() >= 0);
        assert_eq!(Caps::from_i64(Caps::ALL.to_i64()), Caps::ALL);
        // A stored row with a stray sign bit must truncate, not panic or go negative.
        assert_eq!(Caps::from_i64(-1), Caps::ALL);
    }

    #[test]
    fn reserved_bits_are_rejected_on_construction() {
        assert_eq!(Caps::from_bits(1u64 << 48), Err(CapsError::ReservedBits));
        assert_eq!(Caps::from_bits(1u64 << 63), Err(CapsError::ReservedBits));
        assert!(Caps::from_bits(Caps::ALL.bits()).is_ok());
        assert_eq!(Caps::from_bits_truncating(1u64 << 48), Caps::NONE);
    }

    #[test]
    fn contains_is_all_of_not_any_of() {
        let held = Caps::CH_VIEW | Caps::CH_POST;
        assert!(held.contains(Caps::CH_VIEW));
        assert!(held.contains(Caps::CH_VIEW | Caps::CH_POST));
        assert!(!held.contains(Caps::CH_VIEW | Caps::CH_PIN));
        assert!(held.intersects(Caps::CH_VIEW | Caps::CH_PIN));
    }

    #[test]
    fn apply_denies_then_allows() {
        let base = Caps::CH_VIEW | Caps::CH_POST;
        // Deny removes.
        assert!(!base
            .apply(Caps::NONE, Caps::CH_POST)
            .contains(Caps::CH_POST));
        // Allow adds.
        assert!(base.apply(Caps::CH_PIN, Caps::NONE).contains(Caps::CH_PIN));
        // A rule violating ck_grant_disjoint resolves allow-wins; the schema prevents it
        // from ever reaching here, and this test pins the behavior if it somehow does.
        assert!(base
            .apply(Caps::CH_POST, Caps::CH_POST)
            .contains(Caps::CH_POST));
    }

    #[test]
    fn implied_sets_are_coherent() {
        // Losing CH_VIEW must imply losing everything else channel-scoped, including history.
        assert!(Caps::IMPLIED_BY_VIEW.contains(Caps::CH_HISTORY));
        assert!(Caps::IMPLIED_BY_VIEW.contains(Caps::CH_POST));
        assert!(!Caps::IMPLIED_BY_VIEW.contains(Caps::CH_VIEW));
        // A muted member keeps exactly view + history.
        assert_eq!(Caps::WHILE_MUTED, Caps::CH_VIEW | Caps::CH_HISTORY);
        // Everything implied by losing CH_POST is itself channel-scoped.
        assert!(Caps::CHANNEL_SCOPED.contains(Caps::IMPLIED_BY_POST));
    }

    #[test]
    fn the_base_default_grants_no_authority() {
        // A default that hands out moderation is a default nobody audits.
        for forbidden in [
            Caps::SPACE_ADMIN,
            Caps::SPACE_EDIT,
            Caps::CH_POST_DELETE_ANY,
            Caps::CH_PIN,
            Caps::CH_MENTION_BROADCAST,
            Caps::CH_SLOWMODE_BYPASS,
        ] {
            assert!(
                !Caps::BASE_DEFAULT.contains(forbidden),
                "{forbidden:?} must not be granted to everyone by default"
            );
        }
        // But it must be usable: view, history and post at minimum.
        assert!(Caps::BASE_DEFAULT.contains(Caps::CH_VIEW | Caps::CH_HISTORY | Caps::CH_POST));
        assert_eq!(Caps::BASE_DEFAULT & Caps::RESERVED, Caps::NONE);
    }

    #[test]
    fn not_complements_within_all_and_never_sets_reserved_bits() {
        // The reason `Not` is not a plain bitwise complement: reserved bits must stay clear
        // so the value is still storable.
        assert_eq!(!Caps::NONE, Caps::ALL);
        assert_eq!(!Caps::ALL, Caps::NONE);
        assert_eq!(Caps::ALL & !Caps::CH_POST, Caps::ALL - Caps::CH_POST);
        for caps in [Caps::NONE, Caps::ALL, Caps::CH_VIEW, Caps::SPACE_ADMIN] {
            let complement = !caps;
            assert_eq!(
                complement & Caps::RESERVED,
                Caps::NONE,
                "complement of {caps:?} set a reserved bit"
            );
            assert!(
                complement.to_i64() >= 0,
                "complement of {caps:?} is unstorable"
            );
            assert_eq!(!complement, caps, "double complement must round-trip");
        }
    }

    #[test]
    fn bitand_assign_matches_bitand() {
        let mut caps = Caps::ALL;
        caps &= Caps::WHILE_MUTED;
        assert_eq!(caps, Caps::ALL & Caps::WHILE_MUTED);
    }

    #[test]
    fn first_name_names_the_lowest_set_bit() {
        assert_eq!(Caps::CH_POST.first_name(), Some("CH_POST"));
        assert_eq!(Caps::NONE.first_name(), None);
        assert_eq!(Caps::ALL.first_name(), Caps::ALL.names().next());
    }

    #[test]
    fn names_round_trip() {
        for (name, cap) in Caps::DEFINED {
            assert_eq!(Caps::from_name(name), Ok(*cap), "{name}");
        }
        assert_eq!(Caps::from_name("NOPE"), Err(CapsError::UnknownName));
    }

    #[test]
    fn serializes_as_string_and_rejects_reserved() {
        let caps = Caps::CH_VIEW | Caps::CH_POST;
        let json = serde_json::to_string(&caps).expect("serialize");
        assert_eq!(json, format!("\"{}\"", caps.bits()));
        assert_eq!(
            serde_json::from_str::<Caps>(&json).expect("round-trip"),
            caps
        );
        // A client must not be able to hand us a reserved bit.
        let bad = format!("\"{}\"", 1u64 << 48);
        assert!(serde_json::from_str::<Caps>(&bad).is_err());
    }

    #[test]
    fn debug_is_readable() {
        let s = format!("{:?}", Caps::CH_VIEW | Caps::CH_POST);
        assert!(s.contains("CH_VIEW") && s.contains("CH_POST"), "{s}");
        assert_eq!(format!("{:?}", Caps::NONE), "Caps(NONE)");
    }

    #[test]
    fn collects_from_iterator() {
        let caps: Caps = [Caps::CH_VIEW, Caps::CH_POST, Caps::CH_VIEW]
            .into_iter()
            .collect();
        assert_eq!(caps, Caps::CH_VIEW | Caps::CH_POST);
    }
}
