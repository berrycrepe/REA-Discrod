-- Phase 5: chats and threads. RECON_SPEC.md §12.5, §12.5.1, §12.5.2.

-- A post carries at most one thread. Without this, "create a thread on this post" is not
-- idempotent and two callers racing produce two threads rooted at the same post, with the
-- replies split between them and no way to merge. Partial, because every non-thread channel
-- has a NULL root_post_id and NULLs are not equal to one another anyway — stated explicitly
-- so the intent survives someone reading the index without the column's CHECK constraint.
CREATE UNIQUE INDEX ux_channel_root_post ON channel(root_post_id)
    WHERE root_post_id IS NOT NULL;

-- §12.5.1: a thread's parent must be a room, never another thread or a chat. One level of
-- nesting, matching §8.6 D1's decision for shelves. Enforced here because the application can
-- be wrong and the schema cannot: `ck_channel_shape` already requires a thread to have a
-- parent, but says nothing about what kind of channel that parent is.
--
-- A trigger rather than a CHECK: a CHECK cannot read another row. The cost is that this runs
-- per thread insert, which is rare compared with posting.
CREATE OR REPLACE FUNCTION ck_thread_parent_is_room() RETURNS TRIGGER AS $$
BEGIN
    IF NEW.kind = 'thread' AND NOT EXISTS (
        SELECT 1 FROM channel p WHERE p.id = NEW.parent_id AND p.kind = 'room'
    ) THEN
        RAISE EXCEPTION 'a thread must hang off a room, not a % ',
            (SELECT kind FROM channel WHERE id = NEW.parent_id);
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER tr_thread_parent_is_room
    BEFORE INSERT OR UPDATE OF parent_id, kind ON channel
    FOR EACH ROW EXECUTE FUNCTION ck_thread_parent_is_room();

-- §12.5: a chat holds 2–16 participants. The upper bound is a product decision (§12.5); the
-- lower bound matters more, because a one-participant chat would be reachable by nobody but
-- its creator and indistinguishable from a leak. Neither can be a CHECK on `channel` — the
-- count lives in another table — so it is enforced in the application and asserted by tests.
-- This index is what makes the count cheap enough to check on every add.
CREATE INDEX ix_channel_member_channel ON channel_member(channel_id);

-- §12.5.2 rule 2: a 1:1 chat with a block in either direction is read-only for both sides,
-- which means every chat write checks both orderings of the pair. ix_block_blocked already
-- covers the reverse lookup; this covers the forward one beyond the primary key's prefix,
-- for the "is anyone in this chat blocked by anyone else in it" query.
CREATE INDEX ix_block_pair ON block(account_id, blocked_id);
