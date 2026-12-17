//! Redis-backed fan-out, for horizontal deployments.
//!
//! Behind the `redis-bus` feature so the workspace builds and tests with no broker present.
//! RECON_SPEC.md §9.2, §16 q1.
//!
//! Uses plain pub/sub, not streams, because the durability a stream would add is already
//! provided by the `event` table: this carries live notification only, and anything a client
//! missed is replayed from the database (RECON_SPEC.md §13). Pub/sub is fire-and-forget, which
//! is exactly the right semantics for that split.

use std::sync::Arc;

use redis::AsyncCommands;

use crate::{Bus, BusError, Envelope, Stream, Subscription};

impl From<redis::RedisError> for BusError {
    fn from(err: redis::RedisError) -> Self {
        Self::Transport(err.to_string())
    }
}

#[derive(Clone)]
pub struct RedisBus {
    client: Arc<redis::Client>,
    publisher: redis::aio::ConnectionManager,
}

impl std::fmt::Debug for RedisBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisBus").finish_non_exhaustive()
    }
}

impl RedisBus {
    /// Connects, with a managed connection that reconnects on its own.
    pub async fn connect(url: &str) -> Result<Self, BusError> {
        let client = redis::Client::open(url)?;
        let publisher = redis::aio::ConnectionManager::new(client.clone()).await?;
        Ok(Self {
            client: Arc::new(client),
            publisher,
        })
    }
}

#[async_trait::async_trait]
impl Bus for RedisBus {
    async fn publish(&self, envelope: Envelope) -> Result<(), BusError> {
        let topic = envelope.stream.topic();
        let payload = serde_json::to_vec(&envelope)?;
        let mut conn = self.publisher.clone();
        // Failure here is logged by the caller and does not fail the request: the event is
        // already committed, and the outbox sweeper will republish it.
        let _: () = conn.publish(topic, payload).await?;
        Ok(())
    }

    async fn subscribe(&self, streams: &[Stream]) -> Result<Box<dyn Subscription>, BusError> {
        let mut pubsub = self.client.get_async_pubsub().await?;
        for s in streams {
            pubsub.subscribe(s.topic()).await?;
        }
        Ok(Box::new(RedisSubscription { pubsub }))
    }
}

struct RedisSubscription {
    pubsub: redis::aio::PubSub,
}

impl std::fmt::Debug for RedisSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisSubscription").finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl Subscription for RedisSubscription {
    async fn next(&mut self) -> Option<Envelope> {
        use futures_util::StreamExt;
        loop {
            let msg = self.pubsub.on_message().next().await?;
            let payload: Vec<u8> = msg.get_payload().ok()?;
            match serde_json::from_slice::<Envelope>(&payload) {
                Ok(env) => return Some(env),
                Err(err) => {
                    // A malformed message is another publisher's bug, or a version skew.
                    // Dropping it and continuing is right: one bad frame must not end the
                    // subscription, and the client's acknowledgement high-water mark means
                    // the gap turns into a RESYNC rather than silent loss.
                    tracing::warn!(error = %err, "undecodable bus message dropped");
                    continue;
                }
            }
        }
    }

    async fn subscribe(&mut self, streams: &[Stream]) -> Result<(), BusError> {
        for s in streams {
            self.pubsub.subscribe(s.topic()).await?;
        }
        Ok(())
    }

    async fn unsubscribe(&mut self, streams: &[Stream]) -> Result<(), BusError> {
        for s in streams {
            self.pubsub.unsubscribe(s.topic()).await?;
        }
        Ok(())
    }
}
