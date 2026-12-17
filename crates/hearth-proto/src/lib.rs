//! Wire types: the shapes that cross the network boundary.
//!
//! Separate from `hearth-domain` on purpose. A domain type is free to change shape as the
//! model evolves; a wire type is a published contract. Keeping them apart means a refactor
//! inside the domain cannot silently become a breaking API change — the compiler forces an
//! explicit conversion at the boundary, and that conversion is where versioning decisions
//! get made.
//!
//! RECON_SPEC.md §9.1, §10.2, §10.3.

#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]

pub mod envelope;
pub mod frame;
pub mod gate;

pub use envelope::{ErrorBody, ErrorEnvelope};
