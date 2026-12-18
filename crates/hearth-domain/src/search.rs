//! Search query validation and cursors. RECON_SPEC.md §15 Phase 7, §12.6 rule 3.
//!
//! The ranking and matching happen in Postgres (`websearch_to_tsquery`, `ts_rank_cd`). What
//! lives here is everything that must be decided before a query is built: whether the query is
//! acceptable, what the filters mean, and how a page boundary is encoded.

use crate::ids::{AccountId, ChannelId, SpaceId};
use crate::{DomainError, ErrorCode};

/// The shortest and longest query we accept.
///
/// The floor is about cost, not usefulness: a one-character query matches a large fraction of
/// every post ever written, and ranking that is work with no answer at the end of it. The
/// ceiling stops a pathological query from building a `tsquery` with thousands of terms.
pub const MIN_QUERY_CHARS: usize = 2;
pub const MAX_QUERY_CHARS: usize = 256;

/// The most results one page may hold.
pub const MAX_LIMIT: i64 = 50;
pub const DEFAULT_LIMIT: i64 = 25;

/// A content predicate, from `?has=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Has {
    Attachment,
    Link,
}

impl Has {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "attachment" => Some(Self::Attachment),
            "link" => Some(Self::Link),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Attachment => "attachment",
            Self::Link => "link",
        }
    }
}

/// A validated search request.
#[derive(Debug, Clone)]
pub struct Query {
    /// Passed to `websearch_to_tsquery`, never interpolated.
    pub text: String,
    pub space_id: Option<SpaceId>,
    pub channel_id: Option<ChannelId>,
    pub author_id: Option<AccountId>,
    pub has: Option<Has>,
    pub before: Option<crate::clock::Timestamp>,
    pub after: Option<crate::clock::Timestamp>,
    pub limit: i64,
    pub cursor: Option<Cursor>,
}

/// Where a page resumes.
///
/// Rank alone is not a stable key — many posts tie — so the cursor carries the rank **and** the
/// post's `created_at` and `id`, which together are unique. Ordering by `(rank DESC, created_at
/// DESC, id DESC)` makes the comparison a plain lexicographic one and the page boundary exact
/// under concurrent insertion. Offset pagination would skip or repeat rows whenever a post is
/// written mid-scroll, which is precisely when someone is searching.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    pub rank: f32,
    pub created_at: crate::clock::Timestamp,
    pub id: uuid::Uuid,
}

impl Cursor {
    /// Encodes as `rank:millis:uuid`, base64url, no padding.
    ///
    /// Opaque by intent (§10.1 says "opaque-cursor pagination for everything else"): a client
    /// that parses it will depend on the ordering, and the ordering is ours to change. It is
    /// **not** signed — it encodes no authority, only a position, and every result it leads to
    /// is re-authorized on the next request anyway.
    #[must_use]
    pub fn encode(&self) -> String {
        use base64::Engine as _;
        let raw = format!(
            "{}:{}:{}",
            self.rank,
            self.created_at.timestamp_millis(),
            self.id
        );
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
    }

    pub fn decode(raw: &str) -> Result<Self, DomainError> {
        use base64::Engine as _;
        let bad = || {
            DomainError::new(ErrorCode::ValidationFailed)
                .with_detail("field", "cursor")
                .with_message("That cursor isn't valid.")
        };
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw)
            .map_err(|_| bad())?;
        let text = String::from_utf8(bytes).map_err(|_| bad())?;
        let mut parts = text.splitn(3, ':');
        let rank: f32 = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let millis: i64 = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let id: uuid::Uuid = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        if !rank.is_finite() {
            return Err(bad());
        }
        let created_at = chrono::DateTime::from_timestamp_millis(millis).ok_or_else(bad)?;
        Ok(Self {
            rank,
            created_at,
            id,
        })
    }
}

/// Validates the query text.
///
/// Only length and emptiness are checked. The text itself is handed to
/// `websearch_to_tsquery`, which is total — it never raises on malformed input, unlike
/// `to_tsquery` — so there is no syntax to police and no injection surface, because it is a
/// bound parameter rather than interpolated SQL.
pub fn validate_text(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    let bad = |msg: &str| {
        Err(DomainError::new(ErrorCode::ValidationFailed)
            .with_detail("field", "q")
            .with_message(msg))
    };
    if trimmed.chars().count() < MIN_QUERY_CHARS {
        return bad("Search for at least two characters.");
    }
    if trimmed.chars().count() > MAX_QUERY_CHARS {
        return bad("That search is too long.");
    }
    Ok(trimmed.to_owned())
}

/// Clamps a requested page size.
#[must_use]
pub fn clamp_limit(requested: Option<i64>) -> i64 {
    requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_text_is_trimmed_and_bounded() {
        assert_eq!(validate_text("  hello  ").expect("ok"), "hello");
        assert!(
            validate_text("a").is_err(),
            "one character should be refused"
        );
        assert!(validate_text("   ").is_err());
        assert!(validate_text("ab").is_ok());
        let long: String = std::iter::repeat_n('x', MAX_QUERY_CHARS + 1).collect();
        assert!(validate_text(&long).is_err());
    }

    #[test]
    fn a_multibyte_query_is_measured_in_characters() {
        // Two Hangul syllables are six bytes but two characters, and must be accepted.
        assert!(validate_text("안녕").is_ok());
        // And the ceiling counts characters too, so an emoji query is not cut short.
        let many: String = std::iter::repeat_n('🙂', MAX_QUERY_CHARS).collect();
        assert!(validate_text(&many).is_ok());
    }

    #[test]
    fn a_cursor_round_trips() {
        let c = Cursor {
            rank: 0.812_5,
            created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("ts"),
            id: uuid::Uuid::from_u128(42),
        };
        let back = Cursor::decode(&c.encode()).expect("decode");
        assert_eq!(back, c);
    }

    #[test]
    fn a_tampered_cursor_is_refused_rather_than_guessed_at() {
        for raw in ["", "!!!!", "Zm9v", "MTIz", "YTpiOmM"] {
            assert!(Cursor::decode(raw).is_err(), "accepted {raw:?}");
        }
    }

    #[test]
    fn a_non_finite_rank_is_refused() {
        use base64::Engine as _;
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(format!("NaN:0:{}", uuid::Uuid::nil()));
        assert!(Cursor::decode(&raw).is_err());
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(format!("inf:0:{}", uuid::Uuid::nil()));
        assert!(Cursor::decode(&raw).is_err());
    }

    #[test]
    fn limits_are_clamped_not_rejected() {
        assert_eq!(clamp_limit(None), DEFAULT_LIMIT);
        assert_eq!(clamp_limit(Some(0)), 1);
        assert_eq!(clamp_limit(Some(-5)), 1);
        assert_eq!(clamp_limit(Some(10_000)), MAX_LIMIT);
        assert_eq!(clamp_limit(Some(10)), 10);
    }

    #[test]
    fn has_round_trips_through_its_wire_names() {
        for h in [Has::Attachment, Has::Link] {
            assert_eq!(Has::parse(h.as_str()), Some(h));
        }
        assert_eq!(Has::parse("video"), None);
    }
}
