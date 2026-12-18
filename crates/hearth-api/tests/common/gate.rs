//! A minimal gateway client for integration tests.
//!
//! Drives a real WebSocket against a real server bound to an ephemeral port, because the
//! things Phase 3 must prove — live delivery, resume after a disconnect, close codes — are
//! not observable through an in-process router.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, dead_code)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hearth_proto::frame::Frame;
use hearth_proto::gate::Op;
use tokio_tungstenite::tungstenite::Message;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Rewrites an `http` base URL to `ws`.
///
/// The harness hands out `http://` because that is what the REST helpers need; a WebSocket
/// client refuses that scheme outright. Converting here rather than in each test means one
/// place knows about it.
fn ws_url(url: &str) -> String {
    match url.strip_prefix("http://") {
        Some(rest) => format!("ws://{rest}"),
        None => match url.strip_prefix("https://") {
            Some(rest) => format!("wss://{rest}"),
            None => url.to_owned(),
        },
    }
}

/// A connected test client.
pub struct GateClient {
    socket: Socket,
}

/// How a connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// Closed with this code.
    Close(u16),
    /// The stream ended with no close frame.
    Dropped,
}

impl GateClient {
    /// Opens a connection and consumes the `HELLO`.
    pub async fn connect(base: &str) -> (Self, hearth_proto::frame::Hello) {
        Self::connect_raw(&format!("{base}/v1/gate?v=1&encoding=json")).await
    }

    pub async fn connect_raw(url: &str) -> (Self, hearth_proto::frame::Hello) {
        let (socket, _) = tokio_tungstenite::connect_async(ws_url(url))
            .await
            .expect("websocket connect");
        let mut client = Self { socket };
        let hello = client.expect_op(Op::Hello).await;
        (client, hello.payload().expect("hello payload"))
    }

    /// Opens a connection without reading anything, for version-negotiation tests.
    pub async fn connect_silent(url: &str) -> Self {
        let (socket, _) = tokio_tungstenite::connect_async(ws_url(url))
            .await
            .expect("websocket connect");
        Self { socket }
    }

    pub async fn send(&mut self, op: Op, payload: serde_json::Value) {
        let frame = serde_json::json!({ "op": op, "d": payload });
        self.socket
            .send(Message::Text(frame.to_string()))
            .await
            .expect("send");
    }

    pub async fn send_raw(&mut self, text: &str) {
        self.socket
            .send(Message::Text(text.to_owned()))
            .await
            .expect("send");
    }

    /// Reads the next frame, ignoring transport pings.
    ///
    /// Returns `Err(Ended)` when the connection finished, so a test can assert on the close
    /// code rather than hanging.
    pub async fn next(&mut self) -> Result<Frame, Ended> {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), self.socket.next()).await;
            let message = match message {
                Ok(Some(Ok(m))) => m,
                Ok(Some(Err(_)) | None) | Err(_) => return Err(Ended::Dropped),
            };
            match message {
                Message::Text(text) => {
                    return Ok(serde_json::from_str(&text)
                        .unwrap_or_else(|e| panic!("unparseable frame {text}: {e}")))
                }
                Message::Close(Some(frame)) => return Err(Ended::Close(frame.code.into())),
                Message::Close(None) => return Err(Ended::Dropped),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Binary(_) => panic!("unexpected binary frame"),
            }
        }
    }

    /// Returns a frame only if one is already waiting, after a short grace period.
    ///
    /// For asserting that something does **not** arrive. The grace period has to be long
    /// enough that a real delivery would have landed — the event it is looking for travels
    /// through a commit, the outbox and the bus — but short enough not to pad every run. A
    /// false pass here is a silent non-disclosure failure, so it errs long.
    pub async fn try_next(&mut self) -> Option<Frame> {
        match tokio::time::timeout(Duration::from_millis(750), self.next()).await {
            Ok(Ok(frame)) => Some(frame),
            // A close or a drop is not a delivered frame, which is what this asks about.
            Ok(Err(_)) | Err(_) => None,
        }
    }

    /// Reads until a frame with this op arrives, asserting nothing unexpected closes first.
    pub async fn expect_op(&mut self, op: Op) -> Frame {
        loop {
            match self.next().await {
                Ok(frame) if frame.op == op => return frame,
                Ok(frame) => {
                    // Beat acks and faults can interleave; anything else is a test failure.
                    assert!(
                        matches!(frame.op, Op::BeatAck),
                        "expected {op:?}, got {:?} ({:?})",
                        frame.op,
                        frame.d
                    );
                }
                Err(ended) => panic!("expected {op:?}, connection ended: {ended:?}"),
            }
        }
    }

    /// Reads until a frame with this op arrives, ignoring any events along the way.
    ///
    /// Distinct from `expect_op`, which treats an unexpected event as a failure: use this
    /// only where events are legitimately interleaved with the frame under test.
    pub async fn find_op(&mut self, op: Op) -> Frame {
        loop {
            match self.next().await {
                Ok(frame) if frame.op == op => return frame,
                Ok(_) => {}
                Err(ended) => panic!("expected {op:?}, connection ended: {ended:?}"),
            }
        }
    }

    /// Collects frames until `RESUMED`, returning the events replayed before it.
    pub async fn collect_until_resumed(&mut self) -> (Vec<Frame>, usize) {
        let mut events = Vec::new();
        loop {
            match self.next().await {
                Ok(frame) => match frame.op {
                    Op::Event => events.push(frame),
                    Op::Resumed => {
                        let resumed: hearth_proto::frame::Resumed =
                            frame.payload().expect("resumed payload");
                        return (events, resumed.replayed_count);
                    }
                    Op::BeatAck => {}
                    other => panic!("unexpected {other:?} during replay: {:?}", frame.d),
                },
                Err(ended) => panic!("connection ended during replay: {ended:?}"),
            }
        }
    }

    /// Waits for the connection to end and reports how.
    pub async fn expect_end(&mut self) -> Ended {
        loop {
            match self.next().await {
                Ok(frame) if matches!(frame.op, Op::BeatAck | Op::Fault) => {}
                Ok(frame) => panic!("expected the connection to end, got {:?}", frame.op),
                Err(ended) => return ended,
            }
        }
    }

    /// Drops the socket without a close frame — a simulated network drop, which §13.2 says
    /// must remain resumable.
    pub fn drop_without_closing(self) {
        drop(self.socket);
    }

    /// Closes cleanly, which §13.2 says destroys the session.
    pub async fn close_cleanly(mut self) {
        let _ = self.socket.close(None).await;
    }
}
