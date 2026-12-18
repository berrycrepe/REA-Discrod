//! Marks (reactions) and the add/join split. RECON_SPEC.md §8.5, capabilities 23 and 24.

use crate::caps::Caps;
use crate::{DomainError, ErrorCode};

/// The longest a custom mark reference may be, and the most codepoints a unicode one may use.
///
/// Unicode emoji are sequences: a flag is two codepoints, a family with skin tones can reach
/// seven joined by ZWJ. The limit is on codepoints rather than bytes so the rule does not
/// change meaning with encoding, and it is generous enough for a ZWJ sequence while refusing
/// a paragraph of text wearing an emoji's clothes.
pub const MAX_MARK_CODEPOINTS: usize = 16;

/// Which capability adding this mark requires.
///
/// The split exists so a channel can allow people to pile onto an existing mark while
/// reserving the choice of *which* marks appear to a smaller group. Adding a mark nobody has
/// used sets the channel's tone; joining one already there does not.
#[must_use]
pub const fn capability_for(already_present: bool) -> Caps {
    if already_present {
        Caps::CH_MARK_JOIN
    } else {
        Caps::CH_MARK_ADD
    }
}

/// Validates a mark reference.
///
/// Accepts either a short unicode sequence or a custom reference of the form `:name:`, whose
/// resolution to an uploaded asset is the caller's job. Rejects anything containing control
/// characters or whitespace: a mark is rendered in a dense row of buttons, and a newline or a
/// bidi override in one is a layout attack rather than a reaction.
pub fn validate(emoji: &str) -> Result<&str, DomainError> {
    let bad = |msg: &str| {
        Err(DomainError::new(ErrorCode::ValidationFailed)
            .with_detail("field", "emoji")
            .with_message(msg))
    };

    if emoji.is_empty() {
        return bad("A mark cannot be empty.");
    }
    if emoji.chars().count() > MAX_MARK_CODEPOINTS {
        return bad("That mark is too long.");
    }
    if emoji
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || is_bidi_control(c))
    {
        return bad("A mark cannot contain spaces or control characters.");
    }

    if let Some(name) = emoji.strip_prefix(':').and_then(|e| e.strip_suffix(':')) {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return bad("A custom mark looks like :name:.");
        }
        return Ok(emoji);
    }
    // No ASCII letters or digits anywhere outside the `:name:` form, and not all-ASCII.
    //
    // Checking only "is it *entirely* ASCII" was not enough: it accepted an emoji with a
    // letter stuck to it, which is neither an emoji nor a custom reference, and would let a
    // mark carry short arbitrary strings into a dense row of buttons. Caught by
    // `a_mark_must_look_like_an_emoji` feeding it a percent-encoded emoji with a trailing
    // character.
    if emoji.chars().any(|c| c.is_ascii_alphanumeric()) || emoji.is_ascii() {
        return bad("That is not an emoji.");
    }
    Ok(emoji)
}

const fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_split_turns_on_whether_the_mark_is_already_there() {
        assert_eq!(capability_for(false), Caps::CH_MARK_ADD);
        assert_eq!(capability_for(true), Caps::CH_MARK_JOIN);
    }

    #[test]
    fn ordinary_emoji_and_sequences_are_accepted() {
        for e in ["🙂", "👍", "🇰🇷", "👩‍👩‍👧‍👦", ":party_parrot:", ":a-b_1:"]
        {
            assert!(validate(e).is_ok(), "rejected {e}");
        }
    }

    #[test]
    fn text_and_layout_attacks_are_refused() {
        for e in [
            "",
            "a",
            "99",
            "!",
            "hello",
            "🙂 🙂",
            "🙂\n",
            "🙂\u{202E}",
            "::",
            ":bad name:",
            ":ü:",
            "this is far too long to be any emoji at all",
        ] {
            assert!(validate(e).is_err(), "accepted {e:?}");
        }
    }

    #[test]
    fn an_emoji_with_a_letter_stuck_to_it_is_refused() {
        // The case a whole-string ASCII check let through.
        for e in ["\u{1f642}x", "x\u{1f642}", "\u{1f642}1", ":ok:x"] {
            assert!(validate(e).is_err(), "accepted {e:?}");
        }
    }

    #[test]
    fn a_long_zwj_sequence_still_fits() {
        // Seven codepoints joined: the case the limit was chosen for.
        let e = "👨‍👩‍👧‍👦";
        assert!(e.chars().count() <= MAX_MARK_CODEPOINTS);
        assert!(validate(e).is_ok());
    }
}
