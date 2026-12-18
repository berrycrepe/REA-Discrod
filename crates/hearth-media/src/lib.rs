#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]
//! Upload handling and delivery. RECON_SPEC.md §15 Phase 8.
//!
//! **Phase 8.** What lands here: presigned upload targets, server-side content sniffing
//! (never trusting `Content-Type` or the filename), size caps, derivative generation, and
//! the `scan_state` gate that keeps an attachment invisible until it is clean.

pub mod blob;
pub mod scan;
pub mod sniff;
