-- Hearth initial schema. Implements RECON_SPEC.md §8.3.
--
-- Table order is creation order: every foreign-key target precedes its referrer. The one
-- genuine cycle (channel.root_post_id <-> post.channel_id) is broken with a deferrable
-- constraint added after both tables exist, per §8.3.

CREATE EXTENSION IF NOT EXISTS citext;

-- ---------------------------------------------------------------- enums
CREATE TYPE account_state  AS ENUM ('active', 'locked', 'deactivated', 'deleted');
CREATE TYPE scan_state     AS ENUM ('pending', 'clean', 'rejected');
CREATE TYPE space_gate     AS ENUM ('open', 'verified_email', 'invite_only');
CREATE TYPE channel_kind   AS ENUM ('room', 'thread', 'chat');
CREATE TYPE thread_access  AS ENUM ('room', 'members');
CREATE TYPE post_kind      AS ENUM ('user', 'system_join', 'system_leave', 'system_pin', 'system_topic');
CREATE TYPE mention_kind   AS ENUM ('account', 'role', 'channel', 'broadcast');
CREATE TYPE subject_kind   AS ENUM ('role', 'account');
CREATE TYPE notify_scope   AS ENUM ('global', 'space', 'channel');
CREATE TYPE notify_level   AS ENUM ('all', 'mentions', 'none');
CREATE TYPE stream_kind    AS ENUM ('space', 'channel', 'account');

-- ---------------------------------------------------------------- identity
CREATE TABLE account (
    id             UUID PRIMARY KEY,
    handle         CITEXT UNIQUE NOT NULL,
    email          CITEXT UNIQUE,
    email_verified BOOLEAN NOT NULL DEFAULT FALSE,
    password_hash  TEXT,
    mfa_secret_enc BYTEA,
    mfa_enabled    BOOLEAN NOT NULL DEFAULT FALSE,
    state          account_state NOT NULL DEFAULT 'active',
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at     TIMESTAMPTZ,
    -- Mirrors hearth_domain::validate::handle. length() counts scalar values, which is
    -- exactly what the Rust validator counts (see the note in validate.rs).
    CONSTRAINT ck_account_handle_len  CHECK (length(handle) BETWEEN 2 AND 31),
    -- Cast to text: `~` on CITEXT matches case-insensitively, which would admit an
    -- uppercase handle. The Rust validator lowercases before insert, so this is exact.
    CONSTRAINT ck_account_handle_form CHECK (handle::text ~ '^[a-z0-9]([a-z0-9]|[_.-](?![_.-]))*[a-z0-9]$'),
    -- An account must be reachable by something, or it can never be recovered.
    CONSTRAINT ck_account_has_credential CHECK (email IS NOT NULL OR password_hash IS NOT NULL)
);

