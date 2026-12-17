//! Event fan-out.
//!
//! The bus carries events that have **already been committed** to the database. The database
//! is the source of truth about what happened (RECON_SPEC.md §9.3, transactional outbox); the
//! bus is only how live sessions learn about it promptly. That distinction is what makes a
//! dropped publish survivable: a sweeper republishes from the `event` table, and a resuming
//! client reads from it directly.
//!
//! Which is why [`Bus::publish`] returns `Result` but callers are expected to **log and
//! continue** rather than fail the request. The write already succeeded; failing the response
//! would tell the user their post did not happen when it did.

#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]

pub mod memory;
#[cfg(feature = "redis-bus")]
pub mod redis_bus;

use std::fmt;

pub use memory::MemoryBus;

/// Which stream an event belongs to. RECON_SPEC.md §13.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Space,
    Channel,
    Account,
}

impl StreamKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Space => "space",
            Self::Channel => "channel",
            Self::Account => "account",
        }
    }
}

/// A stream address: a kind plus the id of the thing it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Stream {
    pub kind: StreamKind,
    pub id: uuid::Uuid,
}

impl Stream {
    #[must_use]
    pub const fn new(kind: StreamKind, id: uuid::Uuid) -> Self {
        Self { kind, id }
    }

    #[must_use]
    pub fn channel(id: hearth_domain::ids::ChannelId) -> Self {
        Self::new(StreamKind::Channel, id.into_uuid())
    }

    #[must_use]
    pub fn space(id: hearth_domain::ids::SpaceId) -> Self {
        Self::new(StreamKind::Space, id.into_uuid())
    }

    #[must_use]
    pub fn account(id: hearth_domain::ids::AccountId) -> Self {
        Self::new(StreamKind::Account, id.into_uuid())
    }

    /// The broker-level topic name.
    #[must_use]
    pub fn topic(&self) -> String {
        format!("hearth:{}:{}", self.kind.as_str(), self.id)
    }
}

impl fmt::Display for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.id)
    }
}

/// A committed event, addressed to a stream.
///
/// `seq` is assigned by the database, not by the publisher, and is monotonic per stream. It
/// is what makes replay and duplicate-rejection possible (RECON_SPEC.md §13.4): a receiver
/// discards any `seq` at or below its high-water mark, so a redelivery is a no-op by
/// construction.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Envelope {
    pub stream: Stream,
    pub seq: i64,
    /// Dotted event name, e.g. `post.created`.
    pub kind: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, thiserror::Error)]
pub enum BusError {
    #[error("serialize: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("transport: {0}")]
    Transport(String),
    #[error("bus closed")]
    Closed,
}

/// A subscription to one or more streams.
#[async_trait::async_trait]
pub trait Subscription: Send + fmt::Debug {
    /// Waits for the next event. `None` once the bus is closed.
    async fn next(&mut self) -> Option<Envelope>;

    /// Adds streams to this subscription.
    async fn subscribe(&mut self, streams: &[Stream]) -> Result<(), BusError>;

    /// Removes streams from this subscription.
    async fn unsubscribe(&mut self, streams: &[Stream]) -> Result<(), BusError>;
}

/// Publish/subscribe fan-out.
///
/// Trait-abstracted so the gateway can be tested with no broker, and so a single-instance
/// deployment can skip Redis entirely (RECON_SPEC.md §9.2).
#[async_trait::async_trait]
pub trait Bus: Send + Sync + fmt::Debug {
    /// Publishes a committed event.
    ///
    /// Callers log failures and continue: see the module note on why this must not fail the
    /// request that produced the event.
    async fn publish(&self, envelope: Envelope) -> Result<(), BusError>;

    /// Opens a subscription to the given streams.
    async fn subscribe(&self, streams: &[Stream]) -> Result<Box<dyn Subscription>, BusError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_distinct_per_kind() {
        // The same UUID can legitimately name a space and a channel. If the topic did not
        // include the kind, a space event would be delivered to channel subscribers.
        let id = uuid::Uuid::now_v7();
        let a = Stream::new(StreamKind::Space, id).topic();
        let b = Stream::new(StreamKind::Channel, id).topic();
        assert_ne!(a, b, "topic must be namespaced by kind");
        assert!(a.starts_with("hearth:"));
    }

    #[test]
    fn stream_constructors_preserve_kind() {
        let cid = hearth_domain::ids::ChannelId::new();
        assert_eq!(Stream::channel(cid).kind, StreamKind::Channel);
        assert_eq!(Stream::channel(cid).id, cid.into_uuid());
        assert_eq!(
            Stream::space(hearth_domain::ids::SpaceId::new()).kind,
            StreamKind::Space
        );
        assert_eq!(
            Stream::account(hearth_domain::ids::AccountId::new()).kind,
            StreamKind::Account
        );
    }

    #[test]
    fn envelope_round_trips() {
        let env = Envelope {
            stream: Stream::channel(hearth_domain::ids::ChannelId::new()),
            seq: 42,
            kind: "post.created".to_owned(),
            payload: serde_json::json!({"id": "x"}),
        };
        let json = serde_json::to_string(&env).unwrap();
        assert_eq!(serde_json::from_str::<Envelope>(&json).unwrap(), env);
    }
}
