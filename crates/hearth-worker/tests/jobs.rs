//! Worker jobs against a real database. RECON_SPEC.md §9.3, §15 Phases 6 and 8.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use hearth_domain::clock::Clock as _;
use hearth_domain::ids::{AccountId, ChannelId, SpaceId};
use hearth_store::outbox::StreamKind;
use hearth_worker::delivery::{Delivered, Deliverer, Notification, RecordingDeliverer};
use hearth_worker::{jobs, Job as _, JobContext, Runtime};

/// Skips when no test database is configured, matching the other suites.
macro_rules! ctx_or_skip {
    () => {
        match setup().await {
            Some(ctx) => ctx,
            None => {
                eprintln!("HEARTH_TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

async fn setup() -> Option<JobContext> {
    let url = std::env::var("HEARTH_TEST_DATABASE_URL").ok()?;
    let db = hearth_store::connect(&hearth_store::PoolConfig::new(&url))
        .await
        .expect("connect");
    hearth_store::migrate(&db).await.expect("migrate");
    Some(JobContext {
        db,
        bus: Arc::new(hearth_bus::MemoryBus::new()),
        clock: Arc::new(hearth_testkit::FakeClock::new()),
        blobs: Arc::new(hearth_media::blob::MemoryBlobStore::new()),
        deliverer: Arc::new(RecordingDeliverer::new()),
    })
}

/// Appends an event the way a handler would: inside a transaction, through the outbox.
async fn append(ctx: &JobContext, stream: uuid::Uuid, kind: &str) -> i64 {
    let mut tx = ctx.db.begin().await.expect("begin");
    let appended = hearth_store::outbox::append(
        &mut tx,
        StreamKind::Channel,
        stream,
        kind,
        serde_json::json!({ "marker": kind }),
        ctx.clock.now(),
    )
    .await
    .expect("append");
    tx.commit().await.expect("commit");
    appended.seq
}

/// Serializes every test that runs a job.
///
/// **Each job is a global sweep**, by design — the publisher takes every stream behind its
/// watermark, the drain claims from one queue across all accounts, and the scanner takes every
/// pending asset. That is what makes them safe to run in several worker processes, and it is
/// also what makes them impossible to test in parallel against a shared database: a drain
/// with a working deliverer in one test claims and delivers the job a *deferring* test is
/// trying to assert about, and a publisher with a working bus drains the streams a *failing*
/// bus test needs left alone.
///
/// This cost one real failure before it was added, and only on a freshly created database —
/// with rows left by an earlier run the orderings happened to work out. Serializing is the
/// honest fix; scoping the jobs to one stream or account to suit the tests would change
/// production behaviour to make a test convenient.
static SWEEP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ------------------------------------------------------------ outbox publisher
//
// These assert on **this stream's watermark**, not on the job's `handled` count: the sweep is
// global, so a count also sees other tests' events. The watermark is the stronger assertion
// in any case — it says exactly how far *this* stream got.

#[tokio::test]
async fn every_event_kind_is_published_not_only_post_created() {
    let _sweep = SWEEP.lock().await;
    // The gap this job exists to close. The API appends 25 event kinds and published exactly
    // one of them inline, so a connected client learned about a reaction, a pin, a deletion
    // or a role change only when it reconnected and resumed.
    let ctx = ctx_or_skip!();
    let stream = uuid::Uuid::new_v4();

    let kinds = [
        "post.created",
        "mark.added",
        "pin.removed",
        "post.deleted",
        "role.update",
        "member.joined",
    ];
    for kind in kinds {
        append(&ctx, stream, kind).await;
    }

    let mut sub = ctx
        .bus
        .subscribe(&[hearth_bus::Stream {
            kind: hearth_bus::StreamKind::Channel,
            id: stream,
        }])
        .await
        .expect("subscribe");

    jobs::OutboxPublisher.run(&ctx).await.expect("publish");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        kinds.len() as i64,
    );

    let mut seen = Vec::new();
    for _ in 0..kinds.len() {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), sub.next())
            .await
            .expect("no timeout")
            .expect("event");
        seen.push(envelope.kind);
    }
    assert_eq!(
        seen, kinds,
        "every appended kind must be delivered, in order"
    );
}

#[tokio::test]
async fn a_published_event_is_not_published_again() {
    let _sweep = SWEEP.lock().await;
    let ctx = ctx_or_skip!();
    let stream = uuid::Uuid::new_v4();
    append(&ctx, stream, "post.created").await;

    jobs::OutboxPublisher.run(&ctx).await.expect("first");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        1
    );

    // The watermark is what makes a second pass a no-op; without it the sweep would
    // republish the whole recent window on every tick. Checked by subscribing *after* the
    // first pass and asserting nothing arrives — a count could not distinguish "republished
    // mine" from "published someone else's".
    let mut sub = ctx
        .bus
        .subscribe(&[hearth_bus::Stream {
            kind: hearth_bus::StreamKind::Channel,
            id: stream,
        }])
        .await
        .expect("subscribe");
    jobs::OutboxPublisher.run(&ctx).await.expect("second");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), sub.next())
            .await
            .is_err(),
        "an already-published event was published again"
    );

    // A new event after the watermark is picked up.
    append(&ctx, stream, "post.edited").await;
    jobs::OutboxPublisher.run(&ctx).await.expect("third");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        2
    );
}

