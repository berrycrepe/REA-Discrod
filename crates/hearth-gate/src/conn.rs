//! The gateway connection state machine. RECON_SPEC.md §10.3, §10.4, §13.
//!
//! One task per connection, owning its own state. Nothing is shared with another connection
//! except the session store and the bus, both of which are explicitly concurrent — so there
//! is no lock around per-connection state and no way for one slow client to stall another.
//!
//! # Lifecycle
//!
//! ```text
//! accept → HELLO ──→ AUTH ───→ READY ──┐
//!                 └→ RESUME ─→ replay → RESUMED ──┤→ running
//!                                    └→ RESYNC ───┘
//! ```
//!
//! A connection that neither authenticates nor resumes within the heartbeat timeout is
//! closed 4408: an unauthenticated socket costs a task and a buffer, and leaving them open is
//! how a gateway gets exhausted by clients that never say anything.

use std::collections::HashMap;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use hearth_domain::clock::Clock;
use hearth_proto::frame::{
    Ack, Auth, Beat, Fault, Frame, Hello, Presence, Ready, Resume, Resumed, Resync, StreamName,
    StreamRef, Subscribe, Typing,
};
use hearth_proto::gate::{CloseCode, Op};

use crate::limits;
use crate::session::SessionRecord;
use crate::GateState;

/// Why the connection is ending.
///
/// Returned rather than closed inline so every exit path funnels through one place that
/// sends the close frame and tidies the session — the alternative is a dozen scattered
/// `return`s, each of which can forget one of the two.
#[derive(Debug, Clone, Copy)]
enum Exit {
    Close(CloseCode),
    /// The client closed cleanly. §13.2: a clean close destroys the session deliberately,
    /// because 1000/1001 means "I am leaving", not "I will be back".
    ClientLeft,
    /// The socket vanished with no close frame — the signature of a network drop, which
    /// §13.2 says must stay resumable.
    Dropped,
}

/// Per-connection state after a successful handshake.
struct Live {
    session_id: uuid::Uuid,
    account_id: uuid::Uuid,
    subscriptions: Vec<StreamRef>,
}

/// Serves one connection to completion.
pub async fn serve(socket: WebSocket, state: GateState, version_ok: bool) {
    let (mut tx, mut rx) = socket.split();

    // §10.3: version is checked before anything else. A client speaking a protocol we do not
    // implement must be told to update, not handed frames it will misparse.
    if !version_ok {
        let _ = close_with(&mut tx, CloseCode::UnsupportedVersion).await;
        return;
    }

    let hello = Frame::new(
        Op::Hello,
        &Hello {
            heartbeat_ms: u64::try_from(limits::HEARTBEAT.as_millis()).unwrap_or(30_000),
            resume_window_s: limits::RESUME_WINDOW.as_secs(),
            // §10.3 divergence 3: sent before authentication so a draining server can
            // redirect a client that has not yet proved who it is.
            gate_url: state.gate_url.clone(),
        },
    );
    if send(&mut tx, &hello).await.is_err() {
        return;
    }

    // Outbound queue. Everything written to the socket goes through this channel, so the
    // fan-out task and the request loop never contend for the sink.
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Frame>(limits::SEND_BUFFER);
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            if send(&mut tx, &frame).await.is_err() {
                break;
            }
        }
        // Returning the sink so the caller can still send a close frame.
        tx
    });

    let (exit, session_id) = run(&mut rx, &out_tx, &state).await;

    // Shut the writer down before closing, so a queued frame is not lost between the last
    // event and the close frame.
    drop(out_tx);
    let mut sink = match writer.await {
        Ok(sink) => sink,
        Err(_) => return,
    };

    if let Some(session_id) = session_id {
        match exit {
            // §13.2: a clean close means "I am leaving", so the session goes with it. Keeping
            // it would let anyone holding the id resume a session its owner deliberately ended.
            Exit::ClientLeft => state.store.destroy(session_id),
            // A drop stays resumable — that is the whole point of the resume window.
            Exit::Dropped => {}
            // A terminal close cannot be resumed from, so the session is no use to anyone;
            // a transient one must survive, because resuming is exactly what the client is
            // being told to do.
            Exit::Close(code) => {
                if matches!(
                    code.recovery(),
                    hearth_proto::gate::Recovery::Terminal
                        | hearth_proto::gate::Recovery::FreshSession
                ) {
                    state.store.destroy(session_id);
                }
            }
        }
    }

    match exit {
        Exit::Close(code) => {
            let _ = close_with(&mut sink, code).await;
        }
        Exit::ClientLeft | Exit::Dropped => {}
    }
}

