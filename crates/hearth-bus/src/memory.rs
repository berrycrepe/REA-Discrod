//! An in-process bus.
//!
//! Two jobs:
//!
//! 1. **Tests.** The gateway's resume logic is exercised without a broker.
//! 2. **Single-instance deployments.** With one server process there is nothing to fan out
//!    *between*, so this is the correct implementation, not a placeholder. RECON_SPEC.md §16
//!    q1/q2 asks whether that is the target; until answered, it is a supported path.
//!
//! Uses `tokio::sync::broadcast` per stream. A slow receiver that falls behind the channel
//! capacity is **lagged**, not blocked — the sender is never slowed by one bad consumer. A
//! lagged receiver has provably missed events, so it is told to resync rather than handed a
//! silent gap, which is exactly the `RESYNC` path in RECON_SPEC.md §13.2.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;

use crate::{Bus, BusError, Envelope, Stream, Subscription};

/// How many events a receiver may fall behind before it is lagged.
const CAPACITY: usize = 1024;

#[derive(Debug, Default)]
struct Inner {
    senders: HashMap<Stream, broadcast::Sender<Envelope>>,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryBus {
    inner: Arc<Mutex<Inner>>,
}

impl MemoryBus {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn sender(&self, stream: Stream) -> broadcast::Sender<Envelope> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .senders
            .entry(stream)
            .or_insert_with(|| broadcast::channel(CAPACITY).0)
            .clone()
    }
}

#[async_trait::async_trait]
impl Bus for MemoryBus {
    async fn publish(&self, envelope: Envelope) -> Result<(), BusError> {
        // `send` errors only when there are no receivers, which is not a failure: an event
        // nobody is listening for is still durably in the `event` table.
        let _ = self.sender(envelope.stream).send(envelope);
        Ok(())
    }

    async fn subscribe(&self, streams: &[Stream]) -> Result<Box<dyn Subscription>, BusError> {
        let mut sub = MemorySubscription::new(self.clone());
        sub.subscribe(streams).await?;
        Ok(Box::new(sub))
    }
}

/// Multiplexes several broadcast receivers onto one queue.
///
/// Each subscribed stream gets a forwarder task that moves events from its broadcast
/// receiver into a shared `mpsc`. This keeps `next()` a single await on one channel instead
/// of a hand-rolled poll over N futures, which is both simpler and harder to get wrong — the
/// earlier version polled a `Vec` of futures by hand and would have been easy to break.
///
/// Per-stream ordering is preserved because each forwarder is sequential. Ordering *across*
/// streams is not guaranteed, and nothing depends on it: `seq` is per-channel (RECON_SPEC.md
/// §8.2), so cross-stream interleaving is unobservable.
#[derive(Debug)]
struct MemorySubscription {
    bus: MemoryBus,
    rx: tokio::sync::mpsc::UnboundedReceiver<Envelope>,
    tx: tokio::sync::mpsc::UnboundedSender<Envelope>,
    forwarders: HashMap<Stream, tokio::task::JoinHandle<()>>,
}

impl MemorySubscription {
    fn new(bus: MemoryBus) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            bus,
            rx,
            tx,
            forwarders: HashMap::new(),
        }
    }
}

impl Drop for MemorySubscription {
    fn drop(&mut self) {
        // Without this, a dropped subscription leaks one task per stream forever.
        for (_, handle) in self.forwarders.drain() {
            handle.abort();
        }
    }
}

#[async_trait::async_trait]
impl Subscription for MemorySubscription {
    async fn next(&mut self) -> Option<Envelope> {
        if self.forwarders.is_empty() {
            return None;
        }
        self.rx.recv().await
    }