#[tokio::test]
async fn a_failed_publish_leaves_the_watermark_and_does_not_skip_the_event() {
    let _sweep = SWEEP.lock().await;
    // The property the whole design rests on. The watermark is one number per stream, so
    // advancing past a failure would mark the failed event published forever.
    let ctx = ctx_or_skip!();
    let stream = uuid::Uuid::new_v4();
    for kind in ["post.created", "mark.added", "pin.added"] {
        append(&ctx, stream, kind).await;
    }

    // A bus that refuses everything.
    let failing = JobContext {
        bus: Arc::new(FailingBus),
        ..ctx.clone()
    };
    jobs::OutboxPublisher
        .run(&failing)
        .await
        .expect("job itself must not error");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        0,
        "the watermark moved despite every publish failing"
    );

    // With a working bus, all three are still there to publish.
    jobs::OutboxPublisher.run(&ctx).await.expect("retry");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        3
    );
}

#[tokio::test]
async fn a_failure_partway_through_a_stream_publishes_the_prefix_and_stops() {
    let _sweep = SWEEP.lock().await;
    // Stopping at the first failure *on a stream* rather than skipping ahead is what keeps
    // the watermark meaningful. Here the bus accepts seq 1 and refuses everything after.
    let ctx = ctx_or_skip!();
    let stream = uuid::Uuid::new_v4();
    for kind in ["post.created", "mark.added", "pin.added"] {
        append(&ctx, stream, kind).await;
    }

    let flaky = JobContext {
        bus: Arc::new(AcceptUpTo(1)),
        ..ctx.clone()
    };
    jobs::OutboxPublisher.run(&flaky).await.expect("job");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        1,
        "the watermark must sit exactly at the last success"
    );

    // The two that failed are retried, and nothing is lost or duplicated past the watermark.
    jobs::OutboxPublisher.run(&ctx).await.expect("retry");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        3
    );
}

#[tokio::test]
async fn streams_are_published_independently() {
    let _sweep = SWEEP.lock().await;
    // One stuck stream must not hold up another: §13.1 sequences per stream and makes no
    // cross-stream promise.
    let ctx = ctx_or_skip!();
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    append(&ctx, a, "post.created").await;
    append(&ctx, b, "post.created").await;

    jobs::OutboxPublisher.run(&ctx).await.expect("publish");
    for stream in [a, b] {
        assert_eq!(
            hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
                .await
                .expect("seq"),
            1
        );
    }
}

