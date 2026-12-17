# Hearth

An independent chat and community application. Server in Rust.

Design and recon notes: [RECON_SPEC.md](RECON_SPEC.md). Read §8 (data model), §9
(architecture), §12 (authorization) and §13 (offline/reconnect) before changing anything
structural — several decisions there are deliberate departures from the obvious choice, and
each records why.

> **Status: Phases 0–3 of 11 complete.** Accounts, spaces, rooms and messages work over
> REST, and a WebSocket gateway delivers them live with resume-after-disconnect. Roles, DMs,
> threads, reactions, search and invites are not implemented. Gateway sessions are held **in
> process**, so resume works within one server and not across a restart or a second instance.
> See [What each phase added](#what-each-phase-added) below, and §15 of the spec for the full
> plan.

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
| `GET /v1/gate?v=1&encoding=json` | WebSocket gateway. Live events, heartbeats carrying acknowledgements, resume-after-disconnect. |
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

## What each phase added

The plan is §15 of the spec: eleven phases, each ending in something demonstrable. Three are
done.

### Before any code — `RECON_SPEC.md`

The governing document. Two halves: an evidence-tagged recon record (§0–7) and an original
design (§8–17).

**It contains zero observed facts.** All 132 `[OBS]` markers read `PENDING`, because no
observation session has been run — re-derive the count with
`grep -c '\[OBS\] PENDING' RECON_SPEC.md` rather than trusting any number written in prose.
Nothing in this codebase rests on an observation; it rests on the design half, which is
original. Documentation claims are tagged `[DOC]`, inferences `[INF]`, unknowns `[UNK]`, and
three partly model-extracted fetches `[DOC?]` so they get re-checked before anything depends
on them.

### Phase 0 — Scaffold

No user-facing features. The foundations every later phase stands on.

| Added | What it does |
|---|---|
| Nine-crate workspace | `hearth-domain` is pure, so rules are testable with no database and no fixtures |
| `0001_init.sql` | 26 tables; FK targets ordered before referrers; the `channel ↔ post` cycle broken by a deferrable post-hoc constraint |
| 48-bit capability bitset | With the ceiling taken up front — bits 48–62 reserved, 63 never used |
| UUIDv7 identifiers | No timestamp accessor is exposed, deliberately: an id is not a clock |
| One error envelope | `code` is a stable machine string, `message` is end-user text, and clients branch only on `code` |
| `/healthz`, `/readyz`, `/metrics` | Liveness touches nothing external on purpose; a DB-dependent liveness probe makes an orchestrator kill every instance during a blip |

### Phase 1 — Identity

The first phase a person can use.

| New function | What you can do |
|---|---|
| `POST /v1/auth/register` | Create an account; receive an access + refresh token pair |
| `POST /v1/auth/login` | Sign in by handle **or** email, case-insensitively |
| `POST /v1/auth/refresh` | Rotate tokens. Single-use — **a replay revokes the whole token family**, so a stolen token becomes a visible sign-out rather than a silent, renewable session |
| `POST /v1/auth/mfa/enroll` → `/confirm` | Two-step TOTP setup. Enrolling does *not* enable MFA; the authenticator must prove it works first, or a mistyped setup locks the account out of its own second factor |
| `POST /v1/auth/mfa/verify` | Finish an MFA sign-in with a TOTP code **or** a single-use recovery code |
| `GET` / `DELETE /v1/auth/sessions[/:id]` | See every signed-in device and revoke any of them |
| `GET` / `PATCH /v1/me[/profile]` | Your account and profile; explicit `null` clears a field, an absent field is left alone |

Underneath: Argon2id with parameters read from the stored PHC string and transparent rehash
when policy is raised; Ed25519 access tokens with a typed MFA challenge that is structurally
unable to authorize a request; refresh tokens stored only as SHA-256; TOTP secrets encrypted
at rest with XChaCha20-Poly1305.

The **uniform sign-in path** is the part worth knowing about: an unknown identifier and a
wrong password return byte-identical bodies *and* perform the same Argon2 work, so neither
the response nor its timing discloses whether an account exists.

**Known and not hidden:** registration reports an email collision, which does disclose that an
address is registered. Closing it properly needs email delivery, which no phase covers yet.
See `handlers.rs::register`.

### Phase 2 — Spaces, rooms, posts

The chat product.

| New function | What you can do |
|---|---|
| `POST /v1/spaces` | Create a community. Owner, membership and the base role land in one transaction, so a creator is never locked out of what they just made |
| `POST /v1/spaces/:id/join` | Join an `open` space. Closed gates are **refused**, not quietly treated as open |
| `GET` / `DELETE` members, `POST` / `DELETE` bans | Member list; leave or remove someone; ban — which also ends the membership, so the ban check and the membership check cannot disagree |
| `POST` / `GET /v1/spaces/:id/shelves` | Room categories. One level, no nesting (§8.6 D1) |
| `POST` / `GET /v1/spaces/:id/rooms` | Create and list rooms, ordered by shelf then position |
| `POST /v1/channels/:id/posts` | Send a message. **`Idempotency-Key` required** — an identical retry returns the original post with `200` and emits no second event |
| `GET /v1/channels/:id/posts` | Read history with `?before=<seq>` or `?around=<seq>`. Never offset-paginated: that is wrong under concurrent insertion |
| `PATCH` / `DELETE /v1/posts/:id` | Edit your own; delete your own or, with the capability, anyone's |

Two structural pieces:

- **Per-channel `seq`**, allocated by incrementing `channel.seq_head` inside the insert
  transaction. The row lock serializes writers to one channel and leaves other channels
  uncontended, which is what makes pagination stable under concurrent insertion.
- **Transactional outbox** — a post and its `event` row commit together or not at all.
  Publishing to the bus happens after the commit and is allowed to fail, because the `event`
  table is the durable record and a client recovers by resuming from its last `seq`.

Plus the **capability resolver**: one pure function, no I/O, built three phases earlier than
the spec scheduled it because the alternative was a throwaway gate. Steps 0, 1, 2, 4 and 5 of
§12.3 are live; **step 3 (channel grants) is not**, and `grants_are_not_yet_applied` fails the
day a caller populates them, so Divergence 2 gets switched on deliberately.

Two rules that are easy to mistake for bugs:

- **Nobody can edit another account's post**, including a space owner holding every
  capability. There is no capability for it and there will not be one: moderation is removal,
  not rewriting.
- **A deleted post stays as a tombstone** with its body cleared and its `seq` intact.
  Removing the row would leave holes in a dense sequence, and a client could not tell a
  deletion from a page it had failed to fetch.

### Phase 3 — The gateway

Live delivery. The REST surface is unchanged; this is what stops clients having to poll.

| New function | What you can now do |
|---|---|
| `GET /v1/gate?v=1&encoding=json` | Open a WebSocket. The server sends `HELLO` with its heartbeat interval and resume window before you say anything |
| `AUTH` → `READY` | Present an access token and a list of streams. `READY` returns your account, your spaces, and the **current head of every stream you got** — so a client knows at once whether its cache is behind |
| `EVENT` | Receive posts as they happen, each carrying the same per-channel `seq` the REST API paginates by |
| `BEAT` → `BEAT_ACK` | Stay alive *and* acknowledge what you hold. Acks ride on the heartbeat, which is what makes resume exact |
| `RESUME` → `EVENT`… → `RESUMED` | Reconnect with your session id and acks; receive exactly what you missed, then `RESUMED` telling you the replay is over |
| `RESYNC` | Told, instead of a replay, when the gap is too large to be worth replaying — refetch over REST and carry on. The session survives |
| `SUBSCRIBE` / `UNSUBSCRIBE` | Change streams mid-connection |
| `TYPING` / `PRESENCE` | Ephemeral signals, never written to the event log |
| `FAULT` | A problem the connection survives, such as a rate limit, with `retry_after_ms` |

Decisions worth knowing:

- **A clean close destroys the session; a dropped socket does not.** Closing with 1000/1001
  means "I am leaving", so the close code carries intent and the server never has to guess.
  Resume is for the network dropping, which arrives with no close code at all.
- **Resume re-checks permissions on every stream.** Trusting the stored subscription list
  would keep delivering events from a room the account was removed from while away.
- **A stream you cannot see is dropped from your subscription, not refused.** One stale room
  should not cost you the connection; `READY`'s `heads` shows what you actually got.
- **You are always subscribed to your own account stream**, asked for or not, because session
  revocations must not be missable by a client that forgot to subscribe.
- **A ninth connection supersedes your oldest** rather than being refused — a client that
  leaked connections must still be able to open a working one.
- Every close code maps to one documented client action (reconnect, re-authenticate, or stop),
  so a client cannot turn a permanent failure into a reconnect loop.

**Known limitation:** sessions live in process memory. §13.1 of the spec specifies Redis; the
implementation is a trait with an in-memory store behind it. With more than one gateway
process, a client reconnecting to a different instance is told to re-authenticate rather than
resuming. That is visible and correct, but horizontal scaling needs the Redis store first.
The `redis-bus` feature compiles and lints but is **unexercised** — there is no broker to
point it at on the development machine.

### Not implemented yet

| Phase | What is missing |
|---|---|
| 4 | Roles, ranks, per-channel grants, the non-disclosure negative tests, the audit log |
| 5 | Direct messages and threads |
| 6 | Reactions, read cursors, notifications, search |
| 7 | Invites, moderation tooling, rate limits |
| 8–10 | Uploads, the web client, hardening |

Also outstanding: the observation session of §7.6 — **128 observations still pending, none
recorded**. Four were settled from first-party documentation on 2026-12-17 (§0.6 S6–S10)
rather than by observation, and are tagged `[DOC]` accordingly. Phases 0–3 never needed any of
them; Phase 4's dependency is now **four** items in §5.2, and Phase 9 still needs §6.2 whole.
Pass 3, the one that unblocks Phase 4, is written up as an executable runbook in
[OBSERVATION_RUNBOOK.md](OBSERVATION_RUNBOOK.md) with results recorded in
[OBSERVATION_LOG.md](OBSERVATION_LOG.md). Re-derive the count rather than trusting this
sentence:

```bash
grep -c '\[OBS\] PENDING' RECON_SPEC.md
```

## Layout

| Crate | Contents |
|---|---|
| `hearth-domain` | Pure types and invariants. **No** I/O — no tokio, sqlx, or axum. Capability bitset, error taxonomy, validation, clock, password/token/MFA primitives, and the authorization resolver. |
| `hearth-proto` | Wire types: the error envelope and the gateway taxonomies. Separate from the domain so a model refactor cannot silently break the API. |
| `hearth-store` | Pool, embedded migrations, and the repositories: identity, profile, space, channel, post, and the transactional outbox. |
| `hearth-bus` | Event fan-out. In-process by default; Redis behind `redis-bus`. |
| `hearth-api` | REST server. Config, observability, health, error envelope, auth routes, space/room/post routes, and the `access` bridge to the resolver. |
| `hearth-gate` | WebSocket gateway. **Phase 3.** |
| `hearth-worker` | Background jobs. **Phase 6+.** |
| `hearth-media` | Uploads and delivery. **Phase 8.** |
| `hearth-testkit` | Fixtures and doubles, shared across crates. |

## Licence

AGPL-3.0-or-later. Provisional — see spec §14 on branding, which is also provisional:
"Hearth" has no trademark clearance behind it.
