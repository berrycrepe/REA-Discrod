//! The worker binary.
//!
//! # When to run this, and when not to
//!
//! **Only with a shared bus.** The default deployment uses `MemoryBus`, which is in-process
//! (RECON_SPEC.md §9.2: Redis is for fan-out *between* instances, and a single instance has
//! nothing to fan out between). A worker in its own process publishing to its own `MemoryBus`
//! would publish into a void — the gateway holding the subscribers lives in the API process —
//! so every event would be marked published and never delivered to anyone.
//!
//! That is why the API binary runs the same jobs in-process by default, and why this binary
//! refuses to start unless a Redis URL is configured. The failure it prevents is silent: the
//! watermark would advance, the logs would look healthy, and clients would receive nothing.

#![allow(clippy::expect_used)]

use std::sync::Arc;

use anyhow::Context;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let database_url =
        std::env::var("HEARTH_DATABASE_URL").context("HEARTH_DATABASE_URL is required")?;
    let redis_url = std::env::var("HEARTH_REDIS_URL").ok();
    let media_root =
        std::env::var("HEARTH_MEDIA_ROOT").unwrap_or_else(|_| "./data/media".to_owned());

    init_tracing();

    // Refused rather than warned about. See the module docs: without a shared bus this
    // process marks events published and delivers them nowhere, which no log line a
    // started-anyway worker could print would make safe.
    let Some(redis_url) = redis_url else {
        anyhow::bail!(
            "HEARTH_REDIS_URL is required to run the worker as its own process. \
             With the in-process bus, run the API binary instead: it runs the same jobs, \
             where the gateway's subscribers actually are."
        );
    };
    tracing::info!(%redis_url, "worker starting with a shared bus");

    let db = hearth_store::connect(&hearth_store::PoolConfig::new(&database_url))
        .await
        .context("connect to postgres")?;

    let bus = build_bus(&redis_url).await?;
    let ctx = hearth_worker::JobContext {
        db,
        bus,
        clock: Arc::new(hearth_domain::clock::SystemClock),
        blobs: Arc::new(hearth_media::blob::FsBlobStore::new(&media_root)),
        deliverer: Arc::new(hearth_worker::delivery::RecordingDeliverer::new()),
    };

    let mut runtime = hearth_worker::Runtime::new(ctx);
    for job in hearth_worker::jobs::all() {
        runtime = runtime.with(job);
    }

    runtime
        .run_until(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown requested");
        })
        .await;
    Ok(())
}

#[cfg(feature = "redis-bus")]
async fn build_bus(url: &str) -> anyhow::Result<Arc<dyn hearth_bus::Bus>> {
    Ok(Arc::new(
        hearth_bus::RedisBus::connect(url)
            .await
            .context("connect to redis")?,
    ))
}

#[cfg(not(feature = "redis-bus"))]
#[allow(clippy::unused_async)]
async fn build_bus(_url: &str) -> anyhow::Result<Arc<dyn hearth_bus::Bus>> {
    // Built without the feature that makes a shared bus possible. Failing here rather than
    // falling back to `MemoryBus` keeps the guarantee the module docs describe: this process
    // never marks an event published that it could not actually deliver.
    anyhow::bail!(
        "this binary was built without the `redis-bus` feature, so it cannot reach a shared \
         bus. Rebuild with `--features hearth-bus/redis-bus`, or run the API binary, which \
         runs the same jobs in-process."
    )
}

/// Initialises logging here rather than calling `hearth-api`'s copy.
///
/// Depending on `hearth-api` for this would make a dependency cycle, since the API binary
/// runs these jobs in-process — and the cycle would be for four lines of setup. The API owns
/// its own tracing configuration; this owns a plain one.
fn init_tracing() {
    use tracing_subscriber::prelude::*;
    let filter = std::env::var("HEARTH_LOG_FILTER").unwrap_or_else(|_| "info".to_owned());
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(filter))
        .with(tracing_subscriber::fmt::layer())
        .try_init();
}