#[tokio::test]
async fn an_inline_publish_stops_the_worker_republishing_it() {
    // The hot path (creating a post) publishes inline and then advances the watermark, so the
    // worker must not send the same event again. Without this the gateway would deliver every
    // post twice.
    let ctx = ctx_or_skip!();
    let _sweep = SWEEP.lock().await;
    let stream = uuid::Uuid::new_v4();
    let seq = append(&ctx, stream, "post.created").await;
    assert_eq!(seq, 1);

    // Stands in for the handler: publish, then record it.
    assert!(
        hearth_store::outbox::mark_published_inline(
            &ctx.db,
            StreamKind::Channel,
            stream,
            seq,
            ctx.clock.now(),
        )
        .await
        .expect("advance"),
        "the first event of a stream must be recordable"
    );

    let mut sub = ctx
        .bus
        .subscribe(&[hearth_bus::Stream {
            kind: hearth_bus::StreamKind::Channel,
            id: stream,
        }])
        .await
        .expect("subscribe");
    jobs::OutboxPublisher.run(&ctx).await.expect("publish");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), sub.next())
            .await
            .is_err(),
        "the worker republished an event the handler had already published"
    );
}

#[tokio::test]
async fn an_out_of_order_inline_publish_does_not_move_the_watermark() {
    // The failure this guard exists to prevent. Two concurrent posts in one channel can
    // finish their publishes in either order; if a later seq recorded itself while an earlier
    // one had not been published, the earlier one would be marked delivered forever and lost.
    //
    // The watermark is established at 1 first **on purpose**: with no cursor row at all, a
    // correct contiguity check and a broken one both refuse, so a test starting from an empty
    // cursor cannot tell them apart. This one skips a seq over an existing row.
    let ctx = ctx_or_skip!();
    let _sweep = SWEEP.lock().await;
    let stream = uuid::Uuid::new_v4();
    for _ in 0..3 {
        append(&ctx, stream, "post.created").await;
    }
    let now = ctx.clock.now();

    assert!(hearth_store::outbox::mark_published_inline(
        &ctx.db,
        StreamKind::Channel,
        stream,
        1,
        now
    )
    .await
    .expect("advance"));

    // seq 3 while the watermark sits at 1: seq 2 has not been published.
    assert!(
        !hearth_store::outbox::mark_published_inline(&ctx.db, StreamKind::Channel, stream, 3, now)
            .await
            .expect("advance"),
        "seq 3 advanced the watermark while seq 2 was still unpublished"
    );
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        1,
        "the watermark skipped an unpublished event"
    );

    // Both remaining events are still the worker's to publish.
    jobs::OutboxPublisher.run(&ctx).await.expect("publish");
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        3
    );
}

#[tokio::test]
async fn a_watermark_is_never_created_above_the_first_event() {
    // With no cursor row, only seq 1 may create one: inserting at a higher seq would declare
    // everything below it published without anything having published it.
    let ctx = ctx_or_skip!();
    let _sweep = SWEEP.lock().await;
    let stream = uuid::Uuid::new_v4();
    for _ in 0..2 {
        append(&ctx, stream, "post.created").await;
    }
    assert!(
        !hearth_store::outbox::mark_published_inline(
            &ctx.db,
            StreamKind::Channel,
            stream,
            2,
            ctx.clock.now()
        )
        .await
        .expect("advance"),
        "a watermark was created at seq 2, stranding seq 1"
    );
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        0
    );
}

#[tokio::test]
async fn inline_recording_is_contiguous_and_never_rewinds() {
    let ctx = ctx_or_skip!();
    let _sweep = SWEEP.lock().await;
    let stream = uuid::Uuid::new_v4();
    for _ in 0..3 {
        append(&ctx, stream, "post.created").await;
    }
    let now = ctx.clock.now();

    for seq in 1..=3 {
        assert!(
            hearth_store::outbox::mark_published_inline(
                &ctx.db,
                StreamKind::Channel,
                stream,
                seq,
                now
            )
            .await
            .expect("advance"),
            "seq {seq} should advance a watermark sitting at {}",
            seq - 1
        );
    }

    // A retry of an already-recorded seq is refused rather than rewinding the watermark.
    assert!(!hearth_store::outbox::mark_published_inline(
        &ctx.db,
        StreamKind::Channel,
        stream,
        2,
        now
    )
    .await
    .expect("advance"));
    assert_eq!(
        hearth_store::outbox::published_seq(&ctx.db, StreamKind::Channel, stream)
            .await
            .expect("seq"),
        3,
        "a replayed inline publish rewound the watermark"
    );
}

