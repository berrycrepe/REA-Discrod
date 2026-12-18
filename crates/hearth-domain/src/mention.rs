//! Mention extraction. RECON_SPEC.md §15 Phase 6, "write-time mention extraction".
//!
//! # Syntax
//!
//! Mentions are **bracketed and id-based**:
//!
//! ```text
//! @[<uuid>]   an account
//! &[<uuid>]   a role
//! #[<uuid>]   a channel link
//! @all        everyone who can view the channel
//! ```
//!
//! Two decisions worth stating, because both have consequences a client can feel.
//!
//! **Bracketed.** A bare `@` followed by a word is prose. Someone writing "email me @ work"
//! or "@ the standup" pings nobody, and no escaping rule has to be learned or remembered.
//! The cost is that clients must render the markup, which they must do anyway to show a
//! display name rather than a UUID.
//!
//! **Id-based rather than handle-based.** A mention survives a rename, and renaming an
//! account can never silently redirect existing mentions at someone else — which handle-based
//! mentions permit the moment a handle is freed and re-registered. The cost is that the
//! server cannot tell, from the body alone, whether the author meant the account that id now
//! belongs to; it only knows they named that id.
//!
//! Extraction is **pure and syntactic**: it finds well-formed tokens and nothing else. It
//! does not decide whether the ids exist, whether the author may ping them, or whether anyone
//! is notified — §12.6 rule 8 and the notification rules in [`crate::notify`] do that, with
//! the capability resolver, at a layer that can see the database.

use std::collections::BTreeSet;

use crate::ids::{AccountId, ChannelId, RoleId};

/// One extracted mention, in the order it first appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mention {
    Account(AccountId),
    Role(RoleId),
    Channel(ChannelId),
    /// `@all`. Costs `CH_MENTION_BROADCAST`, checked by the caller.
    Broadcast,
}

/// What a body mentions, deduplicated, each kind in first-appearance order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mentions {
    pub accounts: Vec<AccountId>,
    pub roles: Vec<RoleId>,
    pub channels: Vec<ChannelId>,
    pub broadcast: bool,
}

impl Mentions {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
            && self.roles.is_empty()
            && self.channels.is_empty()
            && !self.broadcast
    }

    /// Total distinct targets, `@all` counted as one.
    #[must_use]
    pub fn len(&self) -> usize {
        self.accounts.len() + self.roles.len() + self.channels.len() + usize::from(self.broadcast)
    }
}

/// The most mentions one post may carry.
///
/// A cap belongs here rather than in a handler because every caller needs the same one: the
/// fan-out cost of a post is linear in its mentions, and a body is cheap to write.
pub const MAX_MENTIONS: usize = 64;

/// Extracts every well-formed mention from a body.
///
/// Malformed tokens (`@[notauuid]`, an unclosed `@[`) are left as text rather than reported:
/// a mention that fails to parse should look like what it is on screen, not reject the post.
/// Anything past [`MAX_MENTIONS`] distinct targets is dropped, so a pathological body cannot
/// turn one write into unbounded fan-out.
#[must_use]
pub fn extract(body: &str) -> Mentions {
    let mut out = Mentions::default();
    let mut seen_accounts = BTreeSet::new();
    let mut seen_roles = BTreeSet::new();
    let mut seen_channels = BTreeSet::new();

    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // `@all` first: it shares a prefix with `@[`.
        if body[i..].starts_with("@all") && !is_word_byte(bytes.get(i + 4).copied()) {
            // Only when not glued to a preceding word character, so "x@all" is an address.
            if i == 0 || !is_word_byte(Some(bytes[i - 1])) {
                out.broadcast = true;
                i += 4;
                continue;
            }
        }

        let sigil = bytes[i];
        if matches!(sigil, b'@' | b'&' | b'#') && bytes.get(i + 1) == Some(&b'[') {
            if let Some(close) = body[i + 2..].find(']') {
                let raw = &body[i + 2..i + 2 + close];
                if let Ok(id) = raw.parse::<uuid::Uuid>() {
                    if out.len() < MAX_MENTIONS {
                        match sigil {
                            b'@' => {
                                if seen_accounts.insert(id) {
                                    out.accounts.push(AccountId::from_uuid(id));
                                }
                            }
                            b'&' => {
                                if seen_roles.insert(id) {
                                    out.roles.push(RoleId::from_uuid(id));
                                }
                            }
                            _ => {
                                if seen_channels.insert(id) {
                                    out.channels.push(ChannelId::from_uuid(id));
                                }
                            }
                        }
                    }
                    i += 2 + close + 1;
                    continue;
                }
            }
        }

        // Advance one whole character, never one byte: slicing mid-codepoint panics.
        i += utf8_len(bytes[i]);
    }
    out
}

