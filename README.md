# Hearth

An independent chat and community application. Server in Rust.

Design and recon notes: [RECON_SPEC.md](RECON_SPEC.md). Read §8 (data model), §9
(architecture), §12 (authorization) and §13 (offline/reconnect) before changing anything
structural — several decisions there are deliberate departures from the obvious choice, and
each records why.

> **Status: Phase 0 of 11 complete.** Foundations only. There is no authentication, no
> space, no message, and no gateway yet; see §15 of the spec for the phase plan.

## Requirements

- Rust stable (1.78+). `rust-toolchain.toml` pins the channel.
- PostgreSQL 16+ with the `citext` extension available.
- Redis **only** for the optional `redis-bus` feature. The default build fans out in
  process, which is correct for a single instance (spec §9.2).

### A note on PATH

If Rust came from Homebrew's `rustup` formula, `cargo` is not symlinked into
`/opt/homebrew/bin`. Add the shims:

```bash
export PATH="$(brew --prefix rustup)/bin:$PATH"
```

## Running

With a local Postgres:

```bash
createdb hearth_dev
```

```bash
cp .env.example .env
```

```bash
HEARTH_DATABASE_URL=postgres://localhost/hearth_dev cargo run -p hearth-api
```

Or with Docker (Postgres on **5433**, Redis on **6380**, so neither collides with a host
install):

```bash
docker compose up -d
```

```bash
HEARTH_DATABASE_URL=postgres://hearth:hearth@localhost:5433/hearth_dev cargo run -p hearth-api
```

Migrations run at startup unless `HEARTH_MIGRATE_ON_START=false`.

### Endpoints

| Route | Purpose |
|---|---|
| `GET /healthz` | Liveness. Touches nothing external, deliberately — see `health.rs`. |
| `GET /readyz` | Readiness. Pings the database; 503 when unreachable. |
| `GET /metrics` | Prometheus scrape. |
| `POST /v1/auth/register` | Create an account. Returns a token pair. |
| `POST /v1/auth/login` | Sign in by handle or email. Returns a token pair, or an MFA challenge. |
| `POST /v1/auth/mfa/enroll` | Begin TOTP enrolment. Does **not** enable MFA. |
| `POST /v1/auth/mfa/confirm` | Prove the authenticator works, enable MFA, receive recovery codes once. |
| `POST /v1/auth/mfa/verify` | Exchange a challenge plus a TOTP or recovery code for a token pair. |
| `POST /v1/auth/refresh` | Rotate. Single-use; a replay revokes the whole token family. |
| `POST /v1/auth/logout` | End a session. |
| `GET /v1/auth/sessions` | List your own live sessions. |
| `DELETE /v1/auth/sessions/:id` | Revoke one of your own sessions. |
| `GET /v1/me` | Your account and profile. |
| `PATCH /v1/me/profile` | Partial profile update; explicit `null` clears a field. |
| `GET /v1/me/spaces` | Spaces you belong to, each with your capabilities. |
| `POST /v1/spaces` | Create a space. You become owner, member and hold every capability. |
| `GET / PATCH / DELETE /v1/spaces/:id` | Read, edit (needs `SPACE_EDIT`), delete (owner only). |
| `POST /v1/spaces/:id/join` | Join an `open` space. Other gates are refused until invites exist. |
| `GET /v1/spaces/:id/members` | Member list. |
| `DELETE /v1/spaces/:id/members/:aid` | Leave, or remove someone (needs `SPACE_ADMIN`). |
| `POST / DELETE /v1/spaces/:id/bans[/:aid]` | Ban and unban. A ban also ends the membership. |
| `POST / GET /v1/spaces/:id/shelves` | Room categories. One level, no nesting (§8.6 D1). |
| `POST / GET /v1/spaces/:id/rooms` | Create and list rooms. |
| `GET / PATCH / DELETE /v1/channels/:id` | Read and manage one channel. |
| `GET /v1/channels/:id/posts` | `?before=<seq>` or `?around=<seq>`, `&limit=`. Never offset-paginated. |
| `POST /v1/channels/:id/posts` | Post. **`Idempotency-Key` header required.** |
| `PATCH / DELETE /v1/posts/:id` | Edit your own; delete your own or, with the capability, anyone's. |
| anything else | 404 in the documented error envelope (spec §10.2). |

### Authorization

Capabilities resolve through one pure function, `hearth_domain::authz::resolve`, which takes a
context struct and performs no I/O. `hearth-api`'s `access` module is the only place that
gathers its inputs. Channel grants (§12.3 step 3) are **not yet applied** — Phase 4 — so a
space's base role and any assigned roles are the whole story for now.

Two rules worth knowing before reading the code:

- Not being able to see something returns `not_found`, never `cap_denied`. A denial would
  confirm the thing exists, which is the disclosure a private room prevents (§12.6). A ban is
  the single exception: the account already knows.
- `SPACE_ADMIN` grants every capability but does **not** bypass channel grants; only the owner
  does. That is a deliberate divergence from the documented precedent, argued in §12.3.

### Keys

With no keys configured the server generates ephemeral ones and says so at `warn`. That is
fine locally and wrong everywhere else: restarting invalidates every access token, and any
TOTP secret stored under a generated vault key becomes **unrecoverable**. For anything
longer-lived, set `HEARTH_JWT_PRIVATE_KEY_PEM`, `HEARTH_JWT_PUBLIC_KEY_PEM` (Ed25519, PKCS#8
and SPKI PEM) and `HEARTH_VAULT_KEY_BASE64` (32 bytes, base64).

## Checks

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

The integration tests in `crates/hearth-api/tests/` and `crates/hearth-store/tests/` skip
unless `HEARTH_TEST_DATABASE_URL` is set. **They write to the database it names** — point it
at a throwaway, never at `HEARTH_DATABASE_URL`:

```bash
createdb hearth_test
HEARTH_TEST_DATABASE_URL="postgres://localhost/hearth_test" cargo test --workspace
```

## Layout

| Crate | Contents |
|---|---|
| `hearth-domain` | Pure types and invariants. **No** I/O — no tokio, sqlx, or axum. Capability bitset, error taxonomy, validation, clock. |
| `hearth-proto` | Wire types: the error envelope and the gateway taxonomies. Separate from the domain so a model refactor cannot silently break the API. |
| `hearth-store` | Pool, embedded migrations, repositories (Phase 1+). |
| `hearth-bus` | Event fan-out. In-process by default; Redis behind `redis-bus`. |
| `hearth-api` | REST server. Config, observability, health, error envelope. |
| `hearth-gate` | WebSocket gateway. **Phase 3.** |
| `hearth-worker` | Background jobs. **Phase 6+.** |
| `hearth-media` | Uploads and delivery. **Phase 8.** |
| `hearth-testkit` | Fixtures and doubles, shared across crates. |

## Licence

AGPL-3.0-or-later. Provisional — see spec §14 on branding, which is also provisional:
"Hearth" has no trademark clearance behind it.
