//! Notification preference resolution. RECON_SPEC.md §15 Phase 6.
//!
//! The spec specifies the *shape* — `notify_pref` keyed by (account, scope_kind, scope_id),
//! resolved global → space → channel — and the `suppress_broadcast` / `suppress_roles` /
//! `muted_until` columns, but not the semantics. §6 of the recon half, which covers
//! notifications, is entirely `[OBS] PENDING`, so nothing here is observed. These rules are
//! Hearth's own design, and every one of them is stated rather than left implicit.
//!
//! # Resolution
//!
//! The **most specific set value wins**, per field, independently. A channel preference that
//! sets only `muted_until` does not reset `level` to the default — it overrides the one field
//! it mentions and inherits the rest. Anything else makes a channel-level mute impossible to
//! express without restating every other field, and the restatement goes stale.
//!
//! # Mute
//!
//! `muted_until` in the future suppresses **delivery** and nothing else. The badge still
//! counts: `mention_count` increments, and unread stays unread. Silencing a direct mention
//! entirely is the one notification failure people describe as the product being broken,
//! whereas a badge they did not want is a mild annoyance. The cost is that a muted channel
//! can still show a number, which some people read as the mute not working.

use crate::clock::Timestamp;
use crate::ids::AccountId;

/// `notify_level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Every post.
    All,
    /// Only posts that mention you.
    Mentions,
    /// Nothing, mentions included.
    None,
}

impl Level {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mentions => "mentions",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "all" => Some(Self::All),
            "mentions" => Some(Self::Mentions),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// One stored preference row, with every field optional because each is independently set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pref {
    pub level: Option<Level>,
    pub suppress_broadcast: Option<bool>,
    pub suppress_roles: Option<bool>,
    pub muted_until: Option<Timestamp>,
}

/// The preference that applies, after resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    pub level: Level,
    pub suppress_broadcast: bool,
    pub suppress_roles: bool,
    pub muted_until: Option<Timestamp>,
}

impl Default for Resolved {
    /// Hearth's default: **every post in a chat or thread you are in, mentions only in a
    /// room.** A room can hold hundreds of people, and defaulting it to `All` means the first
    /// experience of joining a busy space is a flood the person then has to go and switch off.
    /// Expressed by the caller passing the right default, since this type cannot see the kind.
    fn default() -> Self {
        Self {
            level: Level::Mentions,
            suppress_broadcast: false,
            suppress_roles: false,
            muted_until: None,
        }
    }
}

impl Resolved {
    /// Whether delivery is currently muted.
    #[must_use]
    pub fn is_muted(&self, now: Timestamp) -> bool {
        self.muted_until.is_some_and(|until| until > now)
    }
}

/// Resolves global → space → channel, most specific set value winning per field.
///
/// Scopes are passed broadest first. A missing scope is simply `None`.
#[must_use]
pub fn resolve(base: Level, scopes: &[Option<Pref>]) -> Resolved {
    let mut out = Resolved {
        level: base,
        ..Resolved::default()
    };
    for pref in scopes.iter().flatten() {
        if let Some(level) = pref.level {
            out.level = level;
        }
        if let Some(v) = pref.suppress_broadcast {
            out.suppress_broadcast = v;
        }
        if let Some(v) = pref.suppress_roles {
            out.suppress_roles = v;
        }
        if let Some(v) = pref.muted_until {
            out.muted_until = Some(v);
        }
    }
    out
}

/// Why a post reached, or did not reach, one account.
///
/// Returned rather than a bare bool so the reason can be logged and tested. A notification
/// that silently did not happen is the hardest kind of bug to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Deliver, and count it as a mention.
    Mention,
    /// Deliver as ordinary activity.
    Post,
    /// Count towards the badge but send nothing (§ mute, above).
    BadgeOnly,
    /// Nothing at all.
    Nothing(Skip),
}

/// Why nothing was delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// You wrote it.
    OwnPost,
    /// You cannot see the channel (§12.6 rule 8). Checked before anything else.
    NotVisible,
    /// You blocked the author.
    Blocked,
    /// Level `none`.
    LevelNone,
    /// Level `mentions`, and this post does not mention you.
    NotMentioned,
    /// You are mentioned only by `@all`, and you suppress broadcasts.
    BroadcastSuppressed,
    /// You are mentioned only through a role, and you suppress role mentions.
    RolesSuppressed,
}

