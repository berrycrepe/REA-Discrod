//! Upload handling and delivery. RECON_SPEC.md §15 Phase 8.
//!
//! **Phase 8.** What lands here: presigned upload targets, server-side content sniffing
//! (never trusting `Content-Type` or the filename), size caps, derivative generation, and
//! the `scan_state` gate that keeps an attachment invisible until it is clean.
