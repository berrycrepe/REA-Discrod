//! An injectable clock.
//!
//! Time is a dependency, not an ambient fact. Token expiry (RECON_SPEC.md §12.1), mute
//! windows (§12.3 step 4), slow mode (§12.2), invite expiry, and the resume window (§13.2)
//! are all time-dependent, and every one of them needs tests that do not sleep.
//!
//! `hearth-testkit` provides a controllable implementation.

use std::sync::Arc;

/// A UTC instant. Always UTC: a local-time value has no business in a protocol or a database.
pub type Timestamp = chrono::DateTime<chrono::Utc>;

/// A source of the current time.
pub trait Clock: Send + Sync + std::fmt::Debug {
    fn now(&self) -> Timestamp;
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        chrono::Utc::now()
    }
}

impl<T: Clock + ?Sized> Clock for Arc<T> {
    fn now(&self) -> Timestamp {
        (**self).now()
    }
}

impl<T: Clock + ?Sized> Clock for &T {
    fn now(&self) -> Timestamp {
        (**self).now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_moves_forward() {
        let c = SystemClock;
        assert!(c.now() <= c.now());
    }

    #[test]
    fn clock_is_object_safe_and_blanket_impls_work() {
        let boxed: Arc<dyn Clock> = Arc::new(SystemClock);
        let _ = boxed.now();
        fn takes_clock<C: Clock>(c: C) -> Timestamp {
            c.now()
        }
        let _ = takes_clock(SystemClock);
        let _ = takes_clock(Arc::new(SystemClock));
    }
}
