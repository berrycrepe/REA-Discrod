//! Persistence: the connection pool, migrations, and (from Phase 1) repositories.
//!
//! RECON_SPEC.md §9.1, §9.3. Repositories implement traits the domain declares, so domain
//! logic never names a database type.

#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic))]

pub mod asset;
pub mod block;
pub mod channel;
pub mod identity;
pub mod invite;
pub mod mark;
pub mod notify;
pub mod outbox;
pub mod post;
pub mod profile;
pub mod role;
pub mod search;
pub mod space;

use std::time::Duration;

// Re-exported so dependents can name database error variants without taking their own
// `sqlx` dependency, which would let database types leak into crates that should not know
// about them.
pub use sqlx;
pub use sqlx::postgres::PgPool;

/// Migrations, embedded in the binary.
///
/// Embedded rather than shipped as loose files so a deployed binary carries the exact schema
/// it was built against: there is no way to run version N of the server against version M of
/// the migration directory. `sqlx` checksums each migration, so an edit to one already
/// applied fails loudly instead of diverging silently.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    /// The row an operation targets does not exist, or has been soft-deleted.
    ///
    /// Distinct from `Database`: this is an ordinary, expected outcome that the API turns
    /// into a 404, not a fault to be logged and hidden behind a 500.
    #[error("not found")]
    NotFound,
    /// A concurrent writer won a race the caller must retry or report.
    ///
    /// Distinct from `Database`: a unique-constraint loss that the design *expects* (two
    /// accounts opening the same 1:1 chat at once) is an ordinary outcome, not a fault to be
    /// hidden behind a 500.
    #[error("conflict")]
    Conflict,
}

/// Pool configuration.
#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub url: String,
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
    /// Recycle connections periodically so a long-lived process cannot accumulate
    /// server-side state (prepared statements, session settings) indefinitely.
    pub max_lifetime: Option<Duration>,
    pub idle_timeout: Option<Duration>,
}

impl PoolConfig {
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            max_connections: 16,
            min_connections: 1,
            // Deliberately short. A request that cannot get a connection in 5s should fail
            // fast with `upstream_unavailable` rather than pile up behind a saturated pool
            // and convert a database problem into a request-queue problem.
            acquire_timeout: Duration::from_secs(5),
            max_lifetime: Some(Duration::from_secs(30 * 60)),
            idle_timeout: Some(Duration::from_secs(10 * 60)),
        }
    }
}

/// Connects, without running migrations.
pub async fn connect(cfg: &PoolConfig) -> Result<PgPool, StoreError> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(cfg.max_connections)
        .min_connections(cfg.min_connections)
        .acquire_timeout(cfg.acquire_timeout)
        .max_lifetime(cfg.max_lifetime)
        .idle_timeout(cfg.idle_timeout)
        .connect(&cfg.url)
        .await?;
    tracing::info!(
        max_connections = cfg.max_connections,
        "connected to postgres"
    );
    Ok(pool)
}

/// Applies any pending migrations.
///
/// `sqlx`'s migrator takes an advisory lock, so running several instances concurrently is
/// safe: one applies, the rest wait and then find nothing to do.
pub async fn migrate(pool: &PgPool) -> Result<(), StoreError> {
    MIGRATOR.run(pool).await?;
    tracing::info!("migrations up to date");
    Ok(())
}

/// A liveness check for `/readyz`.
///
/// `SELECT 1` deliberately: it exercises the pool and the connection without touching
/// application tables, so a readiness probe cannot be broken by a schema change.
pub async fn ping(pool: &PgPool) -> Result<(), StoreError> {
    sqlx::query("SELECT 1").execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_embedded_and_ordered() {
        let versions: Vec<_> = MIGRATOR.iter().map(|m| m.version).collect();
        assert!(!versions.is_empty(), "no migrations embedded");
        let mut sorted = versions.clone();
        sorted.sort_unstable();
        assert_eq!(versions, sorted, "migrations must be in version order");
        assert_eq!(
            versions.len(),
            versions
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            "duplicate migration version"
        );
    }

    #[test]
    fn pool_defaults_fail_fast() {
        let cfg = PoolConfig::new("postgres://localhost/x");
        assert!(cfg.acquire_timeout <= Duration::from_secs(10));
        assert!(cfg.max_connections >= cfg.min_connections);
        assert!(cfg.max_lifetime.is_some(), "connections must be recycled");
    }
}
