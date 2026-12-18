//! The WebSocket gateway. RECON_SPEC.md §10.3, §10.4, §13.
//!
//! This crate deliberately knows **nothing about authorization policy**. It asks, through
//! [`StreamAccess`], whether an account may subscribe to a stream, and the answer comes from
//! whoever wires the gateway up — in practice `hearth-api`, which owns the resolver bridge.
//! The inversion exists so the gateway does not grow a second, drifting copy of §12.3.
//!
//! # Layout
//!
//! - [`limits`] — every timing and bound from §10.4 and §13.2, in one place to tune.
//! - [`session`] — session records and acknowledgements; the in-process [`SessionStore`].
//! - `conn` — the per-connection state machine.

pub mod conn;
pub mod limits;
pub mod session;

use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use hearth_domain::clock::Clock;
use hearth_proto::frame::{Ack, StreamName, StreamRef};

pub use session::{MemorySessionStore, SessionRecord, SessionStore};

/// The protocol version this server implements.
pub const PROTOCOL_VERSION: u32 = 1;

/// Who the caller is, as established from an access token.
#[derive(Debug, Clone, Copy)]
pub struct GateClaims {
    pub account_id: uuid::Uuid,
}

/// A token the gateway would not accept.
///
/// Deliberately carries no detail about *why*. The gateway's only response to any of the
/// reasons — bad signature, wrong issuer, expired, wrong `typ` — is close 4401, and a reason
/// code on the wire would tell an attacker which part of a forged token to fix.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("the access token was rejected")]
pub struct TokenRejected;

/// Authorization and state lookups the gateway needs but does not implement.
///
/// Async-trait via boxed futures rather than `async fn` in trait, because this is used as
/// `dyn StreamAccess` — one implementation shared by every connection — and `async fn` in
/// traits is not dyn-compatible.
pub trait StreamAccess: Send + Sync + std::fmt::Debug {
    /// Filters `requested` down to the streams this account may actually receive.
    ///
    /// Filtering rather than failing: a client asking for a room it has since lost access to
    /// should get the rest of its subscriptions, not a dead connection. The omission is
    /// visible to the client because `READY` reports the heads of what it actually got.
    fn authorized_streams<'a>(
        &'a self,
        account_id: uuid::Uuid,
        requested: &'a [StreamRef],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<StreamRef>> + Send + 'a>>;

    /// The account's chat channel ids, for `READY` (§12.5).
    ///
    /// Separate from [`Self::spaces_for`] because a chat has no space: neither list can be
    /// derived from the other.
    fn chats_for<'a>(
        &'a self,
        account_id: uuid::Uuid,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<uuid::Uuid>> + Send + 'a>>;

    /// The account's read cursors, for `READY` (§8.4). Already filtered by visibility.
    fn cursors_for<'a>(
        &'a self,
        account_id: uuid::Uuid,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Vec<hearth_proto::frame::CursorState>> + Send + 'a>,
    >;

    /// Spaces the account belongs to, for `READY`.
    fn spaces_for<'a>(
        &'a self,
        account_id: uuid::Uuid,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<uuid::Uuid>> + Send + 'a>>;

    /// Verifies an access token.
    fn verify_token(&self, token: &str) -> Result<GateClaims, TokenRejected>;
}

/// Everything a connection needs.
#[derive(Clone)]
pub struct GateState {
    pub db: hearth_store::PgPool,
    pub bus: Arc<dyn hearth_bus::Bus>,
    pub clock: Arc<dyn Clock>,
    pub store: Arc<dyn SessionStore>,
    pub access: Arc<dyn StreamAccess>,
    /// Advertised in `HELLO` so a draining server can redirect clients (§10.3 divergence 3).
    pub gate_url: Option<String>,
    /// Current capability-semantics version (§10.3 divergence 4).
    pub caps_version: u32,
}

impl std::fmt::Debug for GateState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GateState")
            .field("gate_url", &self.gate_url)
            .field("caps_version", &self.caps_version)
            .finish_non_exhaustive()
    }
}

impl GateState {
    pub(crate) fn verify_token(&self, token: &str) -> Result<GateClaims, TokenRejected> {
        self.access.verify_token(token)
    }

    pub(crate) async fn authorized_streams(
        &self,
        account_id: uuid::Uuid,
        requested: &[StreamRef],
    ) -> Vec<StreamRef> {
        self.access.authorized_streams(account_id, requested).await
    }

    pub(crate) async fn chats_for(&self, account_id: uuid::Uuid) -> Vec<uuid::Uuid> {
        self.access.chats_for(account_id).await
    }

    pub(crate) async fn cursors_for(
        &self,
        account_id: uuid::Uuid,
    ) -> Vec<hearth_proto::frame::CursorState> {
        self.access.cursors_for(account_id).await
    }

