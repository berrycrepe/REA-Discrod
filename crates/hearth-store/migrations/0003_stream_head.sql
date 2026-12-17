-- Per-stream event sequence counters. RECON_SPEC.md §8.2, §9.
--
-- `event` has PRIMARY KEY (stream_kind, stream_id, seq), but nothing in 0001 allocates that
-- seq. Deriving it as `SELECT max(seq) + 1` would be wrong under concurrency: two
-- transactions read the same max and one fails on the primary key, turning an ordinary
-- concurrent post into a user-visible error.
--
-- This table holds one row per stream and allocates with
-- `UPDATE ... SET head = head + 1 RETURNING head`, which takes a row lock for the rest of the
-- transaction. Writers to the same stream serialize; writers to different streams do not.
--
-- Separate from `channel.seq_head` on purpose. That counter numbers *posts*, and is what
-- clients paginate and resume on, so it must stay dense and gapless over posts alone. The
-- event stream also carries edits, deletions, and channel changes; sharing one counter would
-- make post `seq` jump unpredictably.
CREATE TABLE stream_head (
    stream_kind stream_kind NOT NULL,
    stream_id   UUID        NOT NULL,
    head        BIGINT      NOT NULL DEFAULT 0 CHECK (head >= 0),
    PRIMARY KEY (stream_kind, stream_id)
);
