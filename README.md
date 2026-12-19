# Hearth

An independent chat and community application. Server in Rust.

Design and recon notes: [RECON_SPEC.md](RECON_SPEC.md). Read §8 (data model), §9
(architecture), §12 (authorization) and §13 (offline/reconnect) before changing anything
structural — several decisions there are deliberate departures from the obvious choice, and
each records why.

> **Status: Phases 0–8 of 11 complete, plus the background worker.** Accounts, spaces, rooms,
> messages, direct messages, threads, reactions, pins, read state, notifications, full-text
> search, file uploads and invites work over REST; a WebSocket gateway delivers them live with
> resume-after-disconnect; and roles, ranks, per-channel and per-shelf grants, blocking, an
> audit log and an explainable permission resolver are in place. Notifications are now drained by a worker, but there is **no transport** for
> them to go to — no email, no push — so delivery records what it would have sent and sends
> nothing; no phase of §15 specifies one. Gateway sessions are held **in process**, so resume
> works within one server and not across a restart or a second instance, and the in-process bus
> means you must run exactly **one** API instance. See
> [What each phase added](#what-each-phase-added) below, and §15 of the spec for the full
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
| `POST /v1/chats` | Open a chat. A 1:1 dedupes on a digest of its participants; a group does not. |
| `GET /v1/me/chats` | Your chats. A 1:1 you have blocked is omitted from **your** copy only. |
| `POST /v1/posts/:pid/thread` | Start a thread on a room message. One thread per post, enforced by index. |
| `GET /v1/channels/:cid/threads` | Threads of a room. A `members` thread you are not in is **absent**. |
| `PUT / DELETE /v1/channels/:cid/membership` | Follow or leave a thread; leave a chat. Self-follow does not reach a `members` thread. |
| `POST /v1/channels/:cid/members/:aid` | Add someone to a `members` thread or a group chat. |
| `GET /v1/search?q=` | Full-text search. Filters: `space_id`, `channel_id`, `author_id`, `has=attachment\|link`, `before`, `after`, `limit`, `cursor` |
| `GET /v1/posts/:pid/marks` | Reactions on a post, most used first, with whether you are one of them |
| `PUT / DELETE /v1/posts/:pid/marks/:emoji` | React, or take it back. **Adding a new emoji and joining an existing one cost different capabilities** |
| `GET /v1/posts/:pid/marks/:emoji/accounts` | Who reacted with one emoji |
| `GET /v1/channels/:cid/pins` | A channel's pinned posts |
| `PUT / DELETE /v1/channels/:cid/pins/:pid` | Pin or unpin. Needs `CH_PIN`; the post must be in that channel |
| `PUT /v1/channels/:cid/cursor` | Report your read position. Moves forward only, clamped to the head |
| `GET /v1/me/cursors` | Read position and mention badge per channel. Invisible channels omitted |
| `GET / PUT /v1/me/notify` | Your global notification preference |
| `PUT /v1/spaces/:id/notify` | Per-space override |
| `GET / PUT /v1/channels/:cid/notify` | Per-channel override, and what is actually in force plus which scopes set it |
| `GET /v1/me/blocks` | Accounts you have blocked. There is no reverse view, by design. |
| `PUT / DELETE /v1/me/blocks/:aid` | Block or unblock. Idempotent, and silent about whether the account exists. |
| `GET / POST /v1/spaces/:id/roles` | List and create roles. A new role is created at the **bottom** of the rank order. |
| `PATCH / DELETE /v1/spaces/:id/roles/:rid` | Edit or delete a role. The base role cannot be deleted. |
| `PUT /v1/spaces/:id/roles/order` | Reorder every non-base role, in one statement. Takes the whole order. |
| `PUT /v1/spaces/:id/members/:aid/roles` | Set a member's whole role set; the difference is what gets checked. |
| `GET / PUT /v1/channels/:cid/grants` | Read and write per-channel allow/deny rules. |
| `GET / PUT /v1/shelves/:sid/grants` | The same, on a shelf; its rooms inherit them live. |
| `GET /v1/channels/:cid/effective-caps` | The resolved capabilities **and the trace of how they were reached**. |
| `GET /v1/spaces/:id/audit` | Administrative history. Entries about rooms you cannot see lose their target. |
| anything else | 404 in the documented error envelope (spec §10.2). |

### Authorization

Capabilities resolve through one pure function, `hearth_domain::authz::resolve`, which takes a
context struct and performs no I/O. `hearth-api`'s `access` module is the only place that
gathers its inputs. All six steps of §12.3 are live: hard gates, the space base and role
union, owner and admin, shelf grants then channel grants, the mute clamp, and the implied
denials.

Within one scope, grants resolve in the documented order — base-role grant, then the
**union** of role denies and the union of role allows as a single step, then the grant naming
the account. So an allow at the role tier beats a deny at the role tier, and the member tier
beats every role. Earlier drafts of the spec inverted this (Divergence 2, rank-ordered); it
was reverted once first-party documentation showed the problem it solved was narrow. The
consequence is that resolution is order-independent, and a tier reduces to two masks.

Four rules worth knowing before reading the code:

- Not being able to see something returns `not_found`, never `cap_denied`. A denial would
  confirm the thing exists, which is the disclosure a private room prevents (§12.6). A ban is
  the single exception: the account already knows.
- `SPACE_ADMIN` grants every capability but does **not** bypass channel grants; only the owner
  does. That is a deliberate divergence from the documented precedent, argued in §12.3. The
  grant editor is the one route that resolves a channel *without* requiring `CH_VIEW`, so an
  admin who locks themselves out of a room can still repair it — it demands `GRANT_MANAGE`
  immediately, which is what stops the ungated lookup from disclosing anything.
- A **shelf** carries grants its rooms inherit live. A room's own grant overrides its shelf's
  for the bits it names and leaves the rest inherited. There is no synced/not-synced flag and
  nothing to drift, which is a deliberate simplification of the precedent's model.
- Nobody may grant a capability they do not themselves hold, whether by editing a role or
  writing a grant. Without that rule `ROLE_MANAGE` and `GRANT_MANAGE` would each be
  equivalent to every capability, since their holder could write one into a role and assign
  it to themselves.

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

Plus the **capability resolver**: one pure function, no I/O, built two phases earlier than
the spec scheduled it because the alternative was a throwaway gate. Steps 0, 1, 2, 4 and 5 of
§12.3 went live here; step 3, the grants, arrived in Phase 4.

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

### Phase 4 — Roles and grants

Permissions. Until now a space had exactly two kinds of account: the owner, who could do
everything, and everyone else, who got the base role.

| New function | What you can now do |
|---|---|
| `GET / POST /v1/spaces/:id/roles` | List and create roles, each with a colour, a rank and a capability set |
| `PATCH / DELETE /v1/spaces/:id/roles/:rid` | Edit or delete one. Capabilities are named (`CH_POST`), never numbers |
| `PUT /v1/spaces/:id/roles/order` | Reorder the whole hierarchy atomically |
| `PUT /v1/spaces/:id/members/:aid/roles` | Give and take roles. Send the whole set; the server checks what actually changes |
| `GET / PUT /v1/channels/:cid/grants` | Allow or deny capabilities in one room, per role or per account |
| `GET / PUT /v1/shelves/:sid/grants` | The same on a shelf — configure once, every room on it inherits |
| `GET /v1/channels/:cid/effective-caps` | Why someone can or cannot do something, step by step |
| `GET /v1/spaces/:id/audit` | Who changed what |

**The permission rule that surprises people.** Within a channel, role grants are *unioned*:
all denies together, then all allows together, allows last. So if a member holds a `Muted`
role denying `CH_POST` **and** another role that was explicitly allowed `CH_POST` in that
room, they can post. Rank does not break the tie.

This is the documented behaviour of the precedent, and earlier drafts of the spec deliberately
inverted it so the highest-ranked role would win. That inversion was reverted: the *space*
tier is allow-only, so a channel deny strips a capability granted there, which means the
ordinary way of muting someone — base role grants `CH_POST`, `Muted` role denies it on the
channel — works correctly. The surprise needs an operator to have granted a channel-level
allow to another role, and the grant naming the account directly always wins regardless.
Both behaviours are pinned by tests rather than left to be discovered.

**Other decisions worth knowing:**

- **A new role is created at the bottom of the hierarchy**, not the top. Creating at the top
  means the creator does not outrank what they just made, which would make `ROLE_MANAGE`
  useless to everyone except the owner.
- **Nobody can grant a capability they do not hold**, by any route. Otherwise `ROLE_MANAGE`
  alone would be equivalent to every capability.
- **Equal rank is not authority.** Two moderators at the same rank cannot act on each other.
- **A shelf's grants are inherited live, never copied.** A room overrides its shelf only for
  the capabilities it names. There is no sync flag, so there is nothing to fall out of sync.
- **`effective-caps` runs the same code path as the real check**, not a reimplementation. A
  trace that could disagree with the decision would be worse than no trace at all, and a test
  asserts the last step equals the answer.
- **A capability name the server does not know is an error**, never a silently-dropped zero.

**Three bugs this phase found in earlier phases**, all of them invisible until roles existed:

- `channel_access` resolved capabilities but never checked `CH_VIEW`, so any route that
  required no capability — reading a channel record, asking for effective capabilities —
  answered `200` for a room the caller could not see. The gate is now central, with one
  documented exception for the grant editor.
- `GET /v1/spaces/:id/rooms` returned **every** room in the space regardless of visibility.
  A hidden room leaked through a perfectly ordinary `200`, which is why those tests assert on
  response bodies and not status codes.
- Four room-management routes required `SPACE_EDIT` where the capability is `ROOM_MANAGE`, so
  `ROOM_MANAGE` granted nothing at all and `SPACE_EDIT` granted control of rooms. Nothing
  caught it in Phase 2 because only owners, who hold every capability, ever used those routes.

### Phase 5 — Chats and threads

The payoff for the one-table channel model. Direct messages and threads are `channel` rows of
a different `kind`, so posting, pagination, idempotency, the outbox, live delivery and resume
all work in them without a line of new code — the work was in **access**, which is genuinely
different for each kind.

| New function | What you can now do |
|---|---|
| `POST /v1/chats` | Open a direct message or a group chat of up to 16 |
| `GET /v1/me/chats` | List your conversations, most recently active first |
| `POST /v1/posts/:pid/thread` | Branch a discussion off a room message |
| `GET /v1/channels/:cid/threads` | List a room's threads |
| `PUT`/`DELETE /v1/channels/:cid/membership` | Follow or leave a thread; leave a group chat |
| `POST /v1/channels/:cid/members/:aid` | Bring someone into a members-only thread or a group |
| `GET`/`PUT`/`DELETE /v1/me/blocks[/:aid]` | Block and unblock |

**Opening the same 1:1 twice gives you the same conversation.** `chat_key` holds a SHA-256
digest of the sorted participant ids, so whichever side opens it, it is one channel. Group
chats are deliberately **not** deduped: two groups with the same members are two
conversations, which is what people expect of a group and not of a 1:1. For the same reason a
1:1 cannot be grown into a group — the digest covers the original pair, so the chat would
become reachable again as a "new" 1:1 while also being a group.

**A chat is unreachable from every space role, the owner's included.** It has no `space_id`,
so there is no role, grant, rank or ownership that can reach it. The test proves it the hard
way: the space owner holds every capability, both participants are members of their space, and
the owner still gets `not_found` on the channel, its history and its effective capabilities.

**A thread's access is its parent room's, re-checked on every read.** Threads are
**room-public** by default: anyone who can see the room can read and post, with no join step.
`channel_member` is a *participation* list — it routes notifications and is **not** an access
list, the opposite of a chat. The `'members'` mode narrows a thread to a named list, but it can
only ever narrow: parent-room `CH_VIEW` is re-checked at read time, so revoking someone's
access to a room takes their threads with it **instantly**, with no cleanup job, and a stale
`channel_member` row grants nothing. That is asserted directly — the test leaves the member in
the thread's member list while taking the room away.

**Posting in a thread needs `CH_POST_THREAD`, not `CH_POST`.** That is why they are separate
bits: a room can be announcement-only at the top level while discussion continues underneath
it. Posting also auto-follows (§12.5.1 path 2), inside the same transaction as the post — a
client that saw its own message appear and then missed the replies to it would be a bug nobody
could reproduce.

**Blocking is a chat-surface control and nothing more.** A block makes a 1:1 read-only in both
directions, keeps the history visible to both, and hides the conversation from the
**blocker's** list only — making it vanish for the blocked account would itself be the
disclosure. It never hides room posts: suppressing a member's messages in a shared room breaks
the conversation for everyone else, so that is moderation's job. It does not dissolve a group
chat either, because enforcing it there would let one participant silence another in front of
everybody. And a blocked account is **indistinguishable** from a privacy setting: trying to
open a chat with someone who has blocked you returns exactly what you get for an account id
that was never real — same code, same message, asserted by comparing the two responses field
by field.

**`READY` now carries your chats.** Without it a client would have to make a REST call before
it could subscribe to its own direct messages, on every single reconnect. A chat belongs to no
space, so `spaces` cannot imply it.

Two constraints added in migration `0005` and verified against the live database rather than
assumed: `ux_channel_root_post` allows one thread per post, so a double-click cannot split a
discussion across two threads; and a trigger refuses to hang a thread off anything but a room,
which the API reports as a 422 before the database ever sees it.

### Phase 6 — Reactions, read state and notifications

| New function | What you can now do |
|---|---|
| `PUT`/`DELETE /v1/posts/:pid/marks/:emoji` | React to a message, or take it back |
| `GET /v1/posts/:pid/marks[/:emoji/accounts]` | See the reaction row, and who is in it |
| `PUT`/`DELETE /v1/channels/:cid/pins/:pid` | Pin and unpin |
| `PUT /v1/channels/:cid/cursor`, `GET /v1/me/cursors` | Read position and unread badges, shared across your devices |
| `GET`/`PUT` notify at three scopes | Control what notifies you, globally, per space, per channel |

**Reacting splits into two capabilities.** Adding an emoji nobody has used yet costs
`CH_MARK_ADD`; piling onto one already there costs `CH_MARK_JOIN`. The split exists because
choosing *which* reactions appear sets a channel's tone in a way that joining an existing one
does not — so a room can let everyone pile on while reserving the first move. Which one you
are charged is read **inside** the insert's transaction, or two people adding the same new
emoji at once would both be charged the cheaper one.

**Read state is server-side and moves forward only.** The merge is `GREATEST` in SQL, not
read-modify-write, so two devices reporting concurrently cannot lose an update. A phone that
was offline for an hour reports a position behind the desktop's; taking the maximum means a
late report can't resurrect messages you've already read. The cost is honest: "mark as unread"
can't be a cursor write, and will need its own operation. A position past the channel head is
clamped, or every future message would arrive pre-read.

**Mentions are bracketed and id-based** — `@[uuid]`, `&[uuid]`, `#[uuid]`, and `@all`. A bare
`@` is prose: "email me @ work" pings nobody, and there is no escaping rule to learn. Using ids
rather than handles means a mention survives a rename, and a freed handle can't silently
redirect existing mentions at whoever registers it next. Mentions are extracted from the body
**server-side**, never taken from the client, so a client can't claim a mention the text
doesn't contain. `@all` and role mentions each cost a capability, and a body containing one
from someone without it is refused rather than silently stripped — quietly changing what
someone wrote is worse than telling them no.

**Muting suppresses delivery, not the badge.** A mention in a muted channel still increments
your count; it just doesn't try to reach you. Silencing a direct mention outright is the
notification failure people describe as the product being broken, whereas a badge you didn't
want is a mild annoyance. Level `none` is the stronger setting and stops both. This is Hearth's
own design — §6 of the recon half is entirely unobserved.

**Preferences inherit per field, not per row.** Global → space → channel, with the most
specific *set* value winning for each field independently. A channel preference that sets only
a mute does not reset your level or your suppressions. `GET /v1/channels/:cid/notify` returns
what is in force **and which scopes contributed**, for the same reason §12.7 exposes a
capability trace: "why am I not being notified" is otherwise unanswerable.

**A quoted message you may not see renders as unavailable** — no author, no body, no
timestamp, just the id you already had. A deleted post and one you lack access to are
deliberately indistinguishable, because telling them apart answers "did something exist here"
for someone not entitled to know.

**Notification delivery is a queue, and it is idempotent at production rather than only at
consumption.** `notify_job`'s primary key is (post, recipient), so a retried fan-out cannot
create a second job; workers claim with `FOR UPDATE SKIP LOCKED`, and marking one delivered
succeeds exactly once. Fan-out runs **after** the post commits — the author is waiting on their
message, not on everyone else's badge — and resolves `CH_VIEW` per recipient, because a badge
for a hidden room would disclose it just as surely as its name would.

Two things this phase found and fixed in the schema the spec specified: `notify_pref`'s three
preference columns were `NOT NULL` with defaults, which makes per-field inheritance impossible
to express — and dropping `NOT NULL` alone wasn't enough, because a `DEFAULT` survives it. And
that table has no primary key at all (the global scope stores a NULL `scope_id`), so an upsert
has to name its two *partial* unique indexes explicitly.

### Phase 7 — Search

| New function | What you can now do |
|---|---|
| `GET /v1/search?q=` | Search every message you can see, with filters and jump-to-context |

**The channel set is part of the query, not a filter on its results.** `store::search::search`
takes the visible channel ids as a **required argument** — there is no way to call it that
searches broadly and trims afterwards. That shape is the point: trimming after the fact leaks
through short pages and through counts that don't match what you were shown. The set is
resolved per query, batched per space, and threads resolve from their **parent room's** grant
rows rather than their own, because a thread carries no grants and reading its id would find
none and treat a locked-down room as wide open.

**There is no total hit count, on purpose.** A truthful total would be computed over the same
restricted set, so it tells you nothing you can't already see; an untruthful one is exactly the
oracle this rule exists to prevent. What comes back instead is `channels_searched` — your own
access surface. It explains why a search came back empty without describing anything you can't
reach, and a test adds an invisible room and asserts the number doesn't move.

**Search does not stem.** "run" will not match "running". The `tsvector` uses Postgres's
`simple` configuration, which is literal and language-agnostic. Picking `english` would stem
correctly for one language and wrongly for every other, and there's no per-space language
setting to pick from. Being uniformly literal is easier to explain than being right in English
and odd everywhere else — and it's asserted in a test, so nobody has to discover it.

**A query that looks like search syntax is just text.** `websearch_to_tsquery` is total: unlike
`to_tsquery` it never errors on malformed input, and the text is a bound parameter rather than
interpolated SQL. A test throws `&&`, `||!`, `:*`, unbalanced parens and a classic injection
string at it and asserts every one returns 200 with the table still standing.

**Pagination is an opaque cursor over (rank, created_at, id).** Rank alone ties constantly, so
the cursor carries all three and the comparison is lexicographic. Offset pagination would skip
or repeat rows whenever someone posts mid-scroll — which is exactly when people search. The
cursor isn't signed, because it encodes a position rather than any authority, and every result
it leads to is re-authorized on the next request.

Quoted phrases work (`"quick brown"` matches only adjacent words), excerpts come back with
matches wrapped in `<mark>`, and each hit carries its `seq` so a client can jump straight to
`?around=<seq>` in the channel.

Also dropped a redundant index Phase 6 had added: `ix_mark_post_emoji` was byte-for-byte
identical to an index 0001 already created, and the comment justifying it was wrong about what
that index covered. Found while checking whether this phase's own indexes already existed —
one of them did.

### Phase 8 — Media

| New function | What you can now do |
|---|---|
| `POST /v1/uploads` | Reserve an asset id and get a short-lived signed upload target |
| `PUT /v1/uploads/:grant` | Send the bytes. Authorized by the grant, not by a session |
| `GET /v1/assets/:id` | An asset's type, size, digest, dimensions and scan state |
| `GET /v1/assets/:id/bytes?sig=` | The file itself, via a 15-minute signed URL |
| `attachment_ids` on a post | Attach up to 10 of your own uploads to a message |

**The bytes decide what a file is.** Neither the `Content-Type` header nor the filename is
evidence — both are attacker-supplied on every upload. The server reads magic bytes and stores
the type it found; a declared type that disagrees is a **rejection**, not a silent correction,
because a client that thinks it uploaded a PNG shouldn't find something else under its name.
There is no filename parameter on the accept path at all, so a future caller can't pass one for
it to consider.

**Nothing decodes an untrusted image.** Dimensions are read out of header fields — PNG's IHDR,
GIF's little-endian pair, WebP's three sub-formats, and a bounded walk of JPEG's marker chain.
Image decoders are among the most reliably memory-unsafe code in common use, and the server has
no reason to run one. That's why there's no `image` dependency, and why the tests throw
truncated and self-referential headers at the readers rather than only well-formed files.

**`scan_state` is a real gate, and it is not a virus scanner.** Calling an asset `clean` means
it passed the checks that exist: the stored bytes still match the digest recorded for them, and
the type still matches the bytes. Nothing looks for malicious content, and dressing that up in
a field named `scan_state` would be worse than the gap. An attachment whose asset is `pending`
or `rejected` is **absent** from a post rather than present-and-marked — a placeholder would
tell a reader that a file exists and is being checked, which is information about content that
may yet be refused.

**"Presigned" is a typed token, not a new secret.** An upload or delivery grant is a signed
statement that one account may do one operation on one asset until a deadline — exactly what a
presigned S3 URL is, with our signature instead of the provider's. It reuses Phase 1's typed-JWT
discipline, so a media grant carries no `sid` and **cannot authorize an API request**, and a
session token cannot sign a download. Both directions are tested. The asset id is checked
*inside* verification rather than by each call site afterwards, because a grant for asset A
presented on a request for asset B is the whole attack.

**A signed URL is re-checked when it is used.** Access can be revoked during a 15-minute
window, and a URL that outlives the access it was issued under is the hole signed URLs get
blamed for. Delivery re-resolves the asset's reachability and its scan state on every request.

**An upload you haven't attached is private to you.** Otherwise uploading would be a way to host
arbitrary bytes for anyone holding the id. Once attached, it becomes readable to whoever can
view a channel it appears in — and invisible again to everyone else.

Delivery sets `nosniff`, `Content-Disposition: attachment` for everything but images,
`Cache-Control: private` so a shared cache can't serve one account's bytes to another, and a
`default-src 'none'; sandbox` policy. Text is deliberately **not** inline-safe: a browser that
sniffs it as HTML executes it.

Two ordering choices worth knowing: the blob is written **before** the row, because the reverse
leaves a row claiming bytes that don't exist — a confident 404 for something the database calls
clean — while this order can only leave unreferenced garbage. And attachment rows commit **in
the post's own transaction**, so a post can't mention a file that isn't there and an attachment
can't point at a rolled-back post.

### After Phase 8 — a dropped hand-off, fixed

Being **@-mentioned in a thread now adds you to it**, which the spec has specified since Draft 2
and which nothing implemented. Phase 5 declared it as waiting on Phase 6's mention extraction;
Phase 6 built the extraction and never wired this up, and didn't note the omission either. An
audit of what was left found it.

The three negative rules are tested as hard as the positive one, because this is the kind of
feature whose failure mode is a security hole rather than a missing convenience:

- **A mention cannot get you into a private thread.** In a `members`-access thread the
  participation list *is* the access list, so if a mention added people, anyone who could post
  in the parent room could let themselves in by naming themselves.
- **A mention doesn't add someone who can't see the parent room.**
- **`@all`, role mentions and reply pings add nobody.** A broadcast resolving to a membership
  insert would turn one post into an unbounded write.

### Not implemented yet

| Phase | What is missing |
|---|---|
| 9 | Part-built. The behaviour is in place and tested (see below); the §14 identity is not — no original wordmark or icon, no icon set with its licence recorded, no `THIRD_PARTY.md`. Sign-in is not built, so the client cannot yet reach a live server, and the timeline is not virtualized. |
| 10 | Hardening: rate-limit tuning, fuzzing, a 10k-connection load test, backup and PITR drill, retention jobs, an accessibility audit, a threat model. Also the `utoipa` annotations, since no OpenAPI document exists yet. |

Not tied to a phase, and each stated where it lives in the code rather than only here: there is
**no notification transport** (the worker records what it would have sent), gateway sessions are
held **in process** so resume does not survive a restart or reach a second instance, the
in-process bus means exactly **one** API instance, and there is no licence file at all (GitHub looks for `LICENSE`), which legally means all
rights reserved despite the `## Licence` heading below.

### After invites — the web client (Phase 9, part-built)

`clients/web`: TypeScript and React, chosen in §16 Q6. 155 tests, run with `npm test`.

The hard part of this phase is not rendering — it is that a write survives a hard quit and
arrives exactly once, in order, when the network comes back. So the logic lives in plain
modules under `src/store` and `src/gate` with every dependency injected, and the two hardest
done-criteria are **tests, not a demo script**:

- three posts composed with no network, drained against a recording server, arriving in the
  order typed with exactly three confirmed posts and no duplicates;
- the same drain interrupted after the first send, the database closed and reopened — which is
  what a reload does — and the remaining two delivered in order under their original
  idempotency keys, with the first never re-offered.

Both were checked by breaking them on purpose: making a stalled entry skip instead of stopping
fails four tests, and draining newest-first fails six.

**Two mirrors of Rust, both guarded.** The capability bitset crosses the wire as a decimal
string and the gateway's ops cross as bare integers, so the client needs its own copy of each.
`caps.drift.test.ts` and `protocol.drift.test.ts` parse `caps.rs` and `gate.rs` and fail on any
disagreement in either direction — verified by removing a capability and by giving one the
wrong bit. A wrong op number is the worse failure: it misroutes frames rather than erroring.

**Accessibility is a gate, per §14, so it is computed.** `contrast.test.ts` parses
`tokens.css` and checks all fourteen foreground/background pairs against WCAG 2.2 AA in both
light and dark — 33 assertions, including a check that the ratio function agrees with WCAG's
own reference values, so a broken implementation cannot pass everything silently.

**A ninth degraded state.** §13.5's table has eight rows, but §13.2 names three terminal close
codes and the table supplies copy for only two of them; 4409 had none. It is not folded into
`access_lost`, which says "kicked, banned, or room deleted" — telling someone they lost access
when they merely opened the app elsewhere would be false, and the remedy differs. Added as
`superseded`.

**A correction.** §16 Q6 said the API client would be generated from the `utoipa` OpenAPI
schema, and §9.2's table said OpenAPI was "generated from the handlers, so it cannot drift".
Neither was true: there are no `#[utoipa::path]` annotations, no `OpenApi` document and nothing
served. Wire types are hand-written for the endpoints the client uses, and both claims are
corrected in the spec.

Also outstanding: the observation session of §7.6 — **128 observations still pending, none
recorded**. Four were settled from first-party documentation on 2026-12-17 (§0.6 S6–S10)
rather than by observation, and are tagged `[DOC]` accordingly. Phases 0–3 never needed any of
them, and Phases 4 and 5 shipped without them — the one question that mattered, whether to
keep Divergence 2, was settled from documentation instead (see below). The §3 markers on
direct messages were **not** needed for Phase 5 either: every rule it implements comes from
§12.5, which is Hearth's own design, not from anything observed. Phase 9 still needs §6.2
whole. Pass 3 is written up as an executable runbook in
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
| `hearth-worker` | Background jobs: event publishing, notification drain, asset scanning. Library plus a binary. |
| `hearth-media` | Uploads and delivery. **Phase 8.** |
| `hearth-testkit` | Fixtures and doubles, shared across crates. |

## Licence

AGPL-3.0-or-later. Provisional — see spec §14 on branding, which is also provisional:
"Hearth" has no trademark clearance behind it.

### After Phase 8 — the background worker

Phases 0–8 left three things enqueued and nothing consuming them. `hearth-worker` is the
consumer: a library of jobs plus a binary, about 1,590 lines, 16 tests.

| New function | What it does |
|---|---|
| `OutboxPublisher` | Publishes committed events from the durable log. **This is the one that mattered.** |
| `NotificationDrain` | Claims from `notify_job`, delivers, defers on failure, drops after 8 attempts |
| `AssetScanner` | Re-reads stranded `pending` assets from storage and settles them `clean` or `rejected` |
| `Runtime` | Runs each job on its own task and interval, with idle/busy pacing and graceful shutdown |
| `hearth-worker` binary | For running the jobs as a separate process against a shared bus |

**The gap the publisher closes.** The API appends **25 event kinds** to the event log, and
exactly one of them — `post.created` — was ever published to the bus. A connected client saw
new messages instantly and learned about a reaction, a pin, a deletion, a role change or a new
member only when it next reconnected and resumed. All 25 are now delivered live.

**Why there are still two publish paths.** Posting keeps its inline publish, because it is the
hot path and a chat message should not wait for a polling interval. Running both naively would
deliver every post **twice**, so a successful inline publish advances the outbox watermark and
the worker skips it. That advance is **conditional on being contiguous** (`published_seq =
seq - 1`), which is the whole subtlety: publishes happen after commit and two concurrent posts
in one channel can finish in either order, so an unconditional advance could mark an
unpublished event delivered forever. An out-of-order inline publish therefore records nothing
and leaves the stream to the worker — costing a duplicate, which at-least-once delivery already
requires clients to tolerate, rather than a lost event, which it does not. Both guards have
tests that were **confirmed to fail without them**.

**No notification transport exists, and the code says so.** `RecordingDeliverer` logs ids —
never message text, which belongs to the conversation and not to an operator's log — and
reports that nothing was sent. It is not a stub for missing work; it is the correct behaviour
for a deployment with no transport configured. The claim/deliver/defer protocol it exercises is
real, so adding email or push later plugs into something that has been run rather than only
designed.

**The worker runs in the API process by default.** With the in-process bus a separate worker
would publish into a void — the gateway holding the subscribers is in the API process — so it
would mark events published and deliver them to nobody, with healthy-looking logs. The
`hearth-worker` binary therefore **refuses to start** without a Redis URL and points you at the
API binary instead.

**Deliberately not built: destructive jobs.** Event-log partition retention (§8.6 D9) and
orphaned-blob collection would both delete user data on a timer. They are the jobs most likely
to be wrong in a way nobody notices until the data is gone, and neither is needed for anything
to work.

### After the worker — invites

The last unimplemented piece of the REST surface. The `invite` table has existed since
migration 0001 and the capability bits since §8.5, but **no phase of §15 ever claimed it**:
Phase 2's notes said invites were "Phase 7", Phase 7 turned out to be search, and the hand-off
was never picked up. Five endpoints, 32 tests.

| New function | What you can now do |
|---|---|
| `POST /v1/spaces/:id/invites` | Mint a code, optionally pointing at a room, with a use limit and a lifetime |
| `GET /v1/spaces/:id/invites` | List invites — **your own** with `INVITE_CREATE`, everyone's with `INVITE_MANAGE` |
| `GET /v1/invites/:code` | Preview a space **without an account**, as an invite link must allow |
| `POST /v1/invites/:code/accept` | Join, counting one use |
| `DELETE /v1/invites/:code` | Revoke your own, or anyone's with `INVITE_MANAGE` |

**`max_uses` is exact, not approximate.** Accepting takes a `SELECT ... FOR UPDATE` row lock on
the invite before deciding whether there is room, so concurrent accepts of the last seat
serialize. The test for it fires eight accounts at a two-use invite and asserts that exactly
two get in and six are told it is used up — and it is **multi-threaded on purpose**, because
the first version passed with the lock deliberately removed. `#[tokio::test]` is
single-threaded, so the "concurrent" requests never actually overlapped and the test proved
nothing.

**Codes are built to be retyped.** Ten characters of Crockford base32 — digits and letters less
`I`, `L`, `O` and `U` — drawn five bits at a time from the system CSPRNG, so every symbol is
equally likely regardless of how the alphabet is later edited. On the way back in, case,
spaces and hyphens are ignored and `I`/`L` fold to `1`, `O` to `0`. **`U` does not fold onto
`V`**: it is excluded deliberately, so guessing what it meant would turn one mistyped
character into a different *valid* code.

**A malformed code is `not_found`, not a validation error.** The code is the only secret an
invite has, so answering "that is not a well-formed code" would let someone narrow the search
space without ever guessing a real one.

**Expired, revoked and exhausted are told apart.** All three are `410 Gone` with a `reason`.
Holding the code already proves somebody shared it, so distinguishing them leaks nothing, and
"ask for another one" and "someone took this away" are different things to be told. Revocation
is reported ahead of expiry when both are true, since the deliberate act is the useful answer.

**An invite satisfies `invite_only` but not `verified_email`.** The latter is a fact about the
account rather than about reachability, so a code must not bypass it or the gate is decorative.
This also closed a Phase 2 inconsistency: `/join` had been refusing *every* non-open gate
because neither could be satisfied, which would have left two behaviours for one rule. It now
enforces `verified_email` properly too.

**The audit log records invites without recording a usable code** — a four-character prefix, so
somebody holding `AUDIT_VIEW` but not `INVITE_CREATE` cannot lift a live invite out of the log
and hand it round.
