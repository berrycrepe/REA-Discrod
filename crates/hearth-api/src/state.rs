//! Shared application state.
//!
//! A concrete struct of named dependencies, not a type-keyed registry. The tradeoff is
//! deliberate: adding a dependency means touching this file and every constructor, which is
//! exactly the friction that keeps the dependency list honest. A registry makes it free to
//! add one and impossible to see what a handler actually uses.

use std::sync::Arc;

use hearth_bus::Bus;
use hearth_domain::auth::password::Policy;
use hearth_domain::auth::token::SigningKey;
use hearth_domain::auth::vault::VaultKey;
use hearth_domain::clock::Clock;
use hearth_store::PgPool;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub bus: Arc<dyn Bus>,
    pub clock: Arc<dyn Clock>,
    pub started_at: hearth_domain::clock::Timestamp,
    /// Token signing key. `hearth-gate` will hold only the public half (RECON_SPEC.md §12.1).
    pub keys: Arc<SigningKey>,
    /// Encrypts TOTP secrets at rest.
    pub vault: Arc<VaultKey>,
    pub password_policy: Policy,
}

impl AppState {
    #[must_use]
    pub fn new(
        db: PgPool,
        bus: Arc<dyn Bus>,
        clock: Arc<dyn Clock>,
        keys: Arc<SigningKey>,
        vault: Arc<VaultKey>,
        password_policy: Policy,
    ) -> Self {
        let started_at = clock.now();
        Self {
            db,
            bus,
            clock,
            started_at,
            keys,
            vault,
            password_policy,
        }
    }
}

/// Hand-written so the pool's internals never land in a log line.
impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("db", &"PgPool")
            .field("bus", &self.bus)
            .field("started_at", &self.started_at)
            .field("password_policy", &self.password_policy)
            .finish()
    }
}
