//! Background jobs. RECON_SPEC.md §9, §13.4.
//!
//! **Phase 6 onward.** What lands here: notification fan-out with idempotent consumption
//! keyed on `(event_stream, event_seq)`, link unfurls, media derivatives, search index
//! maintenance, the event-log retention job that creates and detaches partitions
//! (RECON_SPEC.md §8.6 D9), and the outbox sweeper that republishes committed events whose
//! bus publish failed (§9.3).
