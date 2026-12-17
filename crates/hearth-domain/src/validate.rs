//! Field validation, as the single source of truth for every limit.
//!
//! The limits here back the schema's `CHECK` constraints in RECON_SPEC.md §8.3. They are
//! declared once, as constants, so the API, the client (via the generated OpenAPI schema),
//! and the database cannot disagree about where a boundary is.
//!
//! Every function returns a [`DomainError`] with [`ErrorCode::ValidationFailed`] and a
//! `field` detail, so the transport layer can render a field-level error without inspecting
//! the message text.

use crate::error::{DomainError, ErrorCode};

/// Length limits. Counted in **Unicode scalar values**, not bytes and not grapheme clusters.
///
/// The choice matters and is deliberate:
/// - *Bytes* would make the limit depend on the language a member writes in, which is
///   indefensible: the same sentence would fit in English and not in Japanese.
/// - *Graphemes* would be the most human-intuitive, but it needs a Unicode segmentation
///   table whose version then becomes part of the API contract — a member could be told a
///   post fits, upgrade, and be told it does not.
/// - *Scalar values* are stable across Unicode versions, cheap to count, and are what
///   PostgreSQL's `length()` counts, so the `CHECK` constraints agree with this code exactly.
pub mod limits {
    pub const HANDLE_MIN: usize = 2;
    pub const HANDLE_MAX: usize = 31;
    pub const DISPLAY_NAME_MIN: usize = 1;
    pub const DISPLAY_NAME_MAX: usize = 64;
    pub const BIO_MAX: usize = 400;
    pub const PRONOUNS_MAX: usize = 40;
    pub const SPACE_NAME_MIN: usize = 2;
    pub const SPACE_NAME_MAX: usize = 64;
    pub const NICKNAME_MIN: usize = 1;
    pub const NICKNAME_MAX: usize = 48;
    pub const CHANNEL_NAME_MIN: usize = 1;
    pub const CHANNEL_NAME_MAX: usize = 64;
    pub const TOPIC_MAX: usize = 1024;
    pub const POST_BODY_MAX: usize = 4000;
    pub const ROLE_NAME_MIN: usize = 1;
    pub const ROLE_NAME_MAX: usize = 48;
    /// Upper bound on slow mode, in seconds (6 hours).
    pub const SLOW_MODE_MAX_SECS: u32 = 21_600;
    /// Group chat participant bounds. RECON_SPEC.md §12.5.
    pub const CHAT_PARTICIPANTS_MIN: usize = 2;
    pub const CHAT_PARTICIPANTS_MAX: usize = 16;
}

fn invalid(field: &'static str, message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::ValidationFailed)
        .with_detail("field", field)
        .with_message(message)
}

/// Counts Unicode scalar values. See the note on [`limits`].
#[must_use]
pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Rejects characters that have no business in a display string.
///
/// Control characters, bidirectional overrides, and zero-width joiners are the standard
/// toolkit for spoofing a name — a right-to-left override can make `evil-admin` render as
/// `nimda-live`. Newlines are rejected in single-line fields because they break layout and
/// allow a one-line name to occupy a screen.
fn reject_dangerous_chars(
    field: &'static str,
    s: &str,
    allow_newlines: bool,
) -> Result<(), DomainError> {
    for c in s.chars() {
        let bad = match c {
            '\n' | '\r' => !allow_newlines,
            // Bidi controls and the explicit-direction overrides.
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => true,
            // Zero-width space / non-joiner / joiner, and the word joiner.
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' => true,
            // Anything else in a control category.
            c if c.is_control() => true,
            _ => false,
        };
        if bad {
            return Err(invalid(field, "That contains characters we can't accept."));
        }
    }
    Ok(())
}

fn check_len(field: &'static str, s: &str, min: usize, max: usize) -> Result<(), DomainError> {
    let n = char_len(s);
    if n < min {
        return Err(invalid(
            field,
            if min == 1 {
                "This can't be empty.".to_owned()
            } else {
                format!("Use at least {min} characters.")
            },
        ));
    }
    if n > max {
        return Err(invalid(field, format!("Use at most {max} characters.")));
    }
    Ok(())
}

