//! The REST surface. RECON_SPEC.md §10.1.
//!
//! Phase 0 ships the frame: configuration, observability, liveness and readiness, and the
//! error envelope wired into axum. The resource routes land in Phases 1 onward.

#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]

pub mod access;
pub mod activity;
pub mod auth;
pub mod chats;
pub mod config;
pub mod error;
pub mod gate_access;
pub mod health;
pub mod invites;
pub mod media;
pub mod observability;
pub mod roles;
pub mod router;
pub mod search;
pub mod spaces;
pub mod state;

pub use config::Config;
pub use error::ApiError;
pub use state::AppState;
