//! Refresh-token rotation and reuse detection. RECON_SPEC.md §12.1.
//!
//! A refresh token is **single-use**. Presenting one returns a new token and revokes the old.
//! Presenting a token that has already been used revokes the whole **family** — every token
//! descended from one sign-in — and records a security event.
//!
//! # Why reuse detection is the point
//!
//! Rotation alone does not stop a stolen token being used; it only means the thief and the
//! victim end up racing. Reuse detection converts that race into a *detectable* event:
//! whichever party refreshes second presents a spent token, and the family dies. The victim
//! is signed out and knows something happened, instead of an attacker holding a renewable
//! session indefinitely and silently.
//!
//! The consequence, stated honestly: a legitimate client that retries a refresh after a
//! network failure — having actually succeeded — looks exactly like a thief and gets signed
//! out. That is the accepted cost, and it is why a client must persist the rotated token
//! before acting on the response.
//!
//! This module is the pure decision function. Carrying it out is `hearth-store`'s job.

use crate::clock::Timestamp;
use crate::ids::SessionId;

/// What a stored session looks like to the decision below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionFacts {
    pub id: SessionId,
    pub family_id: uuid::Uuid,
    pub expires_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
}

/// What the caller should do with a presented refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// Issue a new token in the same family and revoke this one.
    Rotate { family_id: uuid::Uuid },
    /// This token was already spent. Revoke the entire family and log a security event.
    ///
    /// Treated as reuse rather than as an ordinary rejection: a revoked token being
    /// presented is the signal rotation exists to produce.
    ReuseDetected { family_id: uuid::Uuid },
    /// Expired, or no such token. Reject without touching anything.
    Reject,
}

/// Decides what to do with a presented refresh token.
///
/// `found` is `None` when the presented hash matched no row at all — which is the ordinary
/// case for a random guess, and is deliberately indistinguishable in the response from an
/// expired token.
#[must_use]
pub fn decide(found: Option<SessionFacts>, now: Timestamp) -> RefreshOutcome {
    let Some(session) = found else {
        return RefreshOutcome::Reject;
    };

    // Revocation is checked before expiry, and that order matters. A token that was both
    // revoked and has since expired is still evidence of reuse; checking expiry first would
    // discard that evidence and let an attacker wait out the window to avoid detection.
    if session.revoked_at.is_some() {
        return RefreshOutcome::ReuseDetected {
            family_id: session.family_id,
        };
    }

    if session.expires_at <= now {
        return RefreshOutcome::Reject;
    }

    RefreshOutcome::Rotate {
        family_id: session.family_id,
    }
}

/// How long a refresh token lives. RECON_SPEC.md §12.1.
pub const REFRESH_TTL: chrono::Duration = chrono::Duration::days(30);

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Timestamp {
        s.parse().expect("timestamp")
    }

    fn live() -> SessionFacts {
        SessionFacts {
            id: SessionId::new(),
            family_id: uuid::Uuid::now_v7(),
            expires_at: at("2026-02-01T00:00:00Z"),
            revoked_at: None,
        }
    }

    #[test]
    fn a_live_token_rotates() {
        let s = live();
        assert_eq!(
            decide(Some(s), at("2026-01-01T00:00:00Z")),
            RefreshOutcome::Rotate {
                family_id: s.family_id
            }
        );
    }

    #[test]
    fn a_spent_token_is_reuse_and_names_the_family() {
        let s = SessionFacts {
            revoked_at: Some(at("2026-01-05T00:00:00Z")),
            ..live()
        };
        assert_eq!(
            decide(Some(s), at("2026-01-06T00:00:00Z")),
            RefreshOutcome::ReuseDetected {
                family_id: s.family_id
            }
        );
    }

    #[test]
    fn reuse_is_still_detected_after_the_token_would_have_expired() {
        // The ordering property: an attacker must not be able to avoid detection by waiting
        // for the stolen token's own expiry to pass before replaying it.
        let s = SessionFacts {
            expires_at: at("2026-01-10T00:00:00Z"),
            revoked_at: Some(at("2026-01-02T00:00:00Z")),
            ..live()
        };
        assert_eq!(
            decide(Some(s), at("2027-01-01T00:00:00Z")),
            RefreshOutcome::ReuseDetected {
                family_id: s.family_id
            }
        );
    }

    #[test]
    fn an_expired_but_never_used_token_is_merely_rejected() {
        let s = SessionFacts {
            expires_at: at("2026-01-01T00:00:00Z"),
            ..live()
        };
        // Rejected, not reported as reuse: nothing suspicious happened, so killing the
        // family would sign the user out of other devices for no reason.
        assert_eq!(
            decide(Some(s), at("2026-01-02T00:00:00Z")),
            RefreshOutcome::Reject
        );
    }

    #[test]
    fn expiry_boundary_is_exclusive() {
        let s = SessionFacts {
            expires_at: at("2026-01-01T00:00:00Z"),
            ..live()
        };
        // Exactly at expiry: already invalid.
        assert_eq!(decide(Some(s), s.expires_at), RefreshOutcome::Reject);
        // One second before: still good.
        assert!(matches!(
            decide(Some(s), s.expires_at - chrono::Duration::seconds(1)),
            RefreshOutcome::Rotate { .. }
        ));
    }

    #[test]
    fn an_unknown_token_is_rejected_without_a_family() {
        // Must be indistinguishable from an expired one in the response, and must not
        // implicate any family.
        assert_eq!(
            decide(None, at("2026-01-01T00:00:00Z")),
            RefreshOutcome::Reject
        );
    }

    #[test]
    fn ttl_matches_the_spec() {
        assert_eq!(REFRESH_TTL, chrono::Duration::days(30));
    }
}
