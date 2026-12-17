//! Gateway frame types. RECON_SPEC.md §10.3.
//!
//! Phase 0 defines the opcode and close-code taxonomies only; the frames themselves and the
//! session machinery land in Phase 3. They are declared now because the close-code
//! classification is the part worth getting right before any reconnect code exists to
//! depend on it.

/// Gateway opcodes. RECON_SPEC.md §10.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Op {
    Hello = 0,
    Auth = 1,
    Ready = 2,
    Resume = 3,
    Resumed = 4,
    Resync = 5,
    Beat = 6,
    BeatAck = 7,
    Event = 8,
    Subscribe = 9,
    Unsubscribe = 10,
    Typing = 11,
    Presence = 12,
    Fault = 13,
}

/// What a client should do after a close. RECON_SPEC.md §13.2.
///
/// The published precedent's close-code table exists, in its own words, to prevent broken
/// reconnect loops (RECON_SPEC.md §6.3). Its table has a single boolean "reconnect" column;
/// this is the three-way split that column is really encoding, made explicit so a client
/// cannot conflate "retry" with "retry but throw your state away".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Recovery {
    /// Reconnect and resume from the stored session and acknowledgements.
    Resume,
    /// Reconnect, but discard the session: authenticate afresh and reload state.
    FreshSession,
    /// Refresh the access token first, then start a fresh session.
    Reauthenticate,
    /// Stop. Retrying cannot succeed. Must surface a user-visible state, never a silent
    /// stall (RECON_SPEC.md §13.5).
    Terminal,
}

/// Gateway close codes. RECON_SPEC.md §10.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum CloseCode {
    MalformedFrame = 4400,
    AuthFailed = 4401,
    Forbidden = 4403,
    HeartbeatTimeout = 4408,
    SessionSuperseded = 4409,
    UnsupportedVersion = 4426,
    RateLimited = 4429,
    ServerError = 4500,
    Draining = 4503,
}

impl CloseCode {
    #[must_use]
    pub const fn code(self) -> u16 {
        self as u16
    }

    #[must_use]
    pub const fn recovery(self) -> Recovery {
        match self {
            Self::HeartbeatTimeout | Self::RateLimited | Self::ServerError | Self::Draining => {
                Recovery::Resume
            }
            Self::MalformedFrame => Recovery::FreshSession,
            Self::AuthFailed => Recovery::Reauthenticate,
            Self::Forbidden | Self::SessionSuperseded | Self::UnsupportedVersion => {
                Recovery::Terminal
            }
        }
    }

    /// Whether the client should reconnect without waiting out its backoff.
    ///
    /// True only for a drain: the server asked the client to move, so making it wait would
    /// extend an outage the server deliberately caused.
    #[must_use]
    pub const fn reconnect_immediately(self) -> bool {
        matches!(self, Self::Draining)
    }

    pub const ALL: &'static [Self] = &[
        Self::MalformedFrame,
        Self::AuthFailed,
        Self::Forbidden,
        Self::HeartbeatTimeout,
        Self::SessionSuperseded,
        Self::UnsupportedVersion,
        Self::RateLimited,
        Self::ServerError,
        Self::Draining,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_codes_are_in_the_private_range() {
        // 4000..=4999 is the range reserved for application use. A code outside it can be
        // rewritten or rejected by intermediaries.
        for c in CloseCode::ALL {
            assert!((4000..=4999).contains(&c.code()), "{c:?} = {}", c.code());
        }
    }

    #[test]
    fn close_codes_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in CloseCode::ALL {
            assert!(seen.insert(c.code()), "duplicate close code {}", c.code());
        }
    }

    #[test]
    fn exactly_three_codes_are_terminal() {
        // Pinned deliberately: every terminal code is a dead end for the user, so adding one
        // is a product decision that must be made on purpose, not by copying a neighbour.
        let terminal: Vec<_> = CloseCode::ALL
            .iter()
            .filter(|c| c.recovery() == Recovery::Terminal)
            .collect();
        assert_eq!(terminal.len(), 3, "terminal set changed: {terminal:?}");
        assert_eq!(CloseCode::Forbidden.recovery(), Recovery::Terminal);
        assert_eq!(CloseCode::SessionSuperseded.recovery(), Recovery::Terminal);
        assert_eq!(CloseCode::UnsupportedVersion.recovery(), Recovery::Terminal);
    }

    #[test]
    fn transient_failures_resume_rather_than_reload() {
        // The whole point of the resume design: a network-shaped failure must not cost the
        // client its state.
        for c in [
            CloseCode::HeartbeatTimeout,
            CloseCode::RateLimited,
            CloseCode::ServerError,
            CloseCode::Draining,
        ] {
            assert_eq!(c.recovery(), Recovery::Resume, "{c:?}");
        }
    }

    #[test]
    fn only_a_drain_skips_backoff() {
        for c in CloseCode::ALL {
            assert_eq!(
                c.reconnect_immediately(),
                matches!(c, CloseCode::Draining),
                "{c:?}"
            );
        }
    }

    #[test]
    fn opcodes_are_distinct() {
        let ops = [
            Op::Hello,
            Op::Auth,
            Op::Ready,
            Op::Resume,
            Op::Resumed,
            Op::Resync,
            Op::Beat,
            Op::BeatAck,
            Op::Event,
            Op::Subscribe,
            Op::Unsubscribe,
            Op::Typing,
            Op::Presence,
            Op::Fault,
        ];
        let mut seen = std::collections::HashSet::new();
        for op in ops {
            assert!(seen.insert(op as u8), "duplicate opcode {}", op as u8);
        }
        assert_eq!(seen.len(), 14);
    }
}
