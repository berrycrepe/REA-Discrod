//! The WebSocket gateway. RECON_SPEC.md §10.3, §13.
//!
//! **Phase 3.** Nothing is implemented here yet. The crate exists so the workspace layout
//! (RECON_SPEC.md §9.1) is settled and so the frame and close-code taxonomies in
//! `hearth-proto::gate` — which Phase 0 does define and test — have an obvious home to be
//! consumed from.
//!
//! What lands here: session registry, heartbeat with acknowledgement tracking, `RESUME`
//! replay from the `event` table, `RESYNC` on an oversized gap, per-connection frame and
//! rate limits, and the close-code behavior asserted in `hearth-proto::gate`'s tests.

/// Re-exported for convenience; the taxonomy itself lives in `hearth-proto`.
pub use hearth_proto::gate::{CloseCode, Op, Recovery};