// ------------------------------------------------------------ notification drain

#[tokio::test]
async fn the_notification_queue_is_drained() {
    let _sweep = SWEEP.lock().await;
    // Phase 6 built the queue and nothing emptied it.
    let ctx = ctx_or_skip!();
    let (post_id, account_id, channel_id) = seed_notification(&ctx).await;

    let pending = hearth_store::notify::pending_for(&ctx.db, account_id, 100)
        .await
        .expect("pending");
    assert!(
        !pending.is_empty(),
        "the fixture should have enqueued a job"
    );

    let recorder = Arc::new(RecordingDeliverer::new());
    let drained = JobContext {
        deliverer: Arc::clone(&recorder) as Arc<dyn Deliverer>,
        ..ctx.clone()
    };
    let outcome = jobs::NotificationDrain.run(&drained).await.expect("drain");
    assert!(outcome.handled >= 1, "nothing was drained");
    assert!(recorder.count() >= 1, "the deliverer was never called");

    assert!(
        hearth_store::notify::pending_for(&ctx.db, account_id, 100)
            .await
            .expect("pending")
            .is_empty(),
        "the job was not marked delivered"
    );
    let _ = (post_id, channel_id);
}

#[tokio::test]
async fn a_notification_that_cannot_be_sent_is_retried_not_lost() {
    let _sweep = SWEEP.lock().await;
    let ctx = ctx_or_skip!();
    let (_, account_id, _) = seed_notification(&ctx).await;

    let deferring = JobContext {
        deliverer: Arc::new(AlwaysRetry),
        ..ctx.clone()
    };
    let outcome = jobs::NotificationDrain
        .run(&deferring)
        .await
        .expect("drain");
    assert_eq!(outcome.handled, 0, "a deferral must not count as handled");

    // Still queued, for a later attempt.
    assert!(
        !hearth_store::notify::pending_for(&ctx.db, account_id, 100)
            .await
            .expect("pending")
            .is_empty(),
        "a deferred notification was dropped"
    );
}

#[tokio::test]
async fn an_undeliverable_notification_leaves_the_queue() {
    let _sweep = SWEEP.lock().await;
    // A queue that never empties hides the jobs that could succeed.
    let ctx = ctx_or_skip!();
    let (_, account_id, _) = seed_notification(&ctx).await;

    let dropping = JobContext {
        deliverer: Arc::new(AlwaysDrop),
        ..ctx.clone()
    };
    jobs::NotificationDrain.run(&dropping).await.expect("drain");
    assert!(
        hearth_store::notify::pending_for(&ctx.db, account_id, 100)
            .await
            .expect("pending")
            .is_empty(),
        "an undeliverable notification stayed queued forever"
    );
}

// ------------------------------------------------------------ asset scanner

#[tokio::test]
async fn a_stranded_pending_asset_is_scanned_and_becomes_clean() {
    let _sweep = SWEEP.lock().await;
    // An attachment is invisible until its asset is clean, so a stranded `pending` asset is
    // a file its uploader can see no reason for.
    let ctx = ctx_or_skip!();
    let account = seed_account(&ctx).await;

    let bytes = png();
    let id = hearth_domain::ids::AssetId::new();
    let key = hearth_media::blob::key_for(*id.as_uuid());
    let written = ctx.blobs.put(&key, &bytes).await.expect("put");
    hearth_store::asset::create_asset(
        &ctx.db,
        &hearth_store::asset::NewAsset {
            id,
            storage_key: key,
            content_type: "image/png".to_owned(),
            byte_size: written.byte_size,
            sha256: written.sha256.to_vec(),
            uploader_id: account,
            width: Some(8),
            height: Some(8),
        },
    )
    .await
    .expect("create");

    let outcome = jobs::AssetScanner.run(&ctx).await.expect("scan");
    assert!(outcome.handled >= 1);
    let row = hearth_store::asset::find_asset(&ctx.db, id)
        .await
        .expect("find")
        .expect("row");
    assert_eq!(row.scan_state, hearth_store::asset::ScanState::Clean);
    assert!(row.scan_detail.is_none());
}

