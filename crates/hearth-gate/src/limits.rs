//! Gateway limits and timings. RECON_SPEC.md §10.4, §13.2.
//!
//! Every number here is a first guess to be tuned against real distributions, as §13.2 says
//! of the resume thresholds. They are collected in one module so tuning them is a diff to one
//! file rather than a hunt through the connection loop.

use std::time::Duration;

/// Advertised in `HELLO`. Clients are expected to apply jitter to their *first* beat so a
/// restart does not synchronize every client onto the same tick.
pub const HEARTBEAT: Duration = Duration::from_secs(30);

/// How long a connection may go without a `BEAT` before close 4408.
///
/// 2.5 intervals, not 1: a client that loses one beat to a slow network has not gone away,
/// and closing on a single miss would churn connections on mobile networks constantly.
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(75);

/// How long a disconnected session remains resumable (§13.2).
pub const RESUME_WINDOW: Duration = Duration::from_secs(30 * 60);

/// Command budget per window, excluding `BEAT` (§10.4).
pub const RATE_LIMIT_FRAMES: u32 = 60;
pub const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(30);

/// Maximum client frame size. Over it, close 4400.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Concurrent connections per account; a further one supersedes the oldest with 4409.
pub const MAX_CONNECTIONS_PER_ACCOUNT: usize = 8;

/// Subscription cap per connection.
pub const MAX_SUBSCRIPTIONS: usize = 500;

/// Replay is refused above this many missed events on **one** stream (§13.2).
pub const RESYNC_STREAM_THRESHOLD: i64 = 2_000;

/// Replay is refused above this many missed events across **all** streams.
pub const RESYNC_TOTAL_THRESHOLD: i64 = 20_000;

/// How many events one replay query fetches at a time.
pub const REPLAY_PAGE: i64 = 500;

/// Outbound frame buffer per connection.
///
/// When a client is too slow to drain this, the server does not block the whole fan-out
/// waiting: it drops the connection with 4500 and lets the client resume, which is bounded
/// work, whereas an unbounded queue is not.
pub const SEND_BUFFER: usize = 256;

// Invariants, checked at compile time so a bad tuning cannot ship behind a skipped test.
//
// A one-interval heartbeat timeout would churn connections on any network that drops a
// single beat; a session that did not outlive its connection would make resume unreachable;
// and a per-stream threshold at or above the total would leave the cheaper per-stream check
// unreachable.
const _: () = assert!(HEARTBEAT_TIMEOUT.as_secs() >= HEARTBEAT.as_secs() * 2);
const _: () = assert!(HEARTBEAT_TIMEOUT.as_secs() < RESUME_WINDOW.as_secs());
const _: () = assert!(RESYNC_STREAM_THRESHOLD < RESYNC_TOTAL_THRESHOLD);
const _: () = assert!(REPLAY_PAGE < RESYNC_STREAM_THRESHOLD);

/// A fixed-window rate limiter.
///
/// Fixed window, not a token bucket: §10.4 is specified as "60 frames per 30 seconds", and a
/// limiter that implements something subtly different from the documented limit is worse than
/// a crude one that matches it. The burst at a window boundary is accepted and bounded at
/// twice the budget.
#[derive(Debug)]
pub struct RateLimiter {
    window_started: std::time::Instant,
    count: u32,
}

impl RateLimiter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            window_started: std::time::Instant::now(),
            count: 0,
        }
    }

    /// Records one chargeable frame; returns `false` when the budget is spent.
    pub fn allow(&mut self) -> bool {
        let now = std::time::Instant::now();
        if now.duration_since(self.window_started) >= RATE_LIMIT_WINDOW {
            self.window_started = now;
            self.count = 0;
        }
        self.count += 1;
        self.count <= RATE_LIMIT_FRAMES
    }

    /// Milliseconds until the budget refreshes, for `retry_after_ms`.
    #[must_use]
    pub fn retry_after_ms(&self) -> u64 {
        let elapsed = std::time::Instant::now().duration_since(self.window_started);
        u64::try_from(RATE_LIMIT_WINDOW.saturating_sub(elapsed).as_millis())
            .unwrap_or(u64::from(RATE_LIMIT_FRAMES))
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limiter_allows_exactly_the_budget() {
        let mut limiter = RateLimiter::new();
        for i in 1..=RATE_LIMIT_FRAMES {
            assert!(limiter.allow(), "frame {i} should be allowed");
        }
        assert!(
            !limiter.allow(),
            "the budget must be exactly {RATE_LIMIT_FRAMES}"
        );
    }

    #[test]
    fn retry_after_never_exceeds_the_window() {
        let limiter = RateLimiter::new();
        let after = limiter.retry_after_ms();
        assert!(
            after <= u64::try_from(RATE_LIMIT_WINDOW.as_millis()).unwrap_or(u64::MAX),
            "retry_after {after} exceeds the window"
        );
    }
}