/// A single-line, trimmed, length-checked display string.
fn single_line(
    field: &'static str,
    raw: &str,
    min: usize,
    max: usize,
) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    reject_dangerous_chars(field, trimmed, false)?;
    check_len(field, trimmed, min, max)?;
    Ok(trimmed.to_owned())
}

/// Validates an account handle.
///
/// Rules: lowercase ASCII letters, digits, and `_ . -`; must start with a letter or digit;
/// must not end with a separator; no two separators in a row.
///
/// The leading/trailing and no-double-separator rules exist for confusability: `a..b` and
/// `a.b` are easy to mistake for one another, and a trailing `.` reads as sentence
/// punctuation in running text.
pub fn handle(raw: &str) -> Result<String, DomainError> {
    const FIELD: &str = "handle";
    let h = raw.trim().to_ascii_lowercase();
    check_len(FIELD, &h, limits::HANDLE_MIN, limits::HANDLE_MAX)?;

    let is_sep = |c: char| matches!(c, '_' | '.' | '-');
    let mut prev_sep = false;
    for (i, c) in h.chars().enumerate() {
        let ok = c.is_ascii_lowercase() || c.is_ascii_digit() || is_sep(c);
        if !ok {
            return Err(invalid(
                FIELD,
                "Use lowercase letters, numbers, and _ . - only.",
            ));
        }
        if i == 0 && is_sep(c) {
            return Err(invalid(FIELD, "Start with a letter or number."));
        }
        if is_sep(c) && prev_sep {
            return Err(invalid(FIELD, "Don't use two separators in a row."));
        }
        prev_sep = is_sep(c);
    }
    if prev_sep {
        return Err(invalid(FIELD, "End with a letter or number."));
    }
    Ok(h)
}

pub fn display_name(raw: &str) -> Result<String, DomainError> {
    single_line(
        "display_name",
        raw,
        limits::DISPLAY_NAME_MIN,
        limits::DISPLAY_NAME_MAX,
    )
}

pub fn nickname(raw: &str) -> Result<String, DomainError> {
    single_line("nickname", raw, limits::NICKNAME_MIN, limits::NICKNAME_MAX)
}

pub fn space_name(raw: &str) -> Result<String, DomainError> {
    single_line("name", raw, limits::SPACE_NAME_MIN, limits::SPACE_NAME_MAX)
}

pub fn role_name(raw: &str) -> Result<String, DomainError> {
    single_line("name", raw, limits::ROLE_NAME_MIN, limits::ROLE_NAME_MAX)
}

pub fn channel_name(raw: &str) -> Result<String, DomainError> {
    single_line(
        "name",
        raw,
        limits::CHANNEL_NAME_MIN,
        limits::CHANNEL_NAME_MAX,
    )
}

pub fn bio(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    reject_dangerous_chars("bio", trimmed, true)?;
    check_len("bio", trimmed, 0, limits::BIO_MAX)?;
    Ok(trimmed.to_owned())
}

pub fn topic(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    reject_dangerous_chars("topic", trimmed, true)?;
    check_len("topic", trimmed, 0, limits::TOPIC_MAX)?;
    Ok(trimmed.to_owned())
}

/// Validates a post body.
///
/// Trailing whitespace is trimmed but interior newlines are kept: a post is multi-line by
/// nature. An empty body is rejected **here**, but a post carrying an attachment and no text
/// is legitimate — that composition rule belongs to the post-creation use case (Phase 2),
/// not to field validation, so callers check it there.
pub fn post_body(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    reject_dangerous_chars("body", trimmed, true)?;
    check_len("body", trimmed, 1, limits::POST_BODY_MAX)?;
    Ok(trimmed.to_owned())
}