const fn is_word_byte(b: Option<u8>) -> bool {
    match b {
        Some(c) => c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c >= 0x80,
        None => false,
    }
}

const fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "018f0000-0000-7000-8000-000000000001";
    const B: &str = "018f0000-0000-7000-8000-000000000002";

    #[test]
    fn an_account_mention_is_extracted() {
        let m = extract(&format!("hello @[{A}] there"));
        assert_eq!(m.accounts.len(), 1);
        assert_eq!(m.accounts[0].to_string(), A);
        assert!(m.roles.is_empty() && m.channels.is_empty() && !m.broadcast);
    }

    #[test]
    fn each_sigil_lands_in_its_own_bucket() {
        let m = extract(&format!("@[{A}] &[{A}] #[{A}]"));
        assert_eq!(m.accounts.len(), 1);
        assert_eq!(m.roles.len(), 1);
        assert_eq!(m.channels.len(), 1);
    }

    #[test]
    fn a_bare_at_is_prose() {
        // The whole reason for the brackets.
        let m = extract("email me @ work, ask @dave, see @@ and @[nope]");
        assert!(m.is_empty(), "{m:?}");
    }

    #[test]
    fn a_malformed_token_is_text_rather_than_an_error() {
        let m = extract("@[notauuid] and @[018f0000 and @[");
        assert!(m.is_empty(), "{m:?}");
    }

    #[test]
    fn duplicates_collapse_and_order_is_first_appearance() {
        let m = extract(&format!("@[{B}] @[{A}] @[{B}]"));
        assert_eq!(m.accounts.len(), 2);
        assert_eq!(m.accounts[0].to_string(), B);
        assert_eq!(m.accounts[1].to_string(), A);
    }

    #[test]
    fn broadcast_is_recognised_but_not_inside_a_word() {
        assert!(extract("heads up @all").broadcast);
        assert!(extract("@all").broadcast);
        assert!(extract("(@all)").broadcast);
        // Glued to a word on either side, it is not a mention.
        assert!(!extract("me@allsorts.example").broadcast);
        assert!(!extract("@allsorts").broadcast);
    }

    #[test]
    fn mentions_are_capped() {
        let body: String = (0..MAX_MENTIONS + 10)
            .map(|i| format!("@[018f0000-0000-7000-8000-{i:012}] "))
            .collect();
        let m = extract(&body);
        assert_eq!(m.len(), MAX_MENTIONS);
    }

    #[test]
    fn multibyte_text_does_not_panic_or_swallow_a_mention() {
        // A naive byte-at-a-time scan would slice mid-codepoint and panic here.
        let m = extract(&format!("안녕하세요 🙂 @[{A}] 끝"));
        assert_eq!(m.accounts.len(), 1, "{m:?}");
        let m = extract("🙂🙂🙂 @ 🙂");
        assert!(m.is_empty());
    }

    #[test]
    fn a_mention_at_the_very_end_is_found() {
        let m = extract(&format!("ping @[{A}]"));
        assert_eq!(m.accounts.len(), 1);
    }
}
