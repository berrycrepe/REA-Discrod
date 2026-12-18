//! The jobs themselves. RECON_SPEC.md §9.3, §15 Phases 6 and 8.

use std::sync::Arc;

use hearth_bus::{Envelope, Stream};
use hearth_domain::clock::Clock as _;
use hearth_store::outbox::{self, StreamKind};

use crate::delivery::{Delivered, Notification};
use crate::runtime::{Job, JobContext, JobError, Outcome, Schedule};

/// How many events one publish pass takes. Bounded so a large backlog is drained in steady
/// batches rather than in one query that holds a connection for a long time.
const PUBLISH_BATCH: i64 = 256;
/// How many notifications one drain pass claims.
const NOTIFY_BATCH: i64 = 64;
/// How many pending assets one scan pass takes. Small, because each one reads its bytes back
/// out of storage.
const SCAN_BATCH: i64 = 16;
/// How long a failed notification waits before its next attempt.
const RETRY_BACKOFF_SECONDS: i64 = 60;
/// After this many attempts a notification is dropped rather than retried forever.
///
/// A queue that never empties hides the jobs that *could* succeed, so a permanently failing
/// one has to leave eventually.
const MAX_ATTEMPTS: i32 = 8;

fn to_bus_kind(kind: StreamKind) -> hearth_bus::StreamKind {
    match kind {
        StreamKind::Space => hearth_bus::StreamKind::Space,
        StreamKind::Channel => hearth_bus::StreamKind::Channel,
        StreamKind::Account => hearth_bus::StreamKind::Account,
    }
}

/// Publishes committed events that the bus has not confirmed. RECON_SPEC.md §9.3.
///
/// **This is the job that makes the gateway complete.** The API appends 25 event kinds to the
/// durable log and published exactly one of them, `post.created`, inline. Everything else —
/// `mark.added`, `pin.removed`, `post.deleted`, `role.update`, `member.joined`, and twenty
/// more — reached a connected client only when it reconnected and resumed. With this running,
/// the event log is the publisher of record and every kind is delivered live.
///
/// It also does what §9.3 actually asks for: when the API's inline publish fails after a
/// commit, this republishes it. The two are the same mechanism, because "publish what the bus
/// has not confirmed" covers both "never attempted" and "attempted and failed".
#[derive(Debug, Default)]
pub struct OutboxPublisher;

impl Job for OutboxPublisher {
    fn name(&self) -> &'static str {
        "outbox_publisher"
    }

    fn schedule(&self) -> Schedule {
        // Frequent: this is now the live-delivery path for most event kinds, so the interval
        // is a latency budget rather than a housekeeping interval.
        Schedule::every(250)
    }

    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Outcome, JobError>> + Send + 'a>>
    {
        Box::pin(async move {
            let pending = outbox::unpublished(&ctx.db, PUBLISH_BATCH).await?;
            let saturated = i64::try_from(pending.len()).unwrap_or(i64::MAX) >= PUBLISH_BATCH;
            let mut published = 0usize;

            for event in &pending {
                let envelope = Envelope {
                    stream: Stream {
                        kind: to_bus_kind(event.stream_kind),
                        id: event.stream_id,
                    },
                    seq: event.seq,
                    kind: event.kind.clone(),
                    payload: event.payload.clone(),
                };

                if let Err(err) = ctx.bus.publish(envelope).await {
                    // Stop at the first failure **on this stream** rather than skipping ahead.
                    // The watermark is a single number per stream, so advancing past a gap
                    // would mark the failed event published forever. Leaving the rest for the
                    // next pass costs a little latency and cannot lose an event.
                    tracing::warn!(
                        stream = ?event.stream_kind,
                        seq = event.seq,
                        error = %err,
                        "publish failed; leaving the watermark where it is"
                    );
                    break;
                }

                // Advanced per event rather than per batch. A crash mid-batch then replays
                // only what it had not confirmed; per-batch would replay the whole batch,
                // which at-least-once tolerates but which is needless noise.
                outbox::mark_published(
                    &ctx.db,
                    event.stream_kind,
                    event.stream_id,
                    event.seq,
                    ctx.clock.now(),
                )
                .await?;
                published += 1;
            }

            Ok(Outcome::did(published, saturated && published > 0))
        })
    }
}

/// Drains `notify_job`. RECON_SPEC.md §15 Phase 6.
///
/// Phase 6 built the queue, the idempotent production keyed on `(post_id, account_id)`, and
/// the claim/deliver/defer protocol with `FOR UPDATE SKIP LOCKED`. Nothing drained it, so
/// notifications accumulated and none were delivered. This drains it, into whatever
/// [`crate::delivery::Deliverer`] is configured — which by default records rather than sends,
/// because no transport exists in any phase of §15. See that module.
#[derive(Debug, Default)]
pub struct NotificationDrain;

