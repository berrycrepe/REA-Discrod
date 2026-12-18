//! Invite codes and their usability. RECON_SPEC.md §8.3, §10.1.
//!
//! Pure: generating a code, canonicalizing one a human typed, and deciding whether an invite
//! may still be used. Nothing here touches a database or a clock of its own.

use crate::clock::Timestamp;

/// Characters in an invite code.
///
/// 50 bits of entropy. That is not a secret meant to resist an offline attack — it is a
/// bearer token handed round in chat, protected by rate limiting and by being revocable. A
/// longer code would be worse at the job it has, which is to be typed and read aloud.
pub const CODE_LEN: usize = 10;

/// Crockford's base32 alphabet: the digits and the letters, less `I`, `L`, `O` and `U`.
///
/// `I`/`L` drop out because they are misread as `1`, `O` because it is misread as `0`, and
/// `U` so that no code comes out as an obscenity. Exactly 32 symbols, so a code can be drawn
/// five bits at a time with **no modulo bias** — see [`generate_code`].
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Mints a fresh code from the system CSPRNG.
///
/// Five bits per character, taken from random bytes. Because the alphabet is exactly 32
/// symbols, every symbol is equally likely; the obvious `byte % 32` would also be unbiased
/// here, but only by accident of the length, and would quietly skew the moment anyone edited
/// the alphabet. Drawing by bit-width cannot.
#[must_use]
pub fn generate_code() -> String {
    use rand::RngCore;
    // 10 characters × 5 bits = 50 bits, which needs 7 bytes.
    let mut bytes = [0u8; 7];
    rand::rngs::OsRng.fill_bytes(&mut bytes);

    let mut bits: u64 = 0;
    for b in bytes {
        bits = (bits << 8) | u64::from(b);
    }
    // 56 bits drawn, 50 used.
    let mut out = String::with_capacity(CODE_LEN);
    for i in 0..CODE_LEN {
        let shift = 5 * (CODE_LEN - 1 - i);
        let index = usize::try_from((bits >> shift) & 0b1_1111).unwrap_or(0);
        out.push(char::from(ALPHABET[index]));
    }
    out
}

/// Canonicalizes a code someone typed, or `None` if it cannot be one.
///
/// Codes are read off screens and out of messages, so case, spaces and hyphens are ignored
/// and the three confusable letters are folded the way Crockford specifies: `I` and `L` mean
/// `1`, `O` means `0`. `U` is **not** folded onto anything — it is excluded from the alphabet
/// deliberately, so a code containing one is a typo rather than a near-miss, and guessing
/// what it meant would turn one wrong character into a different valid code.
///
/// Returning `None` rather than a padded or truncated string matters: the result is used as a
/// primary key, and a lookup must never be performed with a string the caller did not type.
#[must_use]
pub fn normalize_code(input: &str) -> Option<String> {
    let mut out = String::with_capacity(CODE_LEN);
    for ch in input.chars() {
        let ch = match ch {
            '-' | ' ' | '_' => continue,
            c => c.to_ascii_uppercase(),
        };
        let folded = match ch {
            'I' | 'L' => '1',
            'O' => '0',
            c => c,
        };
        if !ALPHABET.contains(&u8::try_from(folded).ok()?) {
            return None;
        }
        out.push(folded);
        if out.len() > CODE_LEN {
            return None;
        }
    }
    (out.len() == CODE_LEN).then_some(out)
}

/// Why an invite cannot be used, or that it can.
///
/// Separate variants rather than one boolean because the three refusals mean different things
/// to the person holding the code: expired and exhausted both mean "ask for another one",
/// while revoked means someone took it away. Telling them apart leaks nothing — holding the
/// code is already proof that somebody shared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usability {
    Usable,
    Revoked,
    Expired,
    Exhausted,
}

impl Usability {
    /// The wire string for the `reason` detail.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Usable => "usable",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
            Self::Exhausted => "exhausted",
        }
    }

    #[must_use]
    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Usable)
    }
}

/// The facts an invite's usability depends on.
#[derive(Debug, Clone, Copy)]
pub struct InviteFacts {
    pub revoked_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub uses: i32,
    /// `None` means unlimited.
    pub max_uses: Option<i32>,
}

