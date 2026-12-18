//! Gateway frames. RECON_SPEC.md §10.3.
//!
//! `{ "op": <u8>, "t": <string?>, "s": <u64?>, "d": <object?> }`.
//!
//! The envelope is deliberately not an enum with per-op payloads. A malformed `d` must be
//! answerable with close 4400 *naming the op*, which means the op has to parse even when the
//! payload does not — an enum tagged on `op` would fail the whole frame and leave nothing to
//! report. So `d` stays a `Value` at the envelope level and each handler deserializes it.

use serde::{Deserialize, Serialize};

use crate::gate::Op;

/// The wire envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub op: Op,
    /// Event type, set only on [`Op::Event`] (e.g. `post.created`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<String>,
    /// Stream sequence, set only on [`Op::Event`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d: Option<serde_json::Value>,
}

impl Frame {
    /// Builds a frame with a typed payload.
    ///
    /// Serialization of our own payload types cannot fail in practice; if it somehow does,
    /// an empty payload is better than dropping the frame, because the op still tells the
    /// client what happened.
    pub fn new<T: Serialize>(op: Op, payload: &T) -> Self {
        Self {
            op,
            t: None,
            s: None,
            d: serde_json::to_value(payload).ok(),
        }
    }

    #[must_use]
    pub fn bare(op: Op) -> Self {
        Self {
            op,
            t: None,
            s: None,
            d: None,
        }
    }

    /// An `EVENT` frame, which is the only op carrying `t` and `s`.
    pub fn event(stream: StreamRef, seq: i64, kind: &str, payload: serde_json::Value) -> Self {
        Self {
            op: Op::Event,
            t: Some(kind.to_owned()),
            s: Some(seq),
            d: Some(serde_json::json!({
                "stream": stream.stream,
                "id": stream.id,
                "seq": seq,
                "d": payload,
            })),
        }
    }

    /// Deserializes this frame's payload.
    ///
    /// An absent `d` becomes an empty object, not `null`. Serde refuses `null` for a struct
    /// even when every field has a default, and `{"op":6}` — a heartbeat with nothing to
    /// acknowledge — has to be valid: it is what a client with no subscriptions sends to
    /// prove it is alive.
    pub fn payload<T: for<'de> Deserialize<'de>>(&self) -> Result<T, serde_json::Error> {
        match &self.d {
            Some(serde_json::Value::Null) | None => {
                serde_json::from_value(serde_json::Value::Object(serde_json::Map::new()))
            }
            Some(value) => serde_json::from_value(value.clone()),
        }
    }
}

/// A stream address, as it appears on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamRef {
    /// `space`, `channel` or `account`.
    pub stream: StreamName,
    pub id: uuid::Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamName {
    Space,
    Channel,
    Account,
}

impl StreamName {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Space => "space",
            Self::Channel => "channel",
            Self::Account => "account",
        }
    }
}

/// A client's high-water mark on one stream. RECON_SPEC.md §13.1.
///
/// The whole point of §10.3's divergence 1: resume replays from what the client *has*, which
/// only the client can report, rather than from what the server last *sent*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    pub stream: StreamName,
    pub id: uuid::Uuid,
    pub seq: i64,
}

impl Ack {
    #[must_use]
    pub fn stream_ref(&self) -> StreamRef {
        StreamRef {
            stream: self.stream,
            id: self.id,
        }
    }
}

// ---------------------------------------------------------------- payloads

/// `HELLO` (op 0), S→C.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub heartbeat_ms: u64,
    pub resume_window_s: u64,
    /// Where to reconnect. Sent *before* authentication (§10.3 divergence 3) so a client
    /// being drained learns its destination without first proving who it is.
    pub gate_url: Option<String>,
}

/// `AUTH` (op 1), C→S.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Auth {
    pub access_token: String,
    #[serde(default)]
    pub caps_version: u32,
    #[serde(default)]
    pub subscribe: Vec<StreamRef>,
}

/// `READY` (op 2), S→C.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ready {
    pub session_id: uuid::Uuid,
    pub account_id: uuid::Uuid,
    pub spaces: Vec<uuid::Uuid>,
    /// The account's chat channel ids (§12.5).
    ///
    /// Present for the same reason as `spaces`: without it a client must make a REST call
    /// before it can subscribe to its own direct messages, on every single reconnect. A chat
    /// belongs to no space, so `spaces` cannot imply it. Defaulted on deserialize so a client
    /// built against the Phase 3 protocol still parses a Phase 5 `READY`.
    #[serde(default)]
    pub chats: Vec<uuid::Uuid>,
    /// Read position and mention count per channel (§8.4).
    ///
    /// Sent with `READY` so a reconnecting client can paint unread badges from the first
    /// frame rather than after a round of REST calls. Channels the account cannot currently
    /// view are omitted (§12.6 rule 8), so this is not a listing of what exists.
    #[serde(default)]
    pub cursors: Vec<CursorState>,
    /// Current head of every subscribed stream, so a client knows immediately whether its
    /// cached state is behind without waiting for an event.
    pub heads: Vec<Ack>,
    /// Set when the client's `caps_version` is behind the server's (§10.3 divergence 4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caps_version: Option<u32>,
}

/// One channel's read state, for `READY`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CursorState {
    pub channel_id: uuid::Uuid,
    pub read_seq: i64,
    pub mention_count: i32,
}