impl Outcome {
    /// Whether this increments `mention_count`.
    #[must_use]
    pub const fn counts_as_mention(self) -> bool {
        matches!(self, Self::Mention | Self::BadgeOnly)
    }

    /// Whether a notification job should be enqueued.
    #[must_use]
    pub const fn delivers(self) -> bool {
        matches!(self, Self::Mention | Self::Post)
    }
}

/// How one account is mentioned by a post, most direct first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Targeting {
    /// Named by `@[id]`, or the author of a post this one replies to with `reply_pings`.
    pub direct: bool,
    /// Named through `&[role]` for a role they hold.
    pub via_role: bool,
    /// Named by `@all`.
    pub via_broadcast: bool,
}

/// The whole decision for one (post, recipient) pair.
///
/// `can_view` comes from the capability resolver and is checked **first**: §12.6 rule 8 says
/// unread and mention state are never computed for an invisible channel, and computing them
/// and then withholding delivery would still leave the count as a side channel.
#[must_use]
pub fn decide(
    recipient: AccountId,
    author: Option<AccountId>,
    can_view: bool,
    blocked_author: bool,
    pref: &Resolved,
    targeting: Targeting,
    now: Timestamp,
) -> Outcome {
    if !can_view {
        return Outcome::Nothing(Skip::NotVisible);
    }
    if author == Some(recipient) {
        return Outcome::Nothing(Skip::OwnPost);
    }
    if blocked_author {
        // Not a contradiction of §12.5.2 rule 1: the post stays visible in the room, exactly
        // as that rule requires. What is suppressed is the notification, which is a surface
        // of its own and the one a block is actually about.
        return Outcome::Nothing(Skip::Blocked);
    }

    // Suppressions narrow *how* you can be mentioned, before the level is consulted, so that
    // a suppressed-only mention falls through to the level's ordinary handling rather than
    // being treated as a mention the level would have delivered.
    let mentioned = targeting.direct
        || (targeting.via_role && !pref.suppress_roles)
        || (targeting.via_broadcast && !pref.suppress_broadcast);

    if mentioned {
        return if pref.level == Level::None {
            Outcome::Nothing(Skip::LevelNone)
        } else if pref.is_muted(now) {
            Outcome::BadgeOnly
        } else {
            Outcome::Mention
        };
    }

    // Not mentioned, or mentioned only in a way that is suppressed. Report the suppression as
    // the reason when it was the only route, because "not mentioned" would be misleading in a
    // log someone is reading to work out why they missed something.
    let suppressed = if targeting.via_broadcast && pref.suppress_broadcast {
        Some(Skip::BroadcastSuppressed)
    } else if targeting.via_role && pref.suppress_roles {
        Some(Skip::RolesSuppressed)
    } else {
        None
    };

    match pref.level {
        Level::None => Outcome::Nothing(Skip::LevelNone),
        Level::Mentions => Outcome::Nothing(suppressed.unwrap_or(Skip::NotMentioned)),
        Level::All => {
            if pref.is_muted(now) {
                Outcome::Nothing(suppressed.unwrap_or(Skip::NotMentioned))
            } else {
                Outcome::Post
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Timestamp;

    fn t(secs: i64) -> Timestamp {
        chrono::DateTime::from_timestamp(secs, 0).expect("timestamp")
    }

    fn acct(n: u8) -> AccountId {
        let mut bytes = [0u8; 16];
        bytes[15] = n;
        AccountId::from_uuid(uuid::Uuid::from_bytes(bytes))
    }

    fn pref(level: Level) -> Resolved {
        Resolved {
            level,
            ..Resolved::default()
        }
    }

    #[test]
    fn the_most_specific_set_value_wins_per_field() {
        let global = Pref {
            level: Some(Level::All),
            suppress_roles: Some(true),
            ..Pref::default()
        };
        let space = Pref {
            level: Some(Level::Mentions),
            ..Pref::default()
        };
        // The channel sets only a mute; it must not reset level or suppress_roles.
        let channel = Pref {
            muted_until: Some(t(100)),
            ..Pref::default()
        };
        let r = resolve(Level::Mentions, &[Some(global), Some(space), Some(channel)]);
        assert_eq!(r.level, Level::Mentions, "space's level wins over global's");
        assert!(r.suppress_roles, "global's suppression must survive");
        assert_eq!(r.muted_until, Some(t(100)));
    }

    #[test]
    fn an_absent_scope_changes_nothing() {
        let global = Pref {
            level: Some(Level::All),
            ..Pref::default()
        };
        let r = resolve(Level::Mentions, &[Some(global), None, None]);
        assert_eq!(r.level, Level::All);
    }

    #[test]
    fn an_invisible_channel_is_decided_before_anything_else() {
        // §12.6 rule 8. Even a direct mention from an unblocked author at level All.
        let out = decide(
            acct(1),
            Some(acct(2)),
            false,
            false,
            &pref(Level::All),
            Targeting {
                direct: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Nothing(Skip::NotVisible));
        assert!(!out.counts_as_mention(), "the badge is a side channel too");
        assert!(!out.delivers());
    }

    #[test]
    fn you_are_never_notified_of_your_own_post() {
        let out = decide(
            acct(1),
            Some(acct(1)),
            true,
            false,
            &pref(Level::All),
            Targeting {
                direct: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Nothing(Skip::OwnPost));
    }

    #[test]
    fn a_mention_in_a_muted_channel_badges_without_delivering() {
        // The documented mute semantics, and the case Phase 6's done-criteria name.
        let p = Resolved {
            level: Level::All,
            muted_until: Some(t(100)),
            ..Resolved::default()
        };
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting {
                direct: true,
                ..Targeting::default()
            },
            t(50),
        );
        assert_eq!(out, Outcome::BadgeOnly);
        assert!(out.counts_as_mention());
        assert!(!out.delivers());

        // Once the mute expires, the same post would deliver.
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting {
                direct: true,
                ..Targeting::default()
            },
            t(150),
        );
        assert_eq!(out, Outcome::Mention);
    }

    #[test]
    fn a_mute_silences_ordinary_activity_without_badging_it() {
        let p = Resolved {
            level: Level::All,
            muted_until: Some(t(100)),
            ..Resolved::default()
        };
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting::default(),
            t(50),
        );
        assert_eq!(out, Outcome::Nothing(Skip::NotMentioned));
        assert!(!out.counts_as_mention());
    }

    #[test]
    fn level_none_beats_even_a_direct_mention() {
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &pref(Level::None),
            Targeting {
                direct: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Nothing(Skip::LevelNone));
        assert!(!out.counts_as_mention(), "level none means no badge either");
    }

    #[test]
    fn suppressions_apply_to_the_route_they_name_and_no_other() {
        let p = Resolved {
            level: Level::Mentions,
            suppress_broadcast: true,
            suppress_roles: true,
            ..Resolved::default()
        };
        // Broadcast only: suppressed, and the reason says so rather than "not mentioned".
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting {
                via_broadcast: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Nothing(Skip::BroadcastSuppressed));

        // Role only: likewise.
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting {
                via_role: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Nothing(Skip::RolesSuppressed));

        // A direct mention is untouched by either suppression.
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting {
                direct: true,
                via_role: true,
                via_broadcast: true,
            },
            t(0),
        );
        assert_eq!(out, Outcome::Mention);
    }

    #[test]
    fn a_suppressed_mention_still_delivers_at_level_all() {
        // It stops being a *mention*, not a post. Someone who reads everything and merely
        // dislikes being pinged by @all should still see the message.
        let p = Resolved {
            level: Level::All,
            suppress_broadcast: true,
            ..Resolved::default()
        };
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            false,
            &p,
            Targeting {
                via_broadcast: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Post);
        assert!(!out.counts_as_mention());
    }

    #[test]
    fn blocking_the_author_stops_the_notification_not_the_post() {
        let out = decide(
            acct(1),
            Some(acct(2)),
            true,
            true,
            &pref(Level::All),
            Targeting {
                direct: true,
                ..Targeting::default()
            },
            t(0),
        );
        assert_eq!(out, Outcome::Nothing(Skip::Blocked));
    }

    #[test]
    fn a_system_post_with_no_author_still_notifies() {
        let out = decide(
            acct(1),
            None,
            true,
            false,
            &pref(Level::All),
            Targeting::default(),
            t(0),
        );
        assert_eq!(out, Outcome::Post);
    }

    #[test]
    fn levels_round_trip_through_their_wire_names() {
        for l in [Level::All, Level::Mentions, Level::None] {
            assert_eq!(Level::parse(l.as_str()), Some(l));
        }
        assert_eq!(Level::parse("loud"), None);
    }
}