/// The handshake and the running loop.
/// Returns how the connection ended and, once the handshake succeeded, which session it was
/// for — the caller needs both to decide whether that session survives.
async fn run(
    rx: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin),
    out: &tokio::sync::mpsc::Sender<Frame>,
    state: &GateState,
) -> (Exit, Option<uuid::Uuid>) {
    // --- handshake
    let live = match handshake(rx, out, state).await {
        Ok(live) => live,
        // No session was established, so there is nothing to tidy.
        Err(exit) => return (exit, None),
    };
    let session_id = live.session_id;

    // --- fan-out: one subscription to the bus, filtered by this connection's streams.
    let mut bus_rx = match state
        .bus
        .subscribe(&to_bus_streams(&live.subscriptions))
        .await
    {
        Ok(sub) => sub,
        Err(err) => {
            tracing::error!(error = %err, "bus subscribe failed");
            return (Exit::Close(CloseCode::ServerError), Some(session_id));
        }
    };

    // Created after the handshake, so AUTH and RESUME are not charged against it: they
    // happen once per connection and are already bounded by the handshake timeout and the
    // per-account connection cap. A client therefore gets the full documented budget for
    // actual commands, rather than the budget minus one.
    let mut limiter = limits::RateLimiter::new();
    let mut last_beat = tokio::time::Instant::now();
    let mut beat_check = tokio::time::interval(limits::HEARTBEAT / 2);
    beat_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut subscriptions = live.subscriptions.clone();

    loop {
        tokio::select! {
            // Biased so inbound frames are handled before fan-out. A client that is
            // unsubscribing or going away should not have to wait behind a burst of events
            // it no longer wants.
            biased;

            incoming = rx.next() => {
                let Some(message) = incoming else {
                    return (Exit::Dropped, Some(session_id));
                };
                let message = match message {
                    Ok(m) => m,
                    // A transport error is a drop, not a protocol violation: §13.2 says a
                    // disconnect with no close code resumes.
                    Err(_) => return (Exit::Dropped, Some(session_id)),
                };
                match handle_message(
                    message,
                    out,
                    state,
                    &live,
                    &mut subscriptions,
                    &mut limiter,
                    &mut last_beat,
                )
                .await
                {
                    Ok(resubscribe) => {
                        if resubscribe {
                            match state.bus.subscribe(&to_bus_streams(&subscriptions)).await {
                                Ok(sub) => bus_rx = sub,
                                Err(err) => {
                                    tracing::error!(error = %err, "bus resubscribe failed");
                                    return (
                                        Exit::Close(CloseCode::ServerError),
                                        Some(session_id),
                                    );
                                }
                            }
                        }
                    }
                    Err(exit) => return (exit, Some(session_id)),
                }
            }

            event = bus_rx.next() => {
                let Some(envelope) = event else {
                    // The bus subscription ended, which with a lagged receiver means events
                    // were dropped. §13 says the honest answer is RESYNC, not silence.
                    let _ = out.try_send(Frame::new(Op::Resync, &Resync {
                        streams: subscriptions.clone(),
                        reason: "fan-out lagged".to_owned(),
                    }));
                    return (Exit::Close(CloseCode::ServerError), Some(session_id));
                };
                let stream = StreamRef {
                    stream: from_bus_kind(envelope.stream.kind),
                    id: envelope.stream.id,
                };
                // The bus may deliver a stream this connection has since unsubscribed from.
                if !subscriptions.contains(&stream) {
                    continue;
                }
                let frame = Frame::event(stream, envelope.seq, &envelope.kind, envelope.payload);
                if out.try_send(frame).is_err() {
                    // The client is not draining its queue. Dropping it is bounded work and
                    // it can resume; growing the queue without limit is not bounded.
                    tracing::warn!(session_id = %live.session_id, "send buffer full; closing");
                    return (Exit::Close(CloseCode::ServerError), Some(session_id));
                }
            }

            _ = beat_check.tick() => {
                if last_beat.elapsed() > limits::HEARTBEAT_TIMEOUT {
                    return (Exit::Close(CloseCode::HeartbeatTimeout), Some(session_id));
                }
                state.store.sweep(state.clock.now());
            }
        }
    }
}