#[tokio::test]
async fn a_pending_asset_whose_bytes_changed_is_rejected_with_a_reason() {
    let _sweep = SWEEP.lock().await;
    // The scan reads from storage rather than trusting the row, which is the only way a
    // disagreement between what was validated and what was written can be found.
    let ctx = ctx_or_skip!();
    let account = seed_account(&ctx).await;

    let id = hearth_domain::ids::AssetId::new();
    let key = hearth_media::blob::key_for(*id.as_uuid());
    // Stored bytes are a PDF; the row will claim a PNG with the PNG's digest.
    ctx.blobs
        .put(&key, b"%PDF-1.7\n%....\n")
        .await
        .expect("put");
    let mut digest = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut digest, png());
    let claimed: [u8; 32] = sha2::Digest::finalize(digest).into();

    hearth_store::asset::create_asset(
        &ctx.db,
        &hearth_store::asset::NewAsset {
            id,
            storage_key: key,
            content_type: "image/png".to_owned(),
            byte_size: 15,
            sha256: claimed.to_vec(),
            uploader_id: account,
            width: None,
            height: None,
        },
    )
    .await
    .expect("create");

    jobs::AssetScanner.run(&ctx).await.expect("scan");
    let row = hearth_store::asset::find_asset(&ctx.db, id)
        .await
        .expect("find")
        .expect("row");
    assert_eq!(row.scan_state, hearth_store::asset::ScanState::Rejected);
    // The schema requires a rejection to carry a reason.
    assert!(row.scan_detail.is_some(), "{row:?}");
}

#[tokio::test]
async fn a_pending_asset_with_no_stored_bytes_is_left_pending_not_rejected() {
    let _sweep = SWEEP.lock().await;
    // Missing bytes are a server-side fault, and rejecting would mean inventing a reason to
    // show the uploader for something they did not do.
    let ctx = ctx_or_skip!();
    let account = seed_account(&ctx).await;
    let id = hearth_domain::ids::AssetId::new();

    hearth_store::asset::create_asset(
        &ctx.db,
        &hearth_store::asset::NewAsset {
            id,
            storage_key: hearth_media::blob::key_for(*id.as_uuid()),
            content_type: "image/png".to_owned(),
            byte_size: 1,
            sha256: vec![0u8; 32],
            uploader_id: account,
            width: None,
            height: None,
        },
    )
    .await
    .expect("create");

    jobs::AssetScanner.run(&ctx).await.expect("scan");
    let row = hearth_store::asset::find_asset(&ctx.db, id)
        .await
        .expect("find")
        .expect("row");
    assert_eq!(row.scan_state, hearth_store::asset::ScanState::Pending);
}

// ------------------------------------------------------------ runtime

#[tokio::test]
async fn the_runtime_runs_every_job_and_stops_when_told() {
    let _sweep = SWEEP.lock().await;
    let ctx = ctx_or_skip!();
    let mut runtime = Runtime::new(ctx);
    for job in jobs::all() {
        runtime = runtime.with(job);
    }
    let names: Vec<&str> = runtime
        .run_once()
        .await
        .expect("all jobs")
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        names,
        ["outbox_publisher", "notification_drain", "asset_scanner"]
    );

    // And it shuts down promptly rather than waiting out a job's idle interval.
    let ctx2 = setup().await.expect("ctx");
    let mut runtime = Runtime::new(ctx2);
    for job in jobs::all() {
        runtime = runtime.with(job);
    }
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        runtime
            .run_until(async move {
                let _ = stopped.await;
            })
            .await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let _ = stop.send(());
    tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("the runtime did not stop")
        .expect("task");
}

// ------------------------------------------------------------ doubles and fixtures

fn png() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&8u32.to_be_bytes());
    v.extend_from_slice(&8u32.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0]);
    v
}

