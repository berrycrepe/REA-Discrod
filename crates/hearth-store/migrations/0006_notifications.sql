-- Phase 6: notification delivery jobs.
--
-- Everything else Phase 6 needs was already in 0001: `mark`, `pin`, `cursor`, `notify_pref`
-- and `post_mention`, with partial unique indexes already handling the NULL scope_id and
-- NULL target_id (broadcast) cases. Only the delivery queue is new.

-- One row per (post, recipient) that should be delivered.
--
-- The primary key is (post_id, account_id) rather than a generated id, which is what makes
-- enqueueing idempotent: a post whose fan-out is retried after a partial failure inserts
-- ON CONFLICT DO NOTHING and cannot double-send. RECON_SPEC.md §15 Phase 6 asks for
-- "idempotent job consumption"; this makes idempotent *production* the mechanism, because a
-- consumer that is merely idempotent still has to be handed one job per recipient.
CREATE TABLE notify_job (
  post_id         UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  channel_id      UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
  -- Whether this was a mention, kept so a worker can pick a different presentation without
  -- re-deriving the decision (which would need the capability resolver all over again).
  is_mention      BOOLEAN NOT NULL,
  attempts        INTEGER NOT NULL DEFAULT 0,
  -- NULL while queued; set once delivered. Kept rather than deleted so a redelivery attempt
  -- can be refused by the row that already exists.
  delivered_at    TIMESTAMPTZ,
  -- When this becomes eligible. Used for retry backoff.
  run_after       TIMESTAMPTZ NOT NULL DEFAULT now(),
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (post_id, account_id)
);

-- The claim query: oldest eligible undelivered jobs, taken with FOR UPDATE SKIP LOCKED.
-- Partial, so delivered rows stop costing anything to skip over as the table grows.
CREATE INDEX ix_notify_job_queue ON notify_job(run_after, created_at)
    WHERE delivered_at IS NULL;

-- "What is waiting for this account", for a client that reconnects and wants its backlog.
CREATE INDEX ix_notify_job_account ON notify_job(account_id, created_at)
    WHERE delivered_at IS NULL;

-- A post's pins, newest first, and a reverse lookup for "is this post pinned".
CREATE INDEX ix_pin_post ON pin(post_id);
CREATE INDEX ix_pin_channel_created ON pin(channel_id, created_at DESC);

-- Marks grouped per post are already served by ix_mark_post; this serves
-- "which accounts used this emoji", which is a separate endpoint (§10.1).
CREATE INDEX ix_mark_post_emoji ON mark(post_id, emoji);

-- Cursors with something unread, for the badge query. `cursor_pkey` already covers lookup by
-- account; this covers the join back to `channel` by channel_id when a channel is deleted or
-- its seq_head moves.
CREATE INDEX ix_cursor_channel ON cursor(channel_id);

-- Per-field inheritance needs "unset" to be storable.
--
-- RECON_SPEC.md §8.3 declared `level`, `suppress_broadcast` and `suppress_roles` NOT NULL
-- with defaults. That makes the documented resolution semantics -- most specific *set* value
-- wins, per field -- impossible to express: a channel row that sets only `muted_until` stores
-- `suppress_roles = FALSE` and `level = 'mentions'`, which then override a global `TRUE` and
-- a global `'all'`. The inheritance silently collapses to "the narrowest row wins entirely",
-- and the only way to keep a global preference would be to restate it in every narrower row.
--
-- Caught by `the_most_specific_scope_wins_per_field`, which asserted on the resolved value
-- rather than on the write succeeding.
ALTER TABLE notify_pref ALTER COLUMN level DROP NOT NULL;
ALTER TABLE notify_pref ALTER COLUMN suppress_broadcast DROP NOT NULL;
ALTER TABLE notify_pref ALTER COLUMN suppress_roles DROP NOT NULL;

-- Dropping NOT NULL is not enough: the DEFAULT survives it.
--
-- With `DEFAULT FALSE` still in place, any INSERT that omits these columns stores FALSE
-- rather than NULL, so "unset" is only reachable by binding NULL explicitly -- which made the
-- whole per-field inheritance depend on every writer remembering to bind every field. The
-- integration tests could not catch this, because the store does bind all of them; it showed
-- up only when the columns were inserted directly in SQL.
ALTER TABLE notify_pref ALTER COLUMN suppress_broadcast DROP DEFAULT;
ALTER TABLE notify_pref ALTER COLUMN suppress_roles DROP DEFAULT;

-- A row with nothing set shadows nothing but still costs a read; the store deletes such a row
-- instead, and this makes that a rule rather than a convention.
ALTER TABLE notify_pref ADD CONSTRAINT ck_notify_pref_not_empty CHECK (
    level IS NOT NULL
 OR suppress_broadcast IS NOT NULL
 OR suppress_roles IS NOT NULL
 OR muted_until IS NOT NULL
);