/// Decides whether an invite may be used, as of `now`.
///
/// Revocation is checked first and expiry second, so an invite that was revoked *and* has
/// since expired reports the deliberate act rather than the passage of time. Expiry uses `>=`
/// against `expires_at`: an invite that expires at a moment is not usable **at** that moment,
/// which is what a stated expiry time means to the person who set it.
#[must_use]
pub fn usability(facts: &InviteFacts, now: Timestamp) -> Usability {
    if facts.revoked_at.is_some() {
        return Usability::Revoked;
    }
    if facts.expires_at.is_some_and(|at| now >= at) {
        return Usability::Expired;
    }
    if facts.max_uses.is_some_and(|max| facts.uses >= max) {
        return Usability::Exhausted;
    }
    Usability::Usable
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(seconds: i64) -> Timestamp {
        chrono::DateTime::from_timestamp(1_700_000_000 + seconds, 0).expect("timestamp")
    }

    fn usable() -> InviteFacts {
        InviteFacts {
            revoked_at: None,
            expires_at: None,
            uses: 0,
            max_uses: None,
        }
    }

    #[test]
    fn a_generated_code_is_the_right_shape_and_never_uses_a_confusable_letter() {
        for _ in 0..500 {
            let code = generate_code();
            assert_eq!(code.chars().count(), CODE_LEN, "{code}");
            for ch in code.chars() {
                assert!(
                    ALPHABET.contains(&u8::try_from(ch).expect("ascii")),
                    "{code} contains {ch}"
                );
                assert!(!"ILOU".contains(ch), "{code} contains a confusable letter");
            }
        }
    }

    #[test]
    fn generated_codes_do_not_repeat_and_use_the_whole_alphabet() {
        let codes: std::collections::HashSet<String> =
            (0..2_000).map(|_| generate_code()).collect();
        assert_eq!(codes.len(), 2_000, "a code repeated in 2000 draws");

        // Every symbol should appear across 20,000 characters. A generator that silently used
        // only part of the alphabet — the failure a broken bit-shift produces — would not.
        let seen: std::collections::HashSet<char> = codes.iter().flat_map(|c| c.chars()).collect();
        assert_eq!(seen.len(), 32, "only {} symbols ever appeared", seen.len());
    }

    #[test]
    fn a_code_normalizes_however_it_was_typed() {
        let code = "0123456789";
        for variant in [
            "0123456789",
            "01234-56789",
            "0 1 2 3 4 5 6 7 8 9",
            "01234_56789",
        ] {
            assert_eq!(normalize_code(variant).as_deref(), Some(code), "{variant}");
        }
        // Case and the confusable letters.
        assert_eq!(normalize_code("abcdefghjk").as_deref(), Some("ABCDEFGHJK"));
        assert_eq!(normalize_code("IL0OabcdeF").as_deref(), Some("1100ABCDEF"));
        assert_eq!(normalize_code("ilooabcdef").as_deref(), Some("1100ABCDEF"));
    }

    #[test]
    fn u_is_rejected_rather_than_guessed_at() {
        // `U` is excluded from the alphabet on purpose. Folding it onto `V` would turn one
        // mistyped character into a *different valid code*, which is worse than refusing.
        assert_eq!(normalize_code("U123456789"), None);
        assert_eq!(normalize_code("0123456U89"), None);
    }

    #[test]
    fn anything_that_is_not_a_code_is_refused_rather_than_repaired() {
        for bad in [
            "",            // empty
            "012345678",   // too short
            "01234567890", // too long
            "0123456789 extra",
            "0123-4567-89-0",       // too long once hyphens go
            "0123456!89",           // punctuation
            "0123456\u{0}89",       // control character
            "０１２３４５６７８９", // full-width digits
            "----------",           // separators only
        ] {
            assert_eq!(normalize_code(bad), None, "{bad:?} was accepted");
        }
    }

    #[test]
    fn a_fresh_invite_is_usable() {
        assert_eq!(usability(&usable(), t(0)), Usability::Usable);
    }

    #[test]
    fn revocation_outranks_expiry() {
        // Both are true; the deliberate act is the one worth reporting.
        let facts = InviteFacts {
            revoked_at: Some(t(-100)),
            expires_at: Some(t(-50)),
            ..usable()
        };
        assert_eq!(usability(&facts, t(0)), Usability::Revoked);
    }

    #[test]
    fn an_invite_is_not_usable_at_the_instant_it_expires() {
        let facts = InviteFacts {
            expires_at: Some(t(10)),
            ..usable()
        };
        assert_eq!(usability(&facts, t(9)), Usability::Usable);
        assert_eq!(usability(&facts, t(10)), Usability::Expired);
        assert_eq!(usability(&facts, t(11)), Usability::Expired);
    }

    #[test]
    fn uses_are_counted_against_the_limit_and_unlimited_means_unlimited() {
        let limited = |uses| InviteFacts {
            uses,
            max_uses: Some(3),
            ..usable()
        };
        assert_eq!(usability(&limited(2), t(0)), Usability::Usable);
        assert_eq!(usability(&limited(3), t(0)), Usability::Exhausted);
        // Over the limit, which a concurrent accept could produce, is still exhausted rather
        // than wrapping back to usable.
        assert_eq!(usability(&limited(4), t(0)), Usability::Exhausted);

        let unlimited = InviteFacts {
            uses: 1_000_000,
            max_uses: None,
            ..usable()
        };
        assert_eq!(usability(&unlimited, t(0)), Usability::Usable);
    }
}
