-- Phase 4: roles and grants. RECON_SPEC.md §12.3, §12.4, §16 Q9.

-- ---------------------------------------------------------------- shelf grants
-- §16 Q9, option (b): a shelf carries grants that its rooms inherit, resolved as a coarser
-- tier beneath the room's own (see hearth_domain::authz). Inheritance is live, so there is
-- no sync flag, no copying, and nothing to drift.
--
-- A separate table rather than a `scope_kind`/`scope_id` pair on grant_rule: a polymorphic
-- scope cannot carry a foreign key, and trading a real ON DELETE CASCADE for one fewer table
-- is a bad bargain. The shapes are identical on purpose.
CREATE TABLE shelf_grant (
    shelf_id     UUID NOT NULL REFERENCES shelf(id) ON DELETE CASCADE,
    subject_kind subject_kind NOT NULL,
    subject_id   UUID NOT NULL,
    allow        BIGINT NOT NULL DEFAULT 0 CHECK (allow >= 0 AND allow < (1::BIGINT << 48)),
    deny         BIGINT NOT NULL DEFAULT 0 CHECK (deny  >= 0 AND deny  < (1::BIGINT << 48)),
    PRIMARY KEY (shelf_id, subject_kind, subject_id),
    CONSTRAINT ck_shelf_grant_disjoint CHECK (allow & deny = 0)
);

-- ---------------------------------------------------------------- rank reordering
-- §12.4 reorders a space's roles atomically, so ranks collide while the move is in progress.
--
-- Measured against PostgreSQL 18.6 rather than assumed, because the folklore here is wrong
-- in both directions:
--
--   * a SINGLE statement is fine as it stands. `UPDATE role SET rank = rank + 1 WHERE ...`
--     and a CASE-based swap both succeed under a plain unique index: uniqueness is checked
--     at end-of-statement, not per row.
--   * SEVERAL statements in one transaction are NOT. Assigning ranks one role at a time —
--     the shape an endpoint taking an ordered list of role ids falls into naturally — fails
--     the moment one role lands on a rank another has not vacated yet, even when the final
--     state is unique.
--
-- `role_store::reorder_roles` therefore does it in one `UPDATE ... FROM (VALUES ...)`, which
-- needs none of this. The constraint is made deferrable anyway, because the per-role shape
-- is the one a future writer will reach for and failing at COMMIT with a real duplicate is
-- better than failing at statement two with a transient one.
--
-- INITIALLY IMMEDIATE, so a writer that does not opt in still fails at the offending
-- statement, where the error is attributable.
DROP INDEX ux_role_rank;
ALTER TABLE role
    ADD CONSTRAINT ux_role_rank UNIQUE (space_id, rank) DEFERRABLE INITIALLY IMMEDIATE;

-- A role's rank is compared constantly (§12.4 asks for the actor's highest rank on nearly
-- every mutating request), and that query filters by member, not by space.
CREATE INDEX ix_role_space_rank ON role(space_id, rank DESC);

-- ---------------------------------------------------------------- grant lookups
-- The resolver fetches every grant for a channel whose subject is the actor or one of the
-- actor's roles. The primary key covers channel_id, but a reverse lookup — "which channels
-- does this role grant on" — is what role deletion and the audit view need.
CREATE INDEX ix_grant_subject       ON grant_rule(subject_kind, subject_id);
CREATE INDEX ix_shelf_grant_subject ON shelf_grant(subject_kind, subject_id);

-- ---------------------------------------------------------------- audit
-- §12.6 rule 6: an audit entry naming a channel the reader cannot view shows the action but
-- not the channel. That is a read-time concern, but the index has to support the filtered
-- read without a sequential scan over a space's whole history.
CREATE INDEX ix_audit_actor ON audit_entry(space_id, actor_id, created_at DESC);
