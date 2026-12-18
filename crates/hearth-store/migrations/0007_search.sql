-- Phase 7: search. RECON_SPEC.md §15 Phase 7, §12.6 rule 3.
--
-- The `tsv` column and its GIN index already exist from 0001, using the **`simple`** text
-- search configuration. That is a deliberate choice with a visible consequence: `simple` does
-- no stemming, so searching "run" does not match "running". The alternative, picking a
-- language configuration such as `english`, would stem correctly for one language and wrongly
-- for every other — and Hearth has no per-space language setting to choose from. Being
-- uniformly literal is easier to explain than being right in English and odd elsewhere.
-- Revisiting this means a per-space config and a reindex, which is why it is written down.

-- `?has=link`, as a stored generated column so the predicate is indexable.
--
-- A plain `body ~* 'https?://'` in the WHERE clause cannot use an index and would force a scan
-- of every post the actor can see on a filtered search. The regex is deliberately crude: it
-- asks whether the body contains something shaped like a URL, not whether that URL resolves,
-- and it is checked at write time once rather than per query.
ALTER TABLE post
    ADD COLUMN has_link BOOLEAN
    GENERATED ALWAYS AS (body ~* 'https?://') STORED;

-- Partial: only posts that have one are ever selected by `?has=link`, so the index holds the
-- minority rather than a boolean for every post ever written.
CREATE INDEX ix_post_has_link ON post(channel_id, created_at DESC)
    WHERE has_link AND deleted_at IS NULL;

-- `?has=attachment` is an EXISTS against another table. No new index: 0001 already created
-- `ix_attachment_post` as (post_id, position), whose leading column serves the lookup.

-- Drop an index Phase 6 added redundantly.
--
-- 0006 created `ix_mark_post_emoji ON mark(post_id, emoji)`, which is byte-for-byte the same
-- as 0001's `ix_mark_post`. The comment justifying it claimed `ix_mark_post` grouped only by
-- post; it does not, it is (post_id, emoji) and already served both queries. A duplicate index
-- costs write throughput and storage and buys nothing. Found while checking whether this
-- migration's own indexes already existed.
DROP INDEX IF EXISTS ix_mark_post_emoji;

-- `?author_id=` combined with a channel restriction. `ix_post_author` from 0001 is
-- (author_id, created_at DESC) and does not help once the query is also restricted to a set of
-- channel ids, which every search is — §12.6 rule 3 makes the channel set part of the query
-- rather than a filter applied afterwards.
CREATE INDEX ix_post_channel_author ON post(channel_id, author_id, created_at DESC)
    WHERE deleted_at IS NULL;

-- Deleted posts must leave the results immediately (§15 Phase 7's second clause). They are
-- tombstones, not rows that go away, so every search predicate carries `deleted_at IS NULL`;
-- this index makes the common unfiltered case cheap rather than relying on it being rare.
CREATE INDEX ix_post_live_created ON post(channel_id, created_at DESC)
    WHERE deleted_at IS NULL;