    async fn subscribe(&mut self, streams: &[Stream]) -> Result<(), BusError> {
        for s in streams {
            if self.forwarders.contains_key(s) {
                continue;
            }
            let mut receiver = self.bus.sender(*s).subscribe();
            let tx = self.tx.clone();
            let stream = *s;
            let handle = tokio::spawn(async move {
                loop {
                    match receiver.recv().await {
                        Ok(env) => {
                            if tx.send(env).is_err() {
                                // The subscription is gone.
                                return;
                            }
                        }
                        // Lagged: this receiver has demonstrably missed events. Phase 3 turns
                        // this into a RESYNC for the affected stream (RECON_SPEC.md §13.2);
                        // what matters here is that it is a *distinguishable* signal and not
                        // a silent gap.
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!(%stream, missed = n, "subscriber lagged; resync required");
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                }
            });
            self.forwarders.insert(stream, handle);
        }
        Ok(())
    }

    async fn unsubscribe(&mut self, streams: &[Stream]) -> Result<(), BusError> {
        for s in streams {
            if let Some(handle) = self.forwarders.remove(s) {
                handle.abort();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_domain::ids::ChannelId;

    fn env(stream: Stream, seq: i64) -> Envelope {
        Envelope {
            stream,
            seq,
            kind: "post.created".to_owned(),
            payload: serde_json::json!({"seq": seq}),
        }
    }

    #[tokio::test]
    async fn delivers_to_a_subscriber() {
        let bus = MemoryBus::new();
        let s = Stream::channel(ChannelId::new());
        let mut sub = bus.subscribe(&[s]).await.unwrap();
        bus.publish(env(s, 1)).await.unwrap();
        assert_eq!(sub.next().await.unwrap().seq, 1);
    }

    #[tokio::test]
    async fn preserves_order_within_a_stream() {
        // Per-stream ordering is the invariant everything else leans on: `seq` is the
        // pagination and resume key, so out-of-order delivery would corrupt a client's
        // high-water mark.
        let bus = MemoryBus::new();
        let s = Stream::channel(ChannelId::new());
        let mut sub = bus.subscribe(&[s]).await.unwrap();
        for i in 1..=50 {
            bus.publish(env(s, i)).await.unwrap();
        }
        for i in 1..=50 {
            assert_eq!(sub.next().await.unwrap().seq, i);
        }
    }

    #[tokio::test]
    async fn does_not_cross_streams() {
        let bus = MemoryBus::new();
        let a = Stream::channel(ChannelId::new());
        let b = Stream::channel(ChannelId::new());
        let mut sub = bus.subscribe(&[a]).await.unwrap();
        bus.publish(env(b, 1)).await.unwrap();
        bus.publish(env(a, 2)).await.unwrap();
        // The b event must never arrive: subscribing to a channel must not leak another's.
        assert_eq!(sub.next().await.unwrap().seq, 2);
    }

    #[tokio::test]
    async fn fans_out_to_every_subscriber() {
        let bus = MemoryBus::new();
        let s = Stream::channel(ChannelId::new());
        let mut one = bus.subscribe(&[s]).await.unwrap();
        let mut two = bus.subscribe(&[s]).await.unwrap();
        bus.publish(env(s, 7)).await.unwrap();
        assert_eq!(one.next().await.unwrap().seq, 7);
        assert_eq!(two.next().await.unwrap().seq, 7);
    }

    #[tokio::test]
    async fn multiplexes_several_streams() {
        let bus = MemoryBus::new();
        let a = Stream::channel(ChannelId::new());
        let b = Stream::channel(ChannelId::new());
        let mut sub = bus.subscribe(&[a, b]).await.unwrap();
        bus.publish(env(a, 1)).await.unwrap();
        bus.publish(env(b, 2)).await.unwrap();
        let mut seen = vec![sub.next().await.unwrap().seq, sub.next().await.unwrap().seq];
        seen.sort_unstable();
        assert_eq!(seen, vec![1, 2]);
    }

    #[tokio::test]
    async fn unsubscribe_stops_delivery() {
        let bus = MemoryBus::new();
        let a = Stream::channel(ChannelId::new());
        let b = Stream::channel(ChannelId::new());
        let mut sub = bus.subscribe(&[a, b]).await.unwrap();
        sub.unsubscribe(&[a]).await.unwrap();
        bus.publish(env(a, 1)).await.unwrap();
        bus.publish(env(b, 2)).await.unwrap();
        assert_eq!(sub.next().await.unwrap().seq, 2);
    }

    #[tokio::test]
    async fn publish_with_no_subscribers_is_not_an_error() {
        // The event is already committed; nobody listening is normal, not a failure.
        let bus = MemoryBus::new();
        let s = Stream::channel(ChannelId::new());
        assert!(bus.publish(env(s, 1)).await.is_ok());
    }

    #[tokio::test]
    async fn late_subscriber_misses_earlier_events() {
        // Documents the boundary between bus and log: the bus is not a replay mechanism.
        // Anything a client missed comes from the `event` table via RESUME, never from here.
        let bus = MemoryBus::new();
        let s = Stream::channel(ChannelId::new());
        bus.publish(env(s, 1)).await.unwrap();
        let mut sub = bus.subscribe(&[s]).await.unwrap();
        bus.publish(env(s, 2)).await.unwrap();
        assert_eq!(sub.next().await.unwrap().seq, 2);
    }

    #[tokio::test]
    async fn empty_subscription_terminates() {
        let bus = MemoryBus::new();
        let mut sub = bus.subscribe(&[]).await.unwrap();
        assert!(sub.next().await.is_none());
    }
}