/// `HELLO` has been sent; wait for `AUTH` or `RESUME`.
async fn handshake(
    rx: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin),
    out: &tokio::sync::mpsc::Sender<Frame>,
    state: &GateState,
) -> Result<Live, Exit> {
    let deadline = tokio::time::sleep(limits::HEARTBEAT_TIMEOUT);
    tokio::pin!(deadline);

    loop {
        let message = tokio::select! {
            incoming = rx.next() => match incoming {
                Some(Ok(m)) => m,
                Some(Err(_)) | None => return Err(Exit::Dropped),
            },
            // An unauthenticated socket costs a task and a buffer; letting it sit forever is
            // how a gateway is exhausted by clients that never speak.
            () = &mut deadline => return Err(Exit::Close(CloseCode::HeartbeatTimeout)),
        };

        let frame = match parse(message)? {
            Some(frame) => frame,
            None => continue,
        };
        if !frame.op.is_client_sendable() {
            return Err(Exit::Close(CloseCode::MalformedFrame));
        }

        match frame.op {
            Op::Auth => return authenticate(&frame, out, state).await,
            Op::Resume => return resume(&frame, out, state).await,
            // Anything else before authentication is a protocol violation: the server has no
            // idea who is asking.
            _ => return Err(Exit::Close(CloseCode::MalformedFrame)),
        }
    }
}

async fn authenticate(
    frame: &Frame,
    out: &tokio::sync::mpsc::Sender<Frame>,
    state: &GateState,
) -> Result<Live, Exit> {
    let auth: Auth = frame
        .payload()
        .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;

    let claims = state
        .verify_token(&auth.access_token)
        .map_err(|_| Exit::Close(CloseCode::AuthFailed))?;

    // §10.4: a ninth connection supersedes the oldest, rather than being refused. Refusing
    // would make a client that leaked connections permanently unable to open a good one.
    let existing = state.store.sessions_for_account(claims.account_id);
    if existing.len() >= limits::MAX_CONNECTIONS_PER_ACCOUNT {
        let overflow = existing.len() + 1 - limits::MAX_CONNECTIONS_PER_ACCOUNT;
        for old in existing.into_iter().take(overflow) {
            state.store.mark_not_resumable(old);
        }
    }

    let requested = dedupe(auth.subscribe);
    if requested.len() > limits::MAX_SUBSCRIPTIONS {
        return Err(Exit::Close(CloseCode::MalformedFrame));
    }
    let subscriptions = state
        .authorized_streams(claims.account_id, &requested)
        .await;

    let session_id = uuid::Uuid::now_v7();
    let now = state.clock.now();
    state.store.create(SessionRecord {
        session_id,
        account_id: claims.account_id,
        acks: HashMap::new(),
        subscriptions: subscriptions.clone(),
        expires_at: now
            + chrono::Duration::from_std(limits::RESUME_WINDOW)
                .unwrap_or_else(|_| chrono::Duration::minutes(30)),
        // Assigned by the store.
        created_order: 0,
        resumable: true,
    });

    let heads = state.stream_heads(&subscriptions).await;
    let spaces = state.spaces_for(claims.account_id).await;
    let chats = state.chats_for(claims.account_id).await;
    let cursors = state.cursors_for(claims.account_id).await;
    let ready = Ready {
        session_id,
        account_id: claims.account_id,
        spaces,
        chats,
        cursors,
        heads,
        // §10.3 divergence 4: only sent when the client's cached semantics are behind.
        caps_version: (auth.caps_version < state.caps_version).then_some(state.caps_version),
    };
    out.try_send(Frame::new(Op::Ready, &ready))
        .map_err(|_| Exit::Close(CloseCode::ServerError))?;

    Ok(Live {
        session_id,
        account_id: claims.account_id,
        subscriptions,
    })
}

