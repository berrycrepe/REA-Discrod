-- Recovery codes. RECON_SPEC.md §12.1.
--
-- A separate table rather than an array column on `account`, because a recovery code is
-- single-use: consuming one is a DELETE of a row, which is atomic and leaves no room for a
-- read-modify-write race between two concurrent sign-ins presenting the same code.

CREATE TABLE recovery_code (
    account_id UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    code_hash  BYTEA NOT NULL CHECK (octet_length(code_hash) = 32),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, code_hash)
);
CREATE INDEX ix_recovery_code_account ON recovery_code(account_id);

-- Records the last TOTP step accepted for an account, so a code cannot be replayed inside
-- the ±1 skew window (RECON_SPEC.md §12.1; see hearth_domain::auth::mfa). Nullable: an
-- account that has never completed a TOTP challenge has no last step.
ALTER TABLE account ADD COLUMN mfa_last_step BIGINT CHECK (mfa_last_step IS NULL OR mfa_last_step > 0);

-- Security events worth keeping outside the per-space audit log, which this is not: a refresh
-- reuse is an account-level event and may concern an account with no space at all.
CREATE TYPE security_event_kind AS ENUM (
    'login_success',
    'login_failed',
    'mfa_enabled',
    'mfa_disabled',
    'refresh_reused',
    'session_revoked',
    'password_changed',
    'recovery_code_used'
);

CREATE TABLE security_event (
    id         UUID PRIMARY KEY,
    account_id UUID REFERENCES account(id) ON DELETE CASCADE,
    kind       security_event_kind NOT NULL,
    detail     JSONB,
    ip_prefix  INET,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX ix_security_event_account ON security_event(account_id, created_at DESC);
