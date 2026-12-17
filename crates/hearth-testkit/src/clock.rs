//! A controllable clock.
//!
//! Every time-dependent rule in Hearth — token expiry (RECON_SPEC.md §12.1), mute windows
//! (§12.3), slow mode, invite expiry, the resume window (§13.2), reconnect backoff — needs
//! tests that assert on boundaries. A test that sleeps is slow and flaky; a test that
//! advances a fake clock is neither.
//!
//! Interior mutability with a plain `Mutex` rather than an atomic, because a `Timestamp` is
//! wider than any atomic and the contention here is nil.

use std::sync::Mutex;

use hearth_domain::clock::{Clock, Timestamp};

/// A clock that only moves when told to.
#[derive(Debug)]
pub struct FakeClock {
    now: Mutex<Timestamp>,
}

impl FakeClock {
    /// Starts at a fixed, arbitrary instant.
    ///
    /// A fixed default rather than "now" so a failing test reproduces identically — a test
    /// whose fixture depends on the wall clock can fail only on a Tuesday.
    #[must_use]
    pub fn new() -> Self {
        Self::at("2026-01-01T00:00:00Z")
    }

    /// Starts at the given RFC 3339 instant.
    ///
    /// # Panics
    /// If `rfc3339` is not a valid timestamp. Test-only code: a bad literal is a bug to fix,
    /// not a condition to handle.
    #[must_use]
    pub fn at(rfc3339: &str) -> Self {
        let t = rfc3339
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap_or_else(|e| panic!("FakeClock::at({rfc3339:?}): {e}"));
        Self { now: Mutex::new(t) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Timestamp> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Moves time forward.
    pub fn advance(&self, by: chrono::Duration) {
        let mut guard = self.lock();
        *guard += by;
    }

    pub fn advance_secs(&self, secs: i64) {
        self.advance(chrono::Duration::seconds(secs));
    }

    pub fn advance_millis(&self, ms: i64) {
        self.advance(chrono::Duration::milliseconds(ms));
    }

    /// Jumps to an absolute instant, forward or backward.
    ///
    /// Backward motion is permitted deliberately: clock skew is real, and code that assumes
    /// time is monotonic should be testable against that assumption being false.
    pub fn set(&self, to: Timestamp) {
        *self.lock() = to;
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.lock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_move_on_its_own() {
        let c = FakeClock::new();
        let first = c.now();
        for _ in 0..1_000 {
            assert_eq!(c.now(), first);
        }
    }

    #[test]
    fn advances_exactly() {
        let c = FakeClock::new();
        let start = c.now();
        c.advance_secs(60);
        assert_eq!(c.now() - start, chrono::Duration::seconds(60));
        c.advance_millis(500);
        assert_eq!(c.now() - start, chrono::Duration::milliseconds(60_500));
    }

    #[test]
    fn default_start_is_deterministic() {
        assert_eq!(FakeClock::new().now(), FakeClock::new().now());
    }

    #[test]
    fn can_move_backward_to_model_skew() {
        let c = FakeClock::new();
        let start = c.now();
        c.set(start - chrono::Duration::hours(1));
        assert!(c.now() < start);
    }

    #[test]
    fn usable_through_the_clock_trait() {
        fn elapsed<C: Clock>(c: &C) -> Timestamp {
            c.now()
        }
        let c = FakeClock::at("2030-06-01T12:00:00Z");
        assert_eq!(elapsed(&c).to_rfc3339(), "2030-06-01T12:00:00+00:00");
    }

    #[test]
    fn shared_across_threads() {
        let c = std::sync::Arc::new(FakeClock::new());
        let start = c.now();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let c = std::sync::Arc::clone(&c);
                std::thread::spawn(move || c.advance_secs(1))
            })
            .collect();
        for h in handles {
            h.join().expect("thread");
        }
        assert_eq!(c.now() - start, chrono::Duration::seconds(8));
    }
}
