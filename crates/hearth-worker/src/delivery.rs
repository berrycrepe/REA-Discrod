//! Notification transport. RECON_SPEC.md §15 Phase 6.
//!
//! # There is no real transport, and this says so
//!
//! Phase 6 specified "worker-driven delivery with idempotent job consumption". The queue, the
//! idempotent production and the claim/deliver/defer protocol are all real and tested. What
//! does **not** exist is anywhere for a notification to go: no email sender, no web push, no
//! mobile push, no SMTP configuration. None of those is in any phase of §15.
//!
//! So this module defines the boundary and ships the only honest implementation of it — one
//! that records what it would have sent. That is worth having rather than leaving the queue
//! undrained: it exercises claim, redelivery, deferral and the attempt counter end to end, so
//! the day a transport is added it plugs into a protocol that has been exercised rather than
//! one that has only been designed.
//!
//! [`RecordingDeliverer`] is **not** a stub standing in for missing work. It is the correct
//! behaviour for a deployment with no transport configured: drain the queue, record the
//! intent, and do not pretend a message was sent.

use hearth_domain::ids::{AccountId, ChannelId, PostId};

/// A notification waiting to go out.
#[derive(Debug, Clone)]
pub struct Notification {
    pub post_id: PostId,
    pub account_id: AccountId,
    pub channel_id: ChannelId,
    /// Whether this is a mention rather than ordinary channel activity. A transport would use
    /// it to choose urgency; nothing here does.
    pub is_mention: bool,
    pub attempts: i32,
}

/// What happened to one notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivered {
    /// Handed to a transport, or deliberately recorded in the absence of one.
    Sent,
    /// Could not be sent now; try again later. The reason is logged, not shown to anyone.
    Retry(String),
    /// Will never succeed — a recipient with no reachable address, say. Dropped rather than
    /// retried forever, because a queue that never empties hides the ones that could succeed.
    Drop(String),
}

/// Where notifications go.
pub trait Deliverer: Send + Sync + std::fmt::Debug {
    fn deliver<'a>(
        &'a self,
        notification: &'a Notification,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Delivered> + Send + 'a>>;
}

/// Records what it would have sent, and sends nothing.
///
/// The default, and correct for a deployment with no transport configured.
#[derive(Debug, Default)]
pub struct RecordingDeliverer {
    sent: std::sync::atomic::AtomicU64,
}

impl RecordingDeliverer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many notifications have been recorded. For tests and for a readiness probe.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.sent.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Deliverer for RecordingDeliverer {
    fn deliver<'a>(
        &'a self,
        notification: &'a Notification,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Delivered> + Send + 'a>> {
        Box::pin(async move {
            self.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // Ids only. A notification's *content* is the post body, and writing message text
            // into an operator's log would put private conversation into a place with
            // different access rules from the conversation itself.
            tracing::info!(
                post_id = %notification.post_id,
                account_id = %notification.account_id,
                channel_id = %notification.channel_id,
                is_mention = notification.is_mention,
                "notification recorded; no transport is configured"
            );
            Delivered::Sent
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Notification {
        Notification {
            post_id: PostId::new(),
            account_id: AccountId::new(),
            channel_id: ChannelId::new(),
            is_mention: true,
            attempts: 0,
        }
    }

    #[tokio::test]
    async fn the_recording_deliverer_counts_what_it_would_have_sent() {
        let d = RecordingDeliverer::new();
        assert_eq!(d.count(), 0);
        assert_eq!(d.deliver(&fixture()).await, Delivered::Sent);
        assert_eq!(d.deliver(&fixture()).await, Delivered::Sent);
        assert_eq!(d.count(), 2);
    }
}