/// `RESUME` (op 3), C→S.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Resume {
    pub session_id: uuid::Uuid,
    pub access_token: String,
    #[serde(default)]
    pub acks: Vec<Ack>,
}

/// `RESUMED` (op 4), S→C. Marks the end of replay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resumed {
    pub replayed_count: usize,
}

/// `RESYNC` (op 5), S→C. RECON_SPEC.md §10.3 divergence 2.
///
/// Distinct from "your session is gone": the client keeps its session and refetches only the
/// named streams over REST.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resync {
    pub streams: Vec<StreamRef>,
    pub reason: String,
}

/// `BEAT` (op 6), C→S. Carries acknowledgements (§10.3 divergence 1).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Beat {
    #[serde(default)]
    pub acks: Vec<Ack>,
}

/// `SUBSCRIBE` (op 9) and `UNSUBSCRIBE` (op 10), C→S.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Subscribe {
    #[serde(default)]
    pub streams: Vec<StreamRef>,
}

/// `TYPING` (op 11), C↔S. Ephemeral — never written to the event log.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Typing {
    pub channel_id: uuid::Uuid,
    /// Filled in by the server on the outbound copy; ignored on input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<uuid::Uuid>,
}

/// `PRESENCE` (op 12), C↔S. Ephemeral.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Presence {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<uuid::Uuid>,
}

impl Presence {
    /// The statuses the server accepts.
    pub const STATUSES: &'static [&'static str] = &["online", "idle", "busy", "invisible"];
}

/// `FAULT` (op 13), S→C.
///
/// A fault is not a close: it reports a problem the connection survives. The close-code
/// taxonomy is for problems it does not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fault {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// Set on a drain fault, so a client knows where to go before the 4503 arrives.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_round_trips() {
        let frame = Frame::new(
            Op::Hello,
            &Hello {
                heartbeat_ms: 41_250,
                resume_window_s: 1800,
                gate_url: None,
            },
        );
        let json = serde_json::to_string(&frame).expect("serialize");
        let back: Frame = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.op, Op::Hello);
        let hello: Hello = back.payload().expect("payload");
        assert_eq!(hello.heartbeat_ms, 41_250);
    }

    #[test]
    fn absent_fields_are_omitted_not_nulled() {
        // Keeps frames small on a connection that sends one every few seconds, and means a
        // client reading `s` can treat presence as "this is an event".
        let json = serde_json::to_string(&Frame::bare(Op::BeatAck)).expect("serialize");
        assert_eq!(json, r#"{"op":7}"#);
    }

    #[test]
    fn a_heartbeat_with_no_payload_is_valid() {
        // `{"op":6}` must parse as an empty ack list, because a client with nothing to
        // acknowledge still has to prove it is alive.
        let frame: Frame = serde_json::from_str(r#"{"op":6}"#).expect("parse");
        assert_eq!(frame.op, Op::Beat);
        let beat: Beat = frame.payload().expect("payload");
        assert!(beat.acks.is_empty());
    }

    #[test]
    fn an_unknown_op_fails_to_parse() {
        // Rather than silently becoming a known op. The connection answers with 4400.
        assert!(serde_json::from_str::<Frame>(r#"{"op":99}"#).is_err());
        assert!(serde_json::from_str::<Frame>(r#"{"op":"hello"}"#).is_err());
    }

    #[test]
    fn a_malformed_payload_still_leaves_the_op_readable() {
        // The reason `d` is a `Value` here: 4400 must be able to name the op it rejected.
        let frame: Frame =
            serde_json::from_str(r#"{"op":1,"d":{"access_token":12345}}"#).expect("envelope");
        assert_eq!(frame.op, Op::Auth);
        assert!(frame.payload::<Auth>().is_err(), "payload must not coerce");
    }

    #[test]
    fn event_frames_carry_type_and_sequence() {
        let stream = StreamRef {
            stream: StreamName::Channel,
            id: uuid::Uuid::nil(),
        };
        let frame = Frame::event(stream, 42, "post.created", serde_json::json!({ "x": 1 }));
        assert_eq!(frame.op, Op::Event);
        assert_eq!(frame.t.as_deref(), Some("post.created"));
        assert_eq!(frame.s, Some(42));
        let json = serde_json::to_value(&frame).expect("json");
        assert_eq!(json["d"]["stream"], "channel");
        assert_eq!(json["d"]["seq"], 42);
    }

    #[test]
    fn stream_names_serialize_in_lowercase() {
        // They must match the `stream_kind` enum in the database, or a resume would address
        // the wrong rows.
        for (name, text) in [
            (StreamName::Space, "space"),
            (StreamName::Channel, "channel"),
            (StreamName::Account, "account"),
        ] {
            assert_eq!(serde_json::to_value(name).expect("json"), text);
            assert_eq!(name.as_str(), text);
            let back: StreamName = serde_json::from_value(serde_json::json!(text)).expect("parse");
            assert_eq!(back, name);
        }
    }

    #[test]
    fn acks_parse_from_the_documented_shape() {
        let beat: Beat = serde_json::from_str(
            r#"{"acks":[{"stream":"channel","id":"00000000-0000-0000-0000-000000000000","seq":7}]}"#,
        )
        .expect("parse");
        assert_eq!(beat.acks.len(), 1);
        assert_eq!(beat.acks[0].seq, 7);
        assert_eq!(beat.acks[0].stream, StreamName::Channel);
    }
}