async fn resume(
    frame: &Frame,
    out: &tokio::sync::mpsc::Sender<Frame>,
    state: &GateState,
) -> Result<Live, Exit> {
    let request: Resume = frame
        .payload()
        .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;

    let claims = state
        .verify_token(&request.access_token)
        .map_err(|_| Exit::Close(CloseCode::AuthFailed))?;

    let Some(record) = state.store.get(request.session_id) else {
        // 4401, not a bespoke code: §13.2's ladder sends the client to a fresh AUTH, which is
        // exactly the right action for a session that no longer exists.
        return Err(Exit::Close(CloseCode::AuthFailed));
    };
    // A session id belonging to someone else is answered identically to an unknown one.
    // Distinguishing them would let an attacker probe for live session ids.
    if record.account_id != claims.account_id {
        return Err(Exit::Close(CloseCode::AuthFailed));
    }
    if !record.resumable {
        return Err(Exit::Close(CloseCode::SessionSuperseded));
    }
    if record.expires_at <= state.clock.now() {
        return Err(Exit::Close(CloseCode::AuthFailed));
    }

    // Trust the client's acknowledgements over the stored ones where they are *further
    // ahead*: a beat may have been lost on the way out. Never accept one that is behind,
    // because that would replay events the client already applied.
    let mut marks: HashMap<StreamRef, i64> = record.acks.clone();
    for ack in &request.acks {
        let entry = marks.entry(ack.stream_ref()).or_insert(0);
        *entry = (*entry).max(ack.seq);
    }

    // Re-authorize every stream. Permissions may have changed while the client was away, and
    // a resume that trusted the stored subscription list would keep delivering events from a
    // room the account has since been removed from.
    let subscriptions = state
        .authorized_streams(claims.account_id, &record.subscriptions)
        .await;

    // §13.2: decide replay versus RESYNC *before* sending anything, so a client never gets a
    // partial replay followed by a RESYNC for the same stream.
    let mut gaps: Vec<(StreamRef, i64, i64)> = Vec::new();
    let mut total_gap: i64 = 0;
    for stream in &subscriptions {
        let from = marks.get(stream).copied().unwrap_or(0);
        let head = state.stream_head(*stream).await;
        let gap = (head - from).max(0);
        total_gap += gap;
        gaps.push((*stream, from, gap));
    }

    let oversized: Vec<StreamRef> = gaps
        .iter()
        .filter(|(_, _, gap)| *gap > limits::RESYNC_STREAM_THRESHOLD)
        .map(|(stream, _, _)| *stream)
        .collect();

    if !oversized.is_empty() || total_gap > limits::RESYNC_TOTAL_THRESHOLD {
        // Refetching 50 posts over REST is cheaper than replaying 5,000 events, and it bounds
        // worst-case replay cost. The session survives — that is §10.3's divergence 2.
        let streams = if total_gap > limits::RESYNC_TOTAL_THRESHOLD {
            subscriptions.clone()
        } else {
            oversized
        };
        let reason = if total_gap > limits::RESYNC_TOTAL_THRESHOLD {
            format!(
                "total gap {total_gap} exceeds {}",
                limits::RESYNC_TOTAL_THRESHOLD
            )
        } else {
            format!("stream gap exceeds {}", limits::RESYNC_STREAM_THRESHOLD)
        };
        out.try_send(Frame::new(Op::Resync, &Resync { streams, reason }))
            .map_err(|_| Exit::Close(CloseCode::ServerError))?;
        // The client refetches the named streams and acknowledges from there; marks for
        // those streams are advanced to head so the session does not immediately RESYNC again.
        for (stream, _, gap) in &gaps {
            if *gap > limits::RESYNC_STREAM_THRESHOLD || total_gap > limits::RESYNC_TOTAL_THRESHOLD
            {
                marks.insert(*stream, state.stream_head(*stream).await);
            }
        }
    }

    let mut replayed = 0usize;
    for (stream, from, gap) in gaps {
        if gap <= 0 || gap > limits::RESYNC_STREAM_THRESHOLD {
            continue;
        }
        if total_gap > limits::RESYNC_TOTAL_THRESHOLD {
            continue;
        }
        let events = state.replay(stream, from).await;
        for (seq, kind, payload) in events {
            out.try_send(Frame::event(stream, seq, &kind, payload))
                .map_err(|_| Exit::Close(CloseCode::ServerError))?;
            replayed += 1;
            marks.insert(stream, seq);
        }
    }

    // `RESUMED` terminates the replay, so a client knows when its state is current. Without
    // it, a client cannot distinguish "replay finished" from "replay is slow".
    out.try_send(Frame::new(
        Op::Resumed,
        &Resumed {
            replayed_count: replayed,
        },
    ))
    .map_err(|_| Exit::Close(CloseCode::ServerError))?;

    let acks: Vec<Ack> = marks
        .iter()
        .map(|(stream, seq)| Ack {
            stream: stream.stream,
            id: stream.id,
            seq: *seq,
        })
        .collect();
    state.store.ack(record.session_id, &acks, state.clock.now());
    state
        .store
        .set_subscriptions(record.session_id, subscriptions.clone());

    Ok(Live {
        session_id: record.session_id,
        account_id: claims.account_id,
        subscriptions,
    })
}

