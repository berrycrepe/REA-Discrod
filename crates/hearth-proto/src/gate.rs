//! Gateway frame types. RECON_SPEC.md §10.3.
//!
//! Phase 0 defines the opcode and close-code taxonomies only; the frames themselves and the
//! session machinery land in Phase 3. They are declared now because the close-code
//! classification is the part worth getting right before any reconnect code exists to
//! depend on it.

/// Gateway opcodes. RECON_SPEC.md §10.3.
///
/// Serialized as a **number**, per §10.3's `{ "op": <u8> }`. `#[repr(u8)]` alone would not do
/// that — it governs memory layout, while serde would happily emit `"Hello"` — so the
/// conversion is explicit and the round-trip is tested. An unknown number fails to parse
/// rather than mapping to a default, because the connection must answer it with close 4400.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(into = "u8", try_from = "u8")]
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

impl From<Op> for u8 {
    fn from(op: Op) -> Self {
        op as Self
    }
}

impl TryFrom<u8> for Op {
    type Error = UnknownOp;

    fn try_from(v: u8) -> Result<Self, Self::Error> {
        Ok(match v {
            0 => Self::Hello,
            1 => Self::Auth,
            2 => Self::Ready,
            3 => Self::Resume,
            4 => Self::Resumed,
            5 => Self::Resync,
            6 => Self::Beat,
            7 => Self::BeatAck,
            8 => Self::Event,
            9 => Self::Subscribe,
            10 => Self::Unsubscribe,
            11 => Self::Typing,
            12 => Self::Presence,
            13 => Self::Fault,
            other => return Err(UnknownOp(other)),
        })
    }
}

/// An opcode the server does not implement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown gateway opcode {0}")]
pub struct UnknownOp(pub u8);

impl Op {
    /// Whether this op may be sent by a client.
    ///
    /// Checked explicitly so a client cannot forge a server-only frame: `READY` or `EVENT`
    /// arriving from a client is a protocol violation, not something to interpret.
    #[must_use]
    pub const fn is_client_sendable(self) -> bool {
        matches!(
            self,
            Self::Auth
                | Self::Resume
                | Self::Beat
                | Self::Subscribe
                | Self::Unsubscribe
                | Self::Typing
                | Self::Presence
        )
    }

    /// Whether this op counts against the command rate limit (§10.4).
    ///
    /// `BEAT` is excluded so a rate-limited client can still prove it is alive; otherwise the
    /// limit would cause the heartbeat timeout it exists to prevent.
    #[must_use]
    pub const fn counts_against_rate_limit(self) -> bool {
        !matches!(self, Self::Beat)
    }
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

    /// Short reason text for the close frame.
    ///
    /// Deliberately terse and non-specific. A close reason reaches logs and sometimes
    /// screens, and the client is expected to branch on the *code*; a descriptive reason
    /// invites clients to parse prose and invites us to leak internals into it.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::MalformedFrame => "malformed frame",
            Self::AuthFailed => "authentication failed",
            Self::Forbidden => "not permitted",
            Self::HeartbeatTimeout => "heartbeat timeout",
            Self::SessionSuperseded => "session superseded",
            Self::UnsupportedVersion => "unsupported protocol version",
            Self::RateLimited => "rate limited",
            Self::ServerError => "server error",
            Self::Draining => "server draining",
        }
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
    #[test]
    fn every_close_code_has_a_terse_reason() {
        // A WebSocket close reason must fit in 123 bytes; anything longer is dropped or
        // truncated by the transport, which would silently lose the text entirely.
        for code in CloseCode::ALL {
            let reason = code.reason();
            assert!(!reason.is_empty(), "{code:?} has no reason");
            assert!(
                reason.len() <= 123,
                "{code:?} reason is too long for a close frame"
            );
        }
    }

    #[test]
    fn ops_serialize_as_numbers_not_names() {
        // §10.3 says `{ "op": <u8> }`. A derive without the conversion emits `"Hello"`, which
        // no documented client would recognise.
        for (op, n) in [
            (Op::Hello, 0u8),
            (Op::Auth, 1),
            (Op::Ready, 2),
            (Op::Resume, 3),
            (Op::Resumed, 4),
            (Op::Resync, 5),
            (Op::Beat, 6),
            (Op::BeatAck, 7),
            (Op::Event, 8),
            (Op::Subscribe, 9),
            (Op::Unsubscribe, 10),
            (Op::Typing, 11),
            (Op::Presence, 12),
            (Op::Fault, 13),
        ] {
            assert_eq!(
                serde_json::to_value(op).expect("json"),
                serde_json::json!(n),
                "{op:?}"
            );
            let back: Op = serde_json::from_value(serde_json::json!(n)).expect("parse");
            assert_eq!(back, op);
        }
    }

    #[test]
    fn an_unknown_opcode_is_an_error() {
        assert!(serde_json::from_value::<Op>(serde_json::json!(14)).is_err());
        assert!(serde_json::from_value::<Op>(serde_json::json!(255)).is_err());
        assert_eq!(Op::try_from(99), Err(UnknownOp(99)));
    }

    #[test]
    fn server_only_ops_are_not_client_sendable() {
        // A client sending READY or EVENT is forging state, not making a request.
        for op in [
            Op::Hello,
            Op::Ready,
            Op::Resumed,
            Op::Resync,
            Op::BeatAck,
            Op::Event,
            Op::Fault,
        ] {
            assert!(!op.is_client_sendable(), "{op:?} must be server-only");
        }
        for op in [
            Op::Auth,
            Op::Resume,
            Op::Beat,
            Op::Subscribe,
            Op::Unsubscribe,
            Op::Typing,
            Op::Presence,
        ] {
            assert!(
                op.is_client_sendable(),
                "{op:?} must be accepted from clients"
            );
        }
    }

    #[test]
    fn only_beat_escapes_the_rate_limit() {
        // §10.4. Any other exemption would be a way to spend server work for free.
        assert!(!Op::Beat.counts_against_rate_limit());
        for op in [
            Op::Auth,
            Op::Resume,
            Op::Subscribe,
            Op::Unsubscribe,
            Op::Typing,
            Op::Presence,
        ] {
            assert!(op.counts_against_rate_limit(), "{op:?} must be limited");
        }
    }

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
