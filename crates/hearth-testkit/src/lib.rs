//! Test fixtures and doubles.
//!
//! A separate crate rather than `#[cfg(test)]` helpers, so every crate can share one fake
//! clock and one set of fixtures. RECON_SPEC.md §9.1.

// This crate is test support. The workspace forbids panics in production paths; here a
// panic on a malformed fixture is the desired behavior — a bad literal in a test is a bug to
// fix immediately, not a condition to thread a Result through every test body.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

pub mod clock;

pub use clock::FakeClock;