-- Declared before `profile` and `space`, which reference it.
CREATE TABLE asset (
    id           UUID PRIMARY KEY,
    storage_key  TEXT NOT NULL,
    content_type TEXT NOT NULL,
    byte_size    BIGINT NOT NULL CHECK (byte_size >= 0),
    sha256       BYTEA NOT NULL CHECK (octet_length(sha256) = 32),
    uploader_id  UUID REFERENCES account(id) ON DELETE SET NULL,
    scan_state   scan_state NOT NULL DEFAULT 'pending',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- Phase 8: an attachment is invisible until its asset is clean.
CREATE INDEX ix_asset_pending ON asset(created_at) WHERE scan_state = 'pending';

CREATE TABLE profile (
    account_id      UUID PRIMARY KEY REFERENCES account(id) ON DELETE CASCADE,
    display_name    TEXT NOT NULL CHECK (length(display_name) BETWEEN 1 AND 64),
    bio             TEXT CHECK (bio IS NULL OR length(bio) <= 400),
    avatar_asset_id UUID REFERENCES asset(id) ON DELETE SET NULL,
    accent          INTEGER CHECK (accent IS NULL OR accent BETWEEN 0 AND 16777215),
    pronouns        TEXT CHECK (pronouns IS NULL OR length(pronouns) <= 40),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE session (
    id             UUID PRIMARY KEY,
    account_id     UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    family_id      UUID NOT NULL,
    refresh_hash   BYTEA NOT NULL CHECK (octet_length(refresh_hash) = 32),
    device_label   TEXT CHECK (device_label IS NULL OR length(device_label) <= 120),
    ip_prefix      INET,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at     TIMESTAMPTZ NOT NULL,
    revoked_at     TIMESTAMPTZ,
    revoked_reason TEXT
);
CREATE INDEX ix_session_account ON session(account_id) WHERE revoked_at IS NULL;
CREATE INDEX ix_session_family  ON session(family_id);
-- §12.1: refresh tokens are single-use. A hash must identify at most one live session, or
-- reuse detection cannot tell a replay from a race.
CREATE UNIQUE INDEX ux_session_refresh ON session(refresh_hash) WHERE revoked_at IS NULL;

-- ---------------------------------------------------------------- relationships
CREATE TABLE block (
    account_id UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    blocked_id UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, blocked_id),
    CONSTRAINT ck_block_not_self CHECK (account_id <> blocked_id)
);
-- §12.5.2: "who has blocked me", checked on every chat write.
CREATE INDEX ix_block_blocked ON block(blocked_id);

-- ---------------------------------------------------------------- spaces
CREATE TABLE space (
    id            UUID PRIMARY KEY,
    slug          CITEXT UNIQUE,
    name          TEXT NOT NULL CHECK (length(name) BETWEEN 2 AND 64),
    icon_asset_id UUID REFERENCES asset(id) ON DELETE SET NULL,
    owner_id      UUID NOT NULL REFERENCES account(id),
    gate          space_gate NOT NULL DEFAULT 'open',
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at    TIMESTAMPTZ
);
CREATE INDEX ix_space_owner ON space(owner_id);

CREATE TABLE membership (
    space_id    UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
    account_id  UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    nickname    TEXT CHECK (nickname IS NULL OR length(nickname) BETWEEN 1 AND 48),
    joined_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    muted_until TIMESTAMPTZ,
    PRIMARY KEY (space_id, account_id)
);
CREATE INDEX ix_membership_account ON membership(account_id);

CREATE TABLE space_ban (
    space_id      UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
    account_id    UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    by_account_id UUID NOT NULL REFERENCES account(id),
    reason        TEXT CHECK (reason IS NULL OR length(reason) <= 512),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (space_id, account_id)
);

CREATE TABLE shelf (
    id       UUID PRIMARY KEY,
    space_id UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
    name     TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    position INTEGER NOT NULL
);
CREATE INDEX ix_shelf_space ON shelf(space_id, position);
-- §8.6 D1: one level only. No parent_id column exists, by decision.

-- ---------------------------------------------------------------- channels
-- §8.6 D2: one table, three kinds, so posts/marks/cursors/search/resume work identically.
CREATE TABLE channel (
    id             UUID PRIMARY KEY,
    kind           channel_kind NOT NULL,
    space_id       UUID REFERENCES space(id) ON DELETE CASCADE,
    shelf_id       UUID REFERENCES shelf(id) ON DELETE SET NULL,
    parent_id      UUID REFERENCES channel(id) ON DELETE CASCADE,
    root_post_id   UUID,  -- FK added after `post` exists; see ALTER below
    thread_access  thread_access,
    name           TEXT CHECK (name IS NULL OR length(name) BETWEEN 1 AND 64),
    topic          TEXT CHECK (topic IS NULL OR length(topic) <= 1024),
    slow_mode_secs INTEGER NOT NULL DEFAULT 0 CHECK (slow_mode_secs BETWEEN 0 AND 21600),
    seq_head       BIGINT NOT NULL DEFAULT 0 CHECK (seq_head >= 0),
    position       INTEGER,
    archived_at    TIMESTAMPTZ,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at     TIMESTAMPTZ,
    CONSTRAINT ck_channel_shape CHECK (
        (kind = 'room'   AND space_id IS NOT NULL AND parent_id IS NULL
                         AND name IS NOT NULL     AND thread_access IS NULL) OR
        (kind = 'thread' AND space_id IS NOT NULL AND parent_id IS NOT NULL
                         AND thread_access IS NOT NULL) OR
        (kind = 'chat'   AND space_id IS NULL     AND parent_id IS NULL
                         AND name IS NULL         AND thread_access IS NULL
                         AND shelf_id IS NULL)
    )
);
CREATE INDEX ix_channel_space ON channel(space_id, position) WHERE kind = 'room';
CREATE INDEX ix_channel_parent ON channel(parent_id) WHERE kind = 'thread';

-- §12.5.1: authoritative access list for a chat and for a 'members' thread; for a 'room'
-- thread it is a participation list used only for notification routing, and for a room it
-- is empty (room access is computed from roles and grants).
CREATE TABLE channel_member (
    channel_id UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
    account_id UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    added_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (channel_id, account_id)
);
CREATE INDEX ix_channel_member_account ON channel_member(account_id);

CREATE TABLE chat_key (
    participant_digest BYTEA PRIMARY KEY CHECK (octet_length(participant_digest) = 32),
    channel_id         UUID NOT NULL UNIQUE REFERENCES channel(id) ON DELETE CASCADE
);

-- ---------------------------------------------------------------- posts
CREATE TABLE post (
    id            UUID PRIMARY KEY,
    channel_id    UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
    seq           BIGINT NOT NULL CHECK (seq > 0),
    author_id     UUID REFERENCES account(id) ON DELETE SET NULL,
    kind          post_kind NOT NULL DEFAULT 'user',
    body          TEXT CHECK (body IS NULL OR length(body) <= 4000),
    reply_to_id   UUID REFERENCES post(id) ON DELETE SET NULL,
    reply_pings   BOOLEAN NOT NULL DEFAULT TRUE,
    idem_key      UUID,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    edited_at     TIMESTAMPTZ,
    deleted_at    TIMESTAMPTZ,
    deleted_by_id UUID REFERENCES account(id) ON DELETE SET NULL,
    tsv           TSVECTOR GENERATED ALWAYS AS (to_tsvector('simple', coalesce(body, ''))) STORED,
    -- A system post must not have an author. A *user* post may have a NULL author: the
    -- author_id FK is ON DELETE SET NULL, so hard-deleting an account leaves its posts in
    -- place with an unknown author. Requiring an author here would make that delete fail.
    CONSTRAINT ck_post_author CHECK (kind = 'user' OR author_id IS NULL)
);
-- §8.2: `seq` is the sort key, the pagination key, and the resume key.
CREATE UNIQUE INDEX ux_post_channel_seq ON post(channel_id, seq);
CREATE INDEX ix_post_channel_seq_desc  ON post(channel_id, seq DESC);
-- §13.4: idempotent writes.
CREATE UNIQUE INDEX ux_post_idem ON post(channel_id, author_id, idem_key) WHERE idem_key IS NOT NULL;
CREATE INDEX ix_post_tsv    ON post USING GIN(tsv);
CREATE INDEX ix_post_author ON post(author_id, created_at DESC);
CREATE INDEX ix_post_reply  ON post(reply_to_id) WHERE reply_to_id IS NOT NULL;

-- Resolves the channel <-> post cycle. Deferrable so a thread and its root post can be
-- inserted in either order within one transaction. RECON_SPEC.md §8.3.
ALTER TABLE channel
    ADD CONSTRAINT fk_channel_root_post
    FOREIGN KEY (root_post_id) REFERENCES post(id) ON DELETE SET NULL
    DEFERRABLE INITIALLY DEFERRED;
-- Only a thread may carry a root post. A thread's root_post_id is additionally non-null in
-- practice, enforced in the create-thread transaction rather than here, because the
-- deferrable FK above permits either insert order.
ALTER TABLE channel
    ADD CONSTRAINT ck_channel_root_post
    CHECK (kind = 'thread' OR root_post_id IS NULL);

-- §8.6 D4: mentions extracted at write time, never re-parsed at read time.
CREATE TABLE post_mention (
    post_id     UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
    target_kind mention_kind NOT NULL,
    target_id   UUID,
    CONSTRAINT ck_mention_target CHECK ((target_kind = 'broadcast') = (target_id IS NULL))
);
-- A partial unique index, because the primary key would have to include a nullable column.
CREATE UNIQUE INDEX ux_post_mention      ON post_mention(post_id, target_kind, target_id)
    WHERE target_id IS NOT NULL;
CREATE UNIQUE INDEX ux_post_mention_bcast ON post_mention(post_id, target_kind)
    WHERE target_id IS NULL;
CREATE INDEX ix_post_mention_target ON post_mention(target_kind, target_id);

CREATE TABLE attachment (
    id           UUID PRIMARY KEY,
    post_id      UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
    asset_id     UUID NOT NULL REFERENCES asset(id),
    filename     TEXT NOT NULL CHECK (length(filename) BETWEEN 1 AND 255),
    content_type TEXT NOT NULL,
    byte_size    BIGINT NOT NULL CHECK (byte_size >= 0),
    width        INTEGER CHECK (width IS NULL OR width > 0),
    height       INTEGER CHECK (height IS NULL OR height > 0),
    position     SMALLINT NOT NULL DEFAULT 0
);
CREATE INDEX ix_attachment_post ON attachment(post_id, position);

CREATE TABLE mark (
    post_id    UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
    account_id UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    emoji      TEXT NOT NULL CHECK (length(emoji) BETWEEN 1 AND 64),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (post_id, account_id, emoji)
);
CREATE INDEX ix_mark_post ON mark(post_id, emoji);

CREATE TABLE pin (
    channel_id    UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
    post_id       UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
    by_account_id UUID NOT NULL REFERENCES account(id),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (channel_id, post_id)
);

-- ---------------------------------------------------------------- roles and grants
CREATE TABLE role (
    id          UUID PRIMARY KEY,
    space_id    UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
    name        TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 48),
    color       INTEGER CHECK (color IS NULL OR color BETWEEN 0 AND 16777215),
    rank        INTEGER NOT NULL CHECK (rank >= 0),
    -- §8.5: 48 usable bits. The upper bound is the ceiling, enforced in the database so a
    -- buggy writer cannot store a capability that no client can represent.
    caps        BIGINT NOT NULL DEFAULT 0 CHECK (caps >= 0 AND caps < (1::BIGINT << 48)),
    is_base     BOOLEAN NOT NULL DEFAULT FALSE,
    mentionable BOOLEAN NOT NULL DEFAULT FALSE,
    managed     BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE UNIQUE INDEX ux_role_base ON role(space_id) WHERE is_base;
-- §12.3 Divergence 2 depends on this: rank order must be total, or role-grant resolution
-- is ambiguous.
CREATE UNIQUE INDEX ux_role_rank ON role(space_id, rank);

CREATE TABLE member_role (
    space_id   UUID NOT NULL,
    account_id UUID NOT NULL,
    role_id    UUID NOT NULL REFERENCES role(id) ON DELETE CASCADE,
    PRIMARY KEY (space_id, account_id, role_id),
    FOREIGN KEY (space_id, account_id) REFERENCES membership(space_id, account_id) ON DELETE CASCADE
);
CREATE INDEX ix_member_role_role ON member_role(role_id);

CREATE TABLE grant_rule (
    channel_id   UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
    subject_kind subject_kind NOT NULL,
    subject_id   UUID NOT NULL,
    allow        BIGINT NOT NULL DEFAULT 0 CHECK (allow >= 0 AND allow < (1::BIGINT << 48)),
    deny         BIGINT NOT NULL DEFAULT 0 CHECK (deny  >= 0 AND deny  < (1::BIGINT << 48)),
    PRIMARY KEY (channel_id, subject_kind, subject_id),
    -- §8.6 D8: removes the entire "which wins within one rule" question.
    CONSTRAINT ck_grant_disjoint CHECK (allow & deny = 0)
);

-- ---------------------------------------------------------------- invites
CREATE TABLE invite (
    code          TEXT PRIMARY KEY CHECK (code ~ '^[0-9A-HJKMNP-TV-Z]{10}$'),
    space_id      UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
    channel_id    UUID REFERENCES channel(id) ON DELETE SET NULL,
    by_account_id UUID NOT NULL REFERENCES account(id),
    max_uses      INTEGER CHECK (max_uses IS NULL OR max_uses > 0),
    uses          INTEGER NOT NULL DEFAULT 0 CHECK (uses >= 0),
    expires_at    TIMESTAMPTZ,
    revoked_at    TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX ix_invite_space ON invite(space_id);

-- ---------------------------------------------------------------- read state
CREATE TABLE cursor (
    account_id    UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    channel_id    UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
    read_seq      BIGINT NOT NULL DEFAULT 0 CHECK (read_seq >= 0),
    mention_count INTEGER NOT NULL DEFAULT 0 CHECK (mention_count >= 0),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, channel_id)
);

CREATE TABLE notify_pref (
    account_id         UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    scope_kind         notify_scope NOT NULL,
    scope_id           UUID,
    level              notify_level NOT NULL,
    suppress_broadcast BOOLEAN NOT NULL DEFAULT FALSE,
    suppress_roles     BOOLEAN NOT NULL DEFAULT FALSE,
    muted_until        TIMESTAMPTZ,
    CONSTRAINT ck_notify_scope CHECK ((scope_kind = 'global') = (scope_id IS NULL))
);
CREATE UNIQUE INDEX ux_notify_pref        ON notify_pref(account_id, scope_kind, scope_id)
    WHERE scope_id IS NOT NULL;
CREATE UNIQUE INDEX ux_notify_pref_global ON notify_pref(account_id)
    WHERE scope_id IS NULL;

-- ---------------------------------------------------------------- event log
-- §13: the spine of resume. §8.6 D9: retained 7 days, partitioned; a larger gap resyncs
-- from state rather than replaying.
CREATE TABLE event (
    stream_kind stream_kind NOT NULL,
    stream_id   UUID NOT NULL,
    seq         BIGINT NOT NULL CHECK (seq > 0),
    kind        TEXT NOT NULL,
    payload     JSONB NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (stream_kind, stream_id, seq, created_at)
) PARTITION BY RANGE (created_at);
-- A DEFAULT partition means a write can never fail for want of a partition. The retention
-- job (Phase 10) creates dated partitions ahead of time and detaches expired ones; rows
-- landing in DEFAULT are a signal that the job has stopped running.
CREATE TABLE event_default PARTITION OF event DEFAULT;

CREATE TABLE audit_entry (
    id          UUID PRIMARY KEY,
    space_id    UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
    actor_id    UUID REFERENCES account(id) ON DELETE SET NULL,
    action      TEXT NOT NULL,
    target_kind TEXT,
    target_id   UUID,
    detail      JSONB,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX ix_audit_space ON audit_entry(space_id, created_at DESC);