pub fn slow_mode_secs(v: u32) -> Result<u32, DomainError> {
    if v > limits::SLOW_MODE_MAX_SECS {
        return Err(invalid(
            "slow_mode_secs",
            format!("Use at most {} seconds.", limits::SLOW_MODE_MAX_SECS),
        ));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_of(e: &DomainError) -> Option<&str> {
        e.detail
            .iter()
            .find(|(k, _)| k == "field")
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn good_handles_pass_and_are_lowercased() {
        for h in ["ab", "a1", "geun_ho", "a.b-c", "x9", &"a".repeat(31)] {
            assert!(handle(h).is_ok(), "{h} should pass");
        }
        assert_eq!(handle("  GeunHo  ").unwrap(), "geunho");
    }

    #[test]
    fn bad_handles_are_rejected_with_a_field() {
        for h in [
            "a",             // too short
            &"a".repeat(32), // too long
            "_ab",           // leading separator
            "ab_",           // trailing separator
            "a..b",          // double separator
            "a b",           // space
            "a@b",           // symbol
            "日本語",        // non-ASCII
            "",
        ] {
            let err = handle(h).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed, "{h}");
            assert_eq!(field_of(&err), Some("handle"), "{h}");
        }
    }

    #[test]
    fn lengths_count_scalar_values_not_bytes() {
        // 64 CJK characters is 192 bytes but exactly at the display-name limit. A byte
        // limit would reject this, which is the bug this test exists to prevent.
        let cjk = "あ".repeat(limits::DISPLAY_NAME_MAX);
        assert_eq!(cjk.len(), limits::DISPLAY_NAME_MAX * 3);
        assert!(display_name(&cjk).is_ok());
        assert!(display_name(&"あ".repeat(limits::DISPLAY_NAME_MAX + 1)).is_err());
    }

    #[test]
    fn display_names_reject_spoofing_characters() {
        // Right-to-left override: the classic display-name spoof.
        assert!(display_name("evil\u{202E}nimda").is_err());
        // Zero-width joiner, used to make two names render identically.
        assert!(display_name("ad\u{200B}min").is_err());
        // Bare control character.
        assert!(display_name("ad\u{0007}min").is_err());
        // Newline in a single-line field.
        assert!(display_name("line\nbreak").is_err());
        // But ordinary non-ASCII is fine.
        assert!(display_name("근호 🜚").is_ok());
    }

    #[test]
    fn multiline_fields_allow_newlines_but_not_controls() {
        assert!(post_body("one\ntwo\n\nthree").is_ok());
        assert!(bio("line\nline").is_ok());
        assert!(post_body("bad\u{202E}").is_err());
        assert!(post_body("bad\u{0000}").is_err());
    }

    #[test]
    fn whitespace_only_is_empty() {
        // The reason to trim before length-checking: "   " must not count as 3 characters.
        assert!(display_name("   ").is_err());
        assert!(post_body(" \t\n ").is_err());
        assert_eq!(field_of(&post_body("").unwrap_err()), Some("body"));
    }

    #[test]
    fn optional_fields_accept_empty() {
        assert_eq!(bio("").unwrap(), "");
        assert_eq!(topic("   ").unwrap(), "");
    }

    #[test]
    fn boundaries_are_inclusive() {
        assert!(post_body(&"a".repeat(limits::POST_BODY_MAX)).is_ok());
        assert!(post_body(&"a".repeat(limits::POST_BODY_MAX + 1)).is_err());
        assert!(space_name(&"a".repeat(limits::SPACE_NAME_MIN)).is_ok());
        assert!(space_name("a").is_err());
        assert_eq!(
            slow_mode_secs(limits::SLOW_MODE_MAX_SECS).unwrap(),
            limits::SLOW_MODE_MAX_SECS
        );
        assert!(slow_mode_secs(limits::SLOW_MODE_MAX_SECS + 1).is_err());
    }

    #[test]
    fn validation_errors_name_their_field() {
        assert_eq!(field_of(&space_name("").unwrap_err()), Some("name"));
        assert_eq!(field_of(&nickname("").unwrap_err()), Some("nickname"));
        assert_eq!(
            field_of(&topic(&"a".repeat(2000)).unwrap_err()),
            Some("topic")
        );
        assert_eq!(
            field_of(&slow_mode_secs(99_999).unwrap_err()),
            Some("slow_mode_secs")
        );
    }
}