impl Job for NotificationDrain {
    fn name(&self) -> &'static str {
        "notification_drain"
    }

    fn schedule(&self) -> Schedule {
        Schedule::every(1_000)
    }

    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Outcome, JobError>> + Send + 'a>>
    {
        Box::pin(async move {
            let now = ctx.clock.now();
            let mut tx = ctx
                .db
                .begin()
                .await
                .map_err(hearth_store::StoreError::from)?;
            let claimed = hearth_store::notify::claim(&mut tx, NOTIFY_BATCH, now).await?;
            // Committed before delivery, not after. The claim's whole purpose is to stop a
            // second worker taking the same job, and holding the transaction open across
            // network I/O would both keep a row lock for the duration and mean a crash
            // mid-send silently un-claims work that may already have gone out.
            tx.commit().await.map_err(hearth_store::StoreError::from)?;

            let saturated = i64::try_from(claimed.len()).unwrap_or(i64::MAX) >= NOTIFY_BATCH;
            let mut done = 0usize;

            for job in &claimed {
                let notification = Notification {
                    post_id: job.post_id,
                    account_id: job.account_id,
                    channel_id: job.channel_id,
                    is_mention: job.is_mention,
                    attempts: job.attempts,
                };

                // Checked before the attempt, so a job that has already exhausted its
                // attempts is not sent one more time just to be dropped afterwards.
                if job.attempts >= MAX_ATTEMPTS {
                    tracing::warn!(
                        post_id = %job.post_id,
                        account_id = %job.account_id,
                        attempts = job.attempts,
                        "notification dropped after too many attempts"
                    );
                    hearth_store::notify::mark_delivered(&ctx.db, job.post_id, job.account_id, now)
                        .await?;
                    continue;
                }

                match ctx.deliverer.deliver(&notification).await {
                    Delivered::Sent => {
                        hearth_store::notify::mark_delivered(
                            &ctx.db,
                            job.post_id,
                            job.account_id,
                            now,
                        )
                        .await?;
                        done += 1;
                    }
                    Delivered::Retry(reason) => {
                        tracing::debug!(
                            post_id = %job.post_id,
                            attempts = job.attempts,
                            reason,
                            "notification deferred"
                        );
                        hearth_store::notify::defer(
                            &ctx.db,
                            job.post_id,
                            job.account_id,
                            now + chrono::Duration::seconds(RETRY_BACKOFF_SECONDS),
                        )
                        .await?;
                    }
                    Delivered::Drop(reason) => {
                        tracing::info!(
                            post_id = %job.post_id,
                            reason,
                            "notification dropped as undeliverable"
                        );
                        hearth_store::notify::mark_delivered(
                            &ctx.db,
                            job.post_id,
                            job.account_id,
                            now,
                        )
                        .await?;
                    }
                }
            }

            Ok(Outcome::did(done, saturated))
        })
    }
}

/// Moves assets out of `pending`. RECON_SPEC.md §15 Phase 8.
///
/// Phase 8 scans inline on upload, so an asset normally reaches `clean` or `rejected` before
/// the request returns. This covers the case where it did not — a crash between the row
/// insert and the state transition, or bytes written by a path that did not scan them — and
/// it matters because an attachment is **invisible** until its asset is clean, so a stranded
/// `pending` asset is a file its uploader can see no reason for.
///
/// The scan is the same function the upload path uses, reading the bytes back out of storage
/// rather than trusting the row: that is the only way to detect a disagreement between what
/// was validated and what was stored.
#[derive(Debug, Default)]
pub struct AssetScanner;

impl Job for AssetScanner {
    fn name(&self) -> &'static str {
        "asset_scanner"
    }

    fn schedule(&self) -> Schedule {
        Schedule::every(5_000)
    }

    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Outcome, JobError>> + Send + 'a>>
    {
        Box::pin(async move {
            let pending = hearth_store::asset::pending_assets(&ctx.db, SCAN_BATCH).await?;
            let saturated = i64::try_from(pending.len()).unwrap_or(i64::MAX) >= SCAN_BATCH;
            let mut scanned = 0usize;

            for asset in &pending {
                let bytes = match ctx.blobs.get(&asset.storage_key).await {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        // A pending asset whose bytes are missing is the failure mode the
                        // write-blob-before-row ordering was chosen to make impossible, so
                        // this is worth a warning rather than a silent rejection. Left
                        // pending: rejecting it would require inventing a reason to show the
                        // uploader for what is a server-side fault.
                        tracing::warn!(
                            asset_id = %asset.id,
                            error = %err,
                            "pending asset has no stored bytes; leaving it pending"
                        );
                        continue;
                    }
                };

                let verdict = hearth_media::scan::scan(&bytes, &asset.content_type, &asset.sha256);
                let (state, detail) = match &verdict {
                    hearth_media::scan::Verdict::Clean => {
                        (hearth_store::asset::ScanState::Clean, None)
                    }
                    hearth_media::scan::Verdict::Rejected(reason) => (
                        hearth_store::asset::ScanState::Rejected,
                        Some(reason.as_str()),
                    ),
                };
                hearth_store::asset::set_scan_state(&ctx.db, asset.id, state, detail).await?;
                scanned += 1;
            }

            Ok(Outcome::did(scanned, saturated))
        })
    }
}

/// The standard set of jobs.
#[must_use]
pub fn all() -> Vec<Arc<dyn Job>> {
    vec![
        Arc::new(OutboxPublisher),
        Arc::new(NotificationDrain),
        Arc::new(AssetScanner),
    ]
}
