//! Pure domain types and invariants for Hearth.
//!
//! This crate deliberately has **no** I/O: no `tokio`, no `sqlx`, no `axum`. Everything here
//! is a value type or a pure function, so authorization and validation are exhaustively
//! testable without a database or a runtime. See RECON_SPEC.md §9.1.
//!
//! Phase 0 provides the foundations: identifiers, the capability bitset, the error taxonomy,
//! an injectable clock, and field validation. The authorization resolver (RECON_SPEC.md
//! §12.3) lands in Phase 4 and belongs in this crate for the same reason.

// Tests assert on panics and unwrap freely; the workspace lints that forbid those are about
// library and binary code paths, not about test bodies.
#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]

pub mod auth;
pub mod authz;
pub mod caps;
pub mod clock;
pub mod cursor;
pub mod error;
pub mod ids;
pub mod invite;
pub mod marks;
pub mod mention;
pub mod notify;
pub mod rank;
pub mod search;
pub mod validate;

pub use caps::{Caps, CapsError};
pub use clock::{Clock, SystemClock, Timestamp};
pub use error::{DomainError, ErrorCode};
