//! The REST server binary.

#![allow(clippy::expect_used)]

use std::sync::Arc;

use anyhow::Context;
use hearth_api::{observability, router, state::AppState, Config};
use hearth_domain::auth::token::SigningKey;
use hearth_domain::auth::vault::VaultKey;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = Config::load().context("load configuration")?;
    observability::init_tracing(&cfg.log_filter, cfg.log_json);

    let metrics = match observability::init_metrics() {
        Ok(handle) => Some(handle),
        Err(err) => {
            // Not fatal: serving traffic without metrics beats not serving traffic.
            tracing::error!(error = %err, "metrics recorder unavailable");
            None
        }
    };

    let pool_cfg = {
        let mut p = hearth_store::PoolConfig::new(&cfg.database_url);
        p.max_connections = cfg.database_max_connections;
        p
    };
    let db = hearth_store::connect(&pool_cfg)
        .await
        .context("connect to postgres")?;

    if cfg.migrate_on_start {
        hearth_store::migrate(&db).await.context("run migrations")?;
    }

    // RECON_SPEC.md §9.2: Redis is for fan-out between instances. A single instance has
    // nothing to fan out between, so the in-process bus is the correct choice until the
    // deployment is horizontal (§16 q1).
    let bus = Arc::new(hearth_bus::MemoryBus::new());
    let clock = Arc::new(hearth_domain::clock::SystemClock);

    let keys = Arc::new(load_signing_key(&cfg)?);
    let vault = Arc::new(load_vault_key(&cfg)?);
    // Created eagerly so a misconfigured media root fails at startup rather than on the
    // first upload, when a user is waiting on it.
    std::fs::create_dir_all(&cfg.media_root)
        .with_context(|| format!("could not create media_root {}", cfg.media_root))?;
    let blobs: std::sync::Arc<dyn hearth_media::blob::BlobStore> =
        std::sync::Arc::new(hearth_media::blob::FsBlobStore::new(&cfg.media_root));

    let state = AppState::new(db, bus, clock, keys, vault, cfg.password_policy(), blobs);
    let app = router::build(state, &cfg, metrics);

    let listener = tokio::net::TcpListener::bind(cfg.bind)
        .await
        .with_context(|| format!("bind {}", cfg.bind))?;
    let addr = listener.local_addr().context("local addr")?;
    tracing::info!(%addr, "hearth-api listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("serve")?;

    tracing::info!("shutdown complete");
    Ok(())
}

/// Loads the token signing key, or generates an ephemeral one.
///
/// A generated key is a development convenience with a real consequence — every issued token
/// becomes invalid at restart — so it is logged at `warn`, not hidden. Supplying only one half
/// of the pair is a configuration error and refuses to start rather than silently falling back
/// to a generated key, which would be the worst of both: the server would appear configured
/// while issuing tokens nothing else can verify.
fn load_signing_key(cfg: &Config) -> anyhow::Result<SigningKey> {
    match (&cfg.jwt_private_key_pem, &cfg.jwt_public_key_pem) {
        (Some(private), Some(public)) => {
            let key = SigningKey::from_pem(private.as_bytes(), public.as_bytes())
                .map_err(|e| anyhow::anyhow!("jwt keys: {e}"))?;
            tracing::info!("loaded configured token signing key");
            Ok(key)
        }
        (None, None) => {
            let key = SigningKey::generate().map_err(|e| anyhow::anyhow!("jwt keygen: {e}"))?;
            tracing::warn!(
                "no JWT key configured; generated an ephemeral one. Every access token will \
                 be invalidated when this process restarts. Set HEARTH_JWT_PRIVATE_KEY_PEM \
                 and HEARTH_JWT_PUBLIC_KEY_PEM for anything but local development."
            );
            Ok(key)
        }
        _ => anyhow::bail!(
            "set both HEARTH_JWT_PRIVATE_KEY_PEM and HEARTH_JWT_PUBLIC_KEY_PEM, or neither"
        ),
    }
}

/// Loads the vault key, or generates an ephemeral one.
///
/// Worse than an ephemeral signing key: an access token merely expires, but a TOTP secret
/// encrypted under a lost key is **unrecoverable**, so already-enrolled accounts must re-enrol.
fn load_vault_key(cfg: &Config) -> anyhow::Result<VaultKey> {
    match &cfg.vault_key_base64 {
        Some(encoded) => {
            let key =
                VaultKey::from_base64(encoded).map_err(|e| anyhow::anyhow!("vault key: {e}"))?;
            tracing::info!("loaded configured vault key");
            Ok(key)
        }
        None => {
            tracing::warn!(
                "no vault key configured; generated an ephemeral one. Any TOTP secret stored \
                 by this process becomes undecryptable after a restart. Set \
                 HEARTH_VAULT_KEY_BASE64 for anything but local development."
            );
            Ok(VaultKey::generate())
        }
    }
}

/// Waits for SIGINT or SIGTERM.
///
/// Graceful shutdown matters more than it looks: in-flight requests are allowed to finish,
/// so a rolling deploy does not turn into a burst of client-visible failures.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("install ctrl-c handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => tracing::info!("received SIGINT"),
        () = terminate => tracing::info!("received SIGTERM"),
    }
}
