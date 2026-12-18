#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]
//! Background jobs. RECON_SPEC.md §9.3, §13.
//!
//! Three jobs, each closing a gap that was visible and documented rather than hidden:
//!
//! - [`jobs::OutboxPublisher`] — **the reason this crate exists.** 25 event kinds are appended
//!   to the durable log by the API; exactly one of them, `post.created`, was ever published to
//!   the bus. A connected client therefore saw new messages instantly and learned about a
//!   reaction, a pin, a deletion or a role change only when it next reconnected and resumed.
//!   This job makes the event log the publisher of record, so every kind is delivered live and
//!   handlers do not each have to remember a publish call.
//! - [`jobs::NotificationDrain`] — Phase 6 built the `notify_job` queue, the idempotent
//!   production and the claim/deliver protocol, and nothing drained it.
//! - [`jobs::AssetScanner`] — Phase 8 leaves an asset `pending` if the inline scan did not
//!   complete, and an attachment is invisible until its asset is clean.
//!
//! # What a job is allowed to assume
//!
//! Nothing about being alone. Every job here is safe to run in several processes at once:
//! the notification queue claims with `FOR UPDATE SKIP LOCKED`, the outbox watermark only
//! ever moves forward (`GREATEST`), and the scanner's state transition is a conditional
//! `UPDATE`. That is a requirement rather than a nicety — the point of a separate worker
//! binary is that you can run two.

pub mod delivery;
pub mod jobs;
pub mod runtime;

pub use runtime::{Job, JobContext, Outcome, Runtime, Schedule};