/// Handles one post-handshake frame. `Ok(true)` means the bus subscription must be rebuilt.
#[allow(clippy::too_many_arguments)]
async fn handle_message(
    message: Message,
    out: &tokio::sync::mpsc::Sender<Frame>,
    state: &GateState,
    live: &Live,
    subscriptions: &mut Vec<StreamRef>,
    limiter: &mut limits::RateLimiter,
    last_beat: &mut tokio::time::Instant,
) -> Result<bool, Exit> {
    let Some(frame) = parse(message)? else {
        return Ok(false);
    };

    if !frame.op.is_client_sendable() {
        return Err(Exit::Close(CloseCode::MalformedFrame));
    }

    if frame.op.counts_against_rate_limit() && !limiter.allow() {
        // A fault first, a close only on continued violation (§10.4). Closing immediately
        // would punish a brief burst as harshly as a sustained flood.
        let fault = Fault {
            code: "rate_limited".to_owned(),
            message: "Slow down.".to_owned(),
            retryable: true,
            retry_after_ms: Some(limiter.retry_after_ms()),
            gate_url: None,
        };
        if out.try_send(Frame::new(Op::Fault, &fault)).is_err() {
            return Err(Exit::Close(CloseCode::RateLimited));
        }
        return Ok(false);
    }

    match frame.op {
        Op::Beat => {
            *last_beat = tokio::time::Instant::now();
            let beat: Beat = frame
                .payload()
                .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;
            state
                .store
                .ack(live.session_id, &beat.acks, state.clock.now());
            out.try_send(Frame::bare(Op::BeatAck))
                .map_err(|_| Exit::Close(CloseCode::ServerError))?;
            Ok(false)
        }
        Op::Subscribe => {
            let request: Subscribe = frame
                .payload()
                .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;
            let allowed = state
                .authorized_streams(live.account_id, &dedupe(request.streams))
                .await;
            for stream in allowed {
                if !subscriptions.contains(&stream) {
                    if subscriptions.len() >= limits::MAX_SUBSCRIPTIONS {
                        let fault = Fault {
                            code: "validation_failed".to_owned(),
                            message: "Too many subscriptions.".to_owned(),
                            retryable: false,
                            retry_after_ms: None,
                            gate_url: None,
                        };
                        let _ = out.try_send(Frame::new(Op::Fault, &fault));
                        break;
                    }
                    subscriptions.push(stream);
                }
            }
            state
                .store
                .set_subscriptions(live.session_id, subscriptions.clone());
            Ok(true)
        }
        Op::Unsubscribe => {
            let request: Subscribe = frame
                .payload()
                .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;
            // No authorization check: dropping a subscription is always permitted, and
            // requiring a capability to stop receiving events would be absurd.
            subscriptions.retain(|s| !request.streams.contains(s));
            state
                .store
                .set_subscriptions(live.session_id, subscriptions.clone());
            Ok(true)
        }
        Op::Typing => {
            let mut typing: Typing = frame
                .payload()
                .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;
            // Ephemeral: never written to the event log (§13.1). The client's claimed
            // `account_id` is overwritten rather than trusted.
            typing.account_id = Some(live.account_id);
            let stream = StreamRef {
                stream: StreamName::Channel,
                id: typing.channel_id,
            };
            if subscriptions.contains(&stream) {
                state.publish_ephemeral(stream, "typing", &typing).await;
            }
            Ok(false)
        }
        Op::Presence => {
            let mut presence: Presence = frame
                .payload()
                .map_err(|_| Exit::Close(CloseCode::MalformedFrame))?;
            if !Presence::STATUSES.contains(&presence.status.as_str()) {
                let fault = Fault {
                    code: "validation_failed".to_owned(),
                    message: "Unknown presence status.".to_owned(),
                    retryable: false,
                    retry_after_ms: None,
                    gate_url: None,
                };
                let _ = out.try_send(Frame::new(Op::Fault, &fault));
                return Ok(false);
            }
            presence.account_id = Some(live.account_id);
            let stream = StreamRef {
                stream: StreamName::Account,
                id: live.account_id,
            };
            state.publish_ephemeral(stream, "presence", &presence).await;
            Ok(false)
        }
        // A second AUTH or RESUME on a live connection is a client bug, not a re-handshake.
        Op::Auth | Op::Resume => Err(Exit::Close(CloseCode::MalformedFrame)),
        _ => Err(Exit::Close(CloseCode::MalformedFrame)),
    }
}