async fn seed_account(ctx: &JobContext) -> AccountId {
    let id = AccountId::new();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO account (id, handle, email, password_hash, created_at)
         VALUES ($1, $2, $3, 'x', $4)",
    )
    .bind(id.as_uuid())
    .bind(format!("w{}", &suffix[..12]))
    .bind(format!("w{}@example.test", &suffix[..12]))
    .bind(ctx.clock.now())
    .execute(&ctx.db)
    .await
    .expect("account");
    id
}

/// Creates a space, room, post and one queued notification, by the shortest honest route.
async fn seed_notification(ctx: &JobContext) -> (hearth_domain::ids::PostId, AccountId, ChannelId) {
    let now = ctx.clock.now();
    let owner = seed_account(ctx).await;
    let recipient = seed_account(ctx).await;
    let space = SpaceId::new();
    sqlx::query("INSERT INTO space (id, name, owner_id, created_at) VALUES ($1, $2, $3, $4)")
        .bind(space.as_uuid())
        .bind("Worker Space")
        .bind(owner.as_uuid())
        .bind(now)
        .execute(&ctx.db)
        .await
        .expect("space");

    let channel = ChannelId::new();
    sqlx::query(
        "INSERT INTO channel (id, space_id, kind, name, created_at)
         VALUES ($1, $2, 'room', 'general', $3)",
    )
    .bind(channel.as_uuid())
    .bind(space.as_uuid())
    .bind(now)
    .execute(&ctx.db)
    .await
    .expect("channel");

    let post = hearth_domain::ids::PostId::new();
    sqlx::query(
        "INSERT INTO post (id, channel_id, author_id, seq, kind, body, created_at)
         VALUES ($1, $2, $3, 1, 'user', 'hello', $4)",
    )
    .bind(post.as_uuid())
    .bind(channel.as_uuid())
    .bind(owner.as_uuid())
    .bind(now)
    .execute(&ctx.db)
    .await
    .expect("post");

    hearth_store::notify::enqueue(&ctx.db, post, recipient, channel, true, now)
        .await
        .expect("enqueue");
    (post, recipient, channel)
}

#[derive(Debug)]
struct FailingBus;

#[async_trait::async_trait]
impl hearth_bus::Bus for FailingBus {
    async fn publish(&self, _envelope: hearth_bus::Envelope) -> Result<(), hearth_bus::BusError> {
        Err(hearth_bus::BusError::Transport("down".to_owned()))
    }
    async fn subscribe(
        &self,
        _streams: &[hearth_bus::Stream],
    ) -> Result<Box<dyn hearth_bus::Subscription>, hearth_bus::BusError> {
        Err(hearth_bus::BusError::Transport("down".to_owned()))
    }
}

/// Accepts sequence numbers up to a limit, then fails. Models a bus that breaks partway.
#[derive(Debug)]
struct AcceptUpTo(i64);

#[async_trait::async_trait]
impl hearth_bus::Bus for AcceptUpTo {
    async fn publish(&self, envelope: hearth_bus::Envelope) -> Result<(), hearth_bus::BusError> {
        if envelope.seq <= self.0 {
            Ok(())
        } else {
            Err(hearth_bus::BusError::Transport("down".to_owned()))
        }
    }
    async fn subscribe(
        &self,
        _streams: &[hearth_bus::Stream],
    ) -> Result<Box<dyn hearth_bus::Subscription>, hearth_bus::BusError> {
        Err(hearth_bus::BusError::Transport("down".to_owned()))
    }
}

#[derive(Debug)]
struct AlwaysRetry;

impl Deliverer for AlwaysRetry {
    fn deliver<'a>(
        &'a self,
        _n: &'a Notification,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Delivered> + Send + 'a>> {
        Box::pin(async { Delivered::Retry("transport down".to_owned()) })
    }
}

#[derive(Debug)]
struct AlwaysDrop;

impl Deliverer for AlwaysDrop {
    fn deliver<'a>(
        &'a self,
        _n: &'a Notification,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Delivered> + Send + 'a>> {
        Box::pin(async { Delivered::Drop("no address".to_owned()) })
    }
}