    pub(crate) async fn spaces_for(&self, account_id: uuid::Uuid) -> Vec<uuid::Uuid> {
        self.access.spaces_for(account_id).await
    }

    /// Current head of one stream.
    ///
    /// Reads `stream_head`, which the outbox maintains. Returning 0 on error is deliberate:
    /// a head of 0 means "replay everything you are missing", and a client receiving a few
    /// duplicate events is a documented, idempotent outcome (§13), whereas a dropped
    /// connection on a transient read error is not.
    pub(crate) async fn stream_head(&self, stream: StreamRef) -> i64 {
        let result: Result<Option<i64>, sqlx::Error> = sqlx::query_scalar(
            "SELECT head FROM stream_head WHERE stream_kind = $1::stream_kind AND stream_id = $2",
        )
        .bind(stream.stream.as_str())
        .bind(stream.id)
        .fetch_optional(&self.db)
        .await;
        match result {
            Ok(head) => head.unwrap_or(0),
            Err(err) => {
                tracing::warn!(error = %err, "stream head lookup failed");
                0
            }
        }
    }

    pub(crate) async fn stream_heads(&self, streams: &[StreamRef]) -> Vec<Ack> {
        let mut heads = Vec::with_capacity(streams.len());
        for stream in streams {
            heads.push(Ack {
                stream: stream.stream,
                id: stream.id,
                seq: self.stream_head(*stream).await,
            });
        }
        heads
    }

    /// Reads events after `from` for replay.
    pub(crate) async fn replay(
        &self,
        stream: StreamRef,
        from: i64,
    ) -> Vec<(i64, String, serde_json::Value)> {
        let kind = match stream.stream {
            StreamName::Space => hearth_store::outbox::StreamKind::Space,
            StreamName::Channel => hearth_store::outbox::StreamKind::Channel,
            StreamName::Account => hearth_store::outbox::StreamKind::Account,
        };
        match hearth_store::outbox::read_after(&self.db, kind, stream.id, from, limits::REPLAY_PAGE)
            .await
        {
            Ok(events) => events,
            Err(err) => {
                // An empty replay followed by `RESUMED` leaves the client believing it is
                // current when it is not, so this is logged loudly. The client's own
                // `heads` comparison in `READY` is the backstop.
                tracing::error!(error = %err, "replay read failed");
                Vec::new()
            }
        }
    }

    /// Publishes an ephemeral frame — typing, presence — which is **never** logged (§13.1).
    pub(crate) async fn publish_ephemeral<T: serde::Serialize>(
        &self,
        stream: StreamRef,
        kind: &str,
        payload: &T,
    ) {
        let bus_stream = hearth_bus::Stream {
            kind: match stream.stream {
                StreamName::Space => hearth_bus::StreamKind::Space,
                StreamName::Channel => hearth_bus::StreamKind::Channel,
                StreamName::Account => hearth_bus::StreamKind::Account,
            },
            id: stream.id,
        };
        let Ok(payload) = serde_json::to_value(payload) else {
            return;
        };
        if let Err(err) = self
            .bus
            .publish(hearth_bus::Envelope {
                stream: bus_stream,
                // seq 0: ephemeral frames have no position in the log, and a client must not
                // acknowledge one as though it did.
                seq: 0,
                kind: kind.to_owned(),
                payload,
            })
            .await
        {
            tracing::debug!(error = %err, "ephemeral publish failed");
        }
    }
}

/// Query parameters on `/v1/gate`.
#[derive(Debug, serde::Deserialize)]
pub struct GateQuery {
    #[serde(default)]
    pub v: Option<u32>,
    #[serde(default)]
    pub encoding: Option<String>,
}

/// `GET /v1/gate?v=1&encoding=json`.
pub fn routes() -> Router<GateState> {
    Router::new().route("/gate", get(upgrade))
}

async fn upgrade(
    ws: WebSocketUpgrade,
    State(state): State<GateState>,
    Query(query): Query<GateQuery>,
) -> Response {
    // The version is validated *after* the upgrade rather than by refusing it, so the client
    // receives close 4426 — which §10.3 says means "prompt for an update" — instead of a bare
    // HTTP error it has no taxonomy for.
    let version_ok = query.v.unwrap_or(PROTOCOL_VERSION) == PROTOCOL_VERSION
        // `map_or(true, ..)` rather than `is_none_or`, which is newer than this workspace's
        // declared MSRV.
        && query
            .encoding
            .as_deref()
            .map_or(true, |e| e.eq_ignore_ascii_case("json"));

    ws.max_frame_size(limits::MAX_FRAME_BYTES)
        .max_message_size(limits::MAX_FRAME_BYTES)
        .on_upgrade(move |socket| conn::serve(socket, state, version_ok))
}