/// Turns a websocket message into a frame, or decides the connection is over.
///
/// `Ok(None)` means "nothing to do" — a ping, a pong, or an empty frame.
fn parse(message: Message) -> Result<Option<Frame>, Exit> {
    let text = match message {
        Message::Text(text) => text,
        // Binary is not part of v1; `encoding=json` is the only encoding (§10.3).
        Message::Binary(_) => return Err(Exit::Close(CloseCode::MalformedFrame)),
        Message::Ping(_) | Message::Pong(_) => return Ok(None),
        Message::Close(_) => return Err(Exit::ClientLeft),
    };

    if text.len() > limits::MAX_FRAME_BYTES {
        return Err(Exit::Close(CloseCode::MalformedFrame));
    }
    serde_json::from_str::<Frame>(&text)
        .map(Some)
        .map_err(|_| Exit::Close(CloseCode::MalformedFrame))
}

async fn send(
    sink: &mut (impl SinkExt<Message, Error = axum::Error> + Unpin),
    frame: &Frame,
) -> Result<(), ()> {
    let text = serde_json::to_string(frame).map_err(|_| ())?;
    sink.send(Message::Text(text)).await.map_err(|_| ())
}

async fn close_with(
    sink: &mut (impl SinkExt<Message, Error = axum::Error> + Unpin),
    code: CloseCode,
) -> Result<(), ()> {
    let frame = Message::Close(Some(CloseFrame {
        code: code.code(),
        reason: std::borrow::Cow::Borrowed(code.reason()),
    }));
    sink.send(frame).await.map_err(|_| ())
}

/// Removes duplicates while preserving order.
fn dedupe(streams: Vec<StreamRef>) -> Vec<StreamRef> {
    let mut seen = std::collections::HashSet::new();
    streams.into_iter().filter(|s| seen.insert(*s)).collect()
}

fn to_bus_streams(streams: &[StreamRef]) -> Vec<hearth_bus::Stream> {
    streams
        .iter()
        .map(|s| hearth_bus::Stream {
            kind: match s.stream {
                StreamName::Space => hearth_bus::StreamKind::Space,
                StreamName::Channel => hearth_bus::StreamKind::Channel,
                StreamName::Account => hearth_bus::StreamKind::Account,
            },
            id: s.id,
        })
        .collect()
}

fn from_bus_kind(kind: hearth_bus::StreamKind) -> StreamName {
    match kind {
        hearth_bus::StreamKind::Space => StreamName::Space,
        hearth_bus::StreamKind::Channel => StreamName::Channel,
        hearth_bus::StreamKind::Account => StreamName::Account,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(n: u8) -> StreamRef {
        StreamRef {
            stream: StreamName::Channel,
            id: uuid::Uuid::from_bytes([n; 16]),
        }
    }

    #[test]
    fn dedupe_preserves_order_and_removes_repeats() {
        let input = vec![channel(1), channel(2), channel(1), channel(3), channel(2)];
        assert_eq!(dedupe(input), vec![channel(1), channel(2), channel(3)]);
    }

    #[test]
    fn stream_kinds_round_trip_through_the_bus() {
        // A mismatch would deliver a channel event on a space stream.
        for name in [StreamName::Space, StreamName::Channel, StreamName::Account] {
            let stream = StreamRef {
                stream: name,
                id: uuid::Uuid::nil(),
            };
            let bus = to_bus_streams(&[stream]);
            assert_eq!(from_bus_kind(bus[0].kind), name);
        }
    }

    #[test]
    fn oversized_frames_are_rejected_before_parsing() {
        // Parsing first would mean allocating whatever the client sent.
        let huge = Message::Text("x".repeat(limits::MAX_FRAME_BYTES + 1));
        assert!(matches!(
            parse(huge),
            Err(Exit::Close(CloseCode::MalformedFrame))
        ));
    }

    #[test]
    fn a_clean_close_is_distinguished_from_a_drop() {
        // §13.2 hangs on this: a clean close destroys the session, a drop keeps it resumable.
        assert!(matches!(parse(Message::Close(None)), Err(Exit::ClientLeft)));
        assert!(matches!(parse(Message::Ping(vec![])), Ok(None)));
        assert!(matches!(parse(Message::Pong(vec![])), Ok(None)));
    }

    #[test]
    fn binary_frames_are_refused_at_v1() {
        assert!(matches!(
            parse(Message::Binary(vec![1, 2, 3])),
            Err(Exit::Close(CloseCode::MalformedFrame))
        ));
    }
}
