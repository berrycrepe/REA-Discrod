//! The job runner. RECON_SPEC.md §9.3.
//!
//! Deliberately small: a timer, a loop, and a shutdown signal. There is no job *queue* here
//! and no distributed lock, because every job is written to be safe under concurrent
//! execution — see the crate docs. A scheduler that guaranteed single execution would be a
//! much larger thing to get right, and would still be the wrong place to rely on for
//! correctness.

use std::sync::Arc;
use std::time::Duration;

use hearth_bus::Bus;
use hearth_domain::clock::Clock;
use sqlx::PgPool;

/// What a job needs to do its work.
#[derive(Clone)]
pub struct JobContext {
    pub db: PgPool,
    pub bus: Arc<dyn Bus>,
    pub clock: Arc<dyn Clock>,
    pub blobs: Arc<dyn hearth_media::blob::BlobStore>,
    pub deliverer: Arc<dyn crate::delivery::Deliverer>,
}

impl std::fmt::Debug for JobContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobContext").finish_non_exhaustive()
    }
}

/// What one pass of a job did.
///
/// The count matters to the runner, not only to a log: a pass that did a full batch of work
/// probably has more waiting, so the runner comes straight back rather than sleeping through
/// a backlog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub handled: usize,
    /// Whether the batch came back full, meaning there is likely more to do now.
    pub saturated: bool,
}

impl Outcome {
    #[must_use]
    pub const fn idle() -> Self {
        Self {
            handled: 0,
            saturated: false,
        }
    }

    #[must_use]
    pub const fn did(handled: usize, saturated: bool) -> Self {
        Self { handled, saturated }
    }
}

/// How often a job runs.
#[derive(Debug, Clone, Copy)]
pub struct Schedule {
    /// Wait between passes that found nothing.
    pub idle: Duration,
    /// Wait between passes that filled their batch. Short, so a backlog drains at a rate set
    /// by the work rather than by the timer.
    pub busy: Duration,
}

impl Schedule {
    #[must_use]
    pub const fn every(idle_ms: u64) -> Self {
        Self {
            idle: Duration::from_millis(idle_ms),
            busy: Duration::from_millis(50),
        }
    }
}

/// One unit of recurring background work.
pub trait Job: Send + Sync {
    /// Stable identifier, used in logs and metric labels.
    fn name(&self) -> &'static str;

    fn schedule(&self) -> Schedule;

    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Outcome, JobError>> + Send + 'a>>;
}

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("store: {0}")]
    Store(#[from] hearth_store::StoreError),
    #[error("{0}")]
    Other(String),
}

/// Runs jobs until shutdown.
///
/// `Debug` is hand-written rather than derived: `Vec<Arc<dyn Job>>` cannot derive it, and the
/// useful thing to print is which jobs are registered, not their addresses.
pub struct Runtime {
    ctx: JobContext,
    jobs: Vec<Arc<dyn Job>>,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime")
            .field(
                "jobs",
                &self.jobs.iter().map(|j| j.name()).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Runtime {
    #[must_use]
    pub fn new(ctx: JobContext) -> Self {
        Self {
            ctx,
            jobs: Vec::new(),
        }
    }

    #[must_use]
    pub fn with(mut self, job: Arc<dyn Job>) -> Self {
        self.jobs.push(job);
        self
    }

    /// Runs every job on its own task until `shutdown` resolves.
    ///
    /// Each job gets a task rather than sharing one loop, so a slow job cannot starve the
    /// others — the notification drain doing network I/O must not hold up event publishing.
    pub async fn run_until(self, shutdown: impl std::future::Future<Output = ()> + Send + 'static) {
        let token = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&token);
        tokio::spawn(async move {
            shutdown.await;
            signal.notify_waiters();
        });

        let mut handles = Vec::new();
        for job in self.jobs {
            let ctx = self.ctx.clone();
            let token = Arc::clone(&token);
            handles.push(tokio::spawn(async move {
                run_one(job.as_ref(), &ctx, token.as_ref()).await;
            }));
        }
        for handle in handles {
            // A panicking job must not take the rest down with it; it is already logged by
            // the task itself, and the others keep running.
            let _ = handle.await;
        }
    }

    /// Runs every job exactly once, in order. For tests and for a one-shot invocation.
    ///
    /// # Errors
    /// The first job error, with the job's name.
    pub async fn run_once(&self) -> Result<Vec<(&'static str, Outcome)>, (&'static str, JobError)> {
        let mut out = Vec::new();
        for job in &self.jobs {
            let outcome = job.run(&self.ctx).await.map_err(|e| (job.name(), e))?;
            out.push((job.name(), outcome));
        }
        Ok(out)
    }
}

async fn run_one(job: &dyn Job, ctx: &JobContext, shutdown: &tokio::sync::Notify) {
    let schedule = job.schedule();
    loop {
        let wait = match job.run(ctx).await {
            Ok(outcome) => {
                if outcome.handled > 0 {
                    metrics::counter!("hearth_worker_handled", "job" => job.name())
                        .increment(outcome.handled as u64);
                    tracing::debug!(job = job.name(), handled = outcome.handled, "job pass");
                }
                if outcome.saturated {
                    schedule.busy
                } else {
                    schedule.idle
                }
            }
            Err(err) => {
                metrics::counter!("hearth_worker_errors", "job" => job.name()).increment(1);
                // Logged and retried on the next tick rather than escalated. Every job here is
                // idempotent, so the cost of a retry is bounded, and a worker that exits on a
                // transient database error is worse than one that keeps trying.
                tracing::warn!(job = job.name(), error = %err, "job failed");
                schedule.idle
            }
        };

        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = shutdown.notified() => {
                tracing::info!(job = job.name(), "job stopping");
                return;
            }
        }
    }
}
