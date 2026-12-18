-- The outbox publisher's watermark. RECON_SPEC.md §9.3.
--
-- §9.3 says a worker "sweeps recent committed events and republishes" when a publish fails.
-- Doing that by time window alone means republishing every recent event on every tick; this
-- records how far each stream has actually been published instead.
--
-- Why a watermark is sound here, and would not be for a naive outbox: `outbox::append` takes
-- the stream's next `seq` from `stream_head` with `INSERT ... ON CONFLICT DO UPDATE
-- ... RETURNING`, which holds a row lock on that counter for the remainder of the
-- transaction. Two appends to one stream therefore serialize, so within a stream **seq order
-- is commit order** and there is no window in which seq 6 is visible while seq 5 is still
-- uncommitted. A single number per stream can mean "everything at or below this is
-- published", which would be false if lower sequences could appear late.
CREATE TABLE outbox_cursor (
    stream_kind   stream_kind NOT NULL,
    stream_id     UUID NOT NULL,
    published_seq BIGINT NOT NULL CHECK (published_seq >= 0),
    updated_at    TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (stream_kind, stream_id)
);

-- Finding streams with unpublished events. `stream_head` is small — one row per stream — so
-- the sweep drives from it rather than scanning the partitioned event log.
CREATE INDEX ix_outbox_cursor_behind ON outbox_cursor(updated_at);
