# RECON_SPEC.md — "Hearth"

An independent chat and community application. Original branding, original data model,
original UI. Discord is referenced only as a source of *publicly documented* behavior and
(pending) *publicly visible* behavior observed in a first-party test account.

- **Status:** Draft 16 — recon framework + design, **approved at Draft 2 on 2026-12-17**.
  Phases 0–8 of §15 are implemented, plus the background worker and invites. Phase 9 is part-built: the client's behaviour is in place and tested, its §14 identity and sign-in are not. Phase 10 has not started. Later drafts record what the
  implementation forced; see the change log in §17.
- **Date:** 2026-12-06, last revised 2026-12-18
- **Observation status:** **128 pending-observation markers, none recorded.** (Spelled out
  rather than quoted, because quoting the marker here would make this line match its own
  grep.) No observation
  session has been run. Four items were settled from first-party documentation instead
  (§0.6 S6–S10) and are tagged `[DOC]`. Re-derive the count with the grep in §7.2 rather
  than trusting this line.
- **Target language/stack:** Rust (server), details in §9–§15

---

## 0. Scope, method, and evidence rules

### 0.1 What this document is

Two halves:

1. **§1–§7 — Recon.** A structured record of the visible flows and states of a mature
   community-chat product, used only to understand *the problem space* (what states exist,
   what transitions are possible, what errors users hit). Every statement carries an
   evidence tag.
2. **§8–§16 — Design.** An original data model, a documented Rust architecture,
   authorization rules, offline/reconnect behavior, and a phased MVP plan.

### 0.2 Evidence tags

Every factual claim in §1–§7 is tagged. No claim is untagged.

| Tag | Meaning | How it may be obtained |
|---|---|---|
| `[OBS]` | **Observed.** Publicly visible behavior seen in the UI during a session the user drives with their own test accounts. | Screenshots / screen reading of the user's own session only. |
| `[DOC]` | **Official public documentation.** Statement supported by a cited public Discord developer-docs page. | Fetched public URL, cited inline. |
| `[INF]` | **Inference.** A reasoned conclusion from `[OBS]`/`[DOC]`, or from general knowledge of how chat systems work. Explicitly *not* verified. | Reasoning, stated. |
| `[UNK]` | **Unknown.** Could not be confirmed by permitted means, or would require prohibited methods. | Left unknown deliberately. |

### 0.3 Current evidence state — read this before trusting §1–§7

**No observation session has been run.** This draft therefore contains:

- `[DOC]` facts, grounded in two public pages fetched on 2026-12-06 (see §0.6).
- `[INF]` and `[UNK]` entries.
- **Zero `[OBS]` entries.** Every `[OBS]` slot below reads `[OBS] PENDING` and names the
  exact thing to look at. Filling them is §7.6's checklist and requires you to drive your
  own test accounts.

This is deliberate. Writing plausible-looking `[OBS]` facts from memory would make the
spec untrustworthy in exactly the places it is supposed to be trustworthy.

### 0.4 Permitted methods

- Watch publicly visible UI behavior in **your own test accounts**, with you driving
  sign-in. Read on-screen text and state.
- Read **official public documentation** at `docs.discord.com/developers` and other
  first-party public pages.
- Record only structural facts: what inputs exist, what outputs appear, what state
  changes, what error text classes appear.

### 0.5 Prohibited methods — not used, and not to be used later

Per your instruction, and reaffirmed as a standing constraint on this project:

- No inspecting, unpacking, or decompiling Discord binaries, desktop app bundles, or
  shipped JavaScript.
- No accessing other people's accounts, servers, or direct messages.
- No capturing, storing, or reusing credentials, cookies, or session tokens.
- No intercepting, proxying, recording, or replaying network traffic.
- No probing undocumented endpoints, and no calling documented endpoints to map behavior
  beyond what the UI shows.
- No bypassing access controls, rate limits, or client-side gating.
- No copying Discord's name, logo, artwork, icons, sounds, copy text, or exact visual
  design. No "pixel-matching". Layout *concepts* that are industry-standard (a sidebar, a
  message list, a composer) are used; Discord's specific visual identity is not.
- No private user data in this repository. Test-account display names, IDs, avatars, and
  message contents are not to be recorded here; only *shapes* of data.

### 0.6 Sources fetched for this draft

| # | URL (final) | Fetched | Used for |
|---|---|---|---|
| S1 | `https://docs.discord.com/developers/topics/permissions` | 2026-12-06 | §5 permission model `[DOC]` |
| S2 | `https://docs.discord.com/developers/events/gateway` | 2026-12-06 | §6, §13 connection lifecycle `[DOC]` |
| S3 | `https://docs.discord.com/developers/events/gateway-events` | 2026-12-06 | §13 resume/replay `[DOC]` |
| S4 | `https://docs.discord.com/developers/topics/opcodes-and-status-codes` | 2026-12-06 | §13 close-code taxonomy `[DOC]` |
| S5 | `https://docs.discord.com/developers/reference` | 2026-12-06 | §8.2 ID design `[DOC]` |
| S6 | `https://support.discord.com/hc/en-us/articles/206141927` | 2026-12-17 | §5.1 resolution order, **first-party** `[DOC]` |
| S7 | `https://support.discord.com/hc/en-us/articles/10543994968087` | 2026-12-17 | §5.2 three-state control, capability wording `[DOC]` |
| S8 | `https://support.discord.com/hc/en-us/articles/206143877` | 2026-12-17 | §5.2 hidden-channel presentation `[DOC]` |
| S9 | `https://support.discord.com/hc/en-us/articles/206029707` | 2026-12-17 | §5.2 editor structure, category syncing `[DOC]` |
| S10 | `https://support.discord.com/hc/en-us/articles/360055709773` | 2026-12-17 | §5.2 role-preview feature `[DOC]` |

`https://discord.com/developers/docs/...` URLs 301-redirect to `docs.discord.com/developers/...`.

**Scope caveat, important — and narrowed on 2026-12-17.** S1–S5 are the **developer
documentation for third-party apps and bots** — they specify the public API and the app-facing
gateway. They do **not** describe how Discord's own first-party client works. A statement
tagged `[DOC]` from S1–S5 is therefore a fact about *the documented app platform*, not about
the product's internals or its client behavior; anywhere this file reasons from one to a
product design choice, that step is an `[INF]`.

**S6–S10 are different in kind.** They are the public help centre: **first-party documentation
of the first-party client**, written for the people who operate communities. Where S6–S10
describe client behavior, the caveat above does not apply — that is the client being described
by its own vendor. S6 is especially load-bearing: it states the channel-permission resolution
order *independently of S1*, in end-user terms, and the two agree. The permission model is
therefore no longer an app-platform fact that we are extrapolating from; it is documented
client behavior.

**Counter-caveat on S6–S10: age.** The help centre stamps each article with an update date.
S6 and S7 are stamped ~4 years old, S8 ~6 years, S10 ~1 year. They describe *intended*
behavior at the time of writing. A help article is evidence of what the vendor says the
product does, which is weaker than watching it do so — so anywhere one of these is the sole
basis for a design decision, the observation that would confirm it is still worth running, and
is still listed as such.

Caveat on S1–S3: those fetches returned partially model-extracted text rather than fully
verbatim pages. Flag names, numeric values, and the evaluation order quoted below should be
re-checked against the live pages before any of it is treated as settled. Marked `[DOC?]`
where that risk is material.

### 0.7 REA usage

REA tooling is available in this session. Under §0.5 it is **not** used against Discord
artifacts at all — not for binaries, not for shipped scripts, not for network captures.
Its only sanctioned use on this project is observing publicly visible behavior of a session
you drive, and later, inspecting **our own** builds (e.g. checking our own binary for
leaked symbols, auditing our own release exposure). Nothing in §1–§7 was produced with it.

---

## 1. Account sign-in and profile

### 1.1 Sign-in

**Inputs** `[INF]`
- Identifier: email address or phone number, or a QR-code login from an already-signed-in
  device.
- Secret: password.
- Second factor when enabled: TOTP code, SMS code, backup code, or hardware key.

**Outputs / state changes**

| Item | Evidence |
|---|---|
| Entry fields present on the sign-in screen, and their exact labels | `[OBS] PENDING` |
| Whether identifier and password are on one screen or two | `[OBS] PENDING` |
| What appears after a correct password when 2FA is on | `[OBS] PENDING` |
| Whether a successful sign-in from a new device triggers an email or in-app notice | `[OBS] PENDING` |
| Session persistence across app restart | `[OBS] PENDING` |
| Whether a "remember me" / trusted-device option exists | `[OBS] PENDING` |
| Sign-out behavior, and whether other sessions are listed and revocable | `[OBS] PENDING` |
| Rate limiting after repeated failed attempts, and the message class shown | `[OBS] PENDING` |
| CAPTCHA appearance conditions | `[UNK]` — not probed; probing would mean deliberately triggering bot detection. |
| Password hashing, token format, token lifetime, refresh mechanics | `[UNK]` — not observable from the UI; would require token capture (prohibited). |

**Visible error cases**

| Case | Expected visible result | Evidence |
|---|---|---|
| Unknown identifier | Generic "login or password is incorrect" class of message | `[OBS] PENDING` |
| Wrong password | Same generic message (identifier existence not disclosed) | `[OBS] PENDING` — worth confirming; it is a real security property. |
| Wrong 2FA code | Field-level invalid-code error, retry allowed | `[OBS] PENDING` |
| Account disabled / suspended | Dedicated state, distinct from a credential error | `[OBS] PENDING` |
| Offline at sign-in time | Connection-error state, not a credential error | `[OBS] PENDING` |

`[INF]` The generic-message pattern is standard anti-enumeration practice and is what our
design will do regardless (§12.1).

### 1.2 Profile

**Fields a user can see and change** `[INF]`
- Account-level: username / handle, display name, avatar, banner, "about me" text, pronouns
  field, accent color, linked connections, status (online / idle / do-not-disturb /
  invisible), custom status text with optional expiry.
- Per-community: a nickname and, in current builds, a per-community profile (separate
  avatar/bio) available to paid accounts. `[UNK]` whether per-community avatars are
  available on a free test account.

| Item | Evidence |
|---|---|
| Which profile fields exist on the edit screen, and their character limits | `[OBS] PENDING` |
| Whether handle and display name are separate fields | `[OBS] PENDING` |
| Handle uniqueness and allowed character set, from the inline validation message | `[OBS] PENDING` |
| Whether changing the handle is rate-limited, and the message shown | `[OBS] PENDING` |
| Whether a nickname set in one community is visible in another | `[OBS] PENDING` |
| What another test account sees when it opens your profile | `[OBS] PENDING` |
| Status propagation latency to a second signed-in test account | `[OBS] PENDING` |
| Whether "invisible" is distinguishable from offline by the other account | `[OBS] PENDING` |
| Avatar upload size/format limits and the rejection message | `[OBS] PENDING` |

**Visible error cases** `[OBS] PENDING` — handle already taken; handle contains a disallowed
character; display name over the limit; avatar file too large; avatar rejected for content;
rate-limit on repeated changes.

**Not recorded here:** any actual handle, display name, email, avatar image, or profile text
from the test accounts.

---

## 2. Communities and text channels

Terminology note: the product under observation calls these "servers" (API: "guilds") and
"channels". Our product uses **Spaces** and **Rooms** (§8.1). Observation notes below use the
neutral words *community* and *channel*.

### 2.1 Community lifecycle

**Create** `[INF]` inputs: name, optional icon, optional template choice, optional
"what is this community for" questionnaire. Output: a new community the creator owns, with a
default channel set, appearing in the left rail.

| Item | Evidence |
|---|---|
| Exact fields on the create flow, and which are required | `[OBS] PENDING` |
| What default channels and categories a fresh community has | `[OBS] PENDING` |
| Name length limits and the error at the boundary | `[OBS] PENDING` |
| Whether the creator gets a distinct owner marker in the member list | `[OBS] PENDING` |
| Community count cap per account, and the message at the cap | `[UNK]` — would require creating many communities; not worth it, and plausibly abusive. |

**Join** `[INF]` via invite link or code; possibly gated by a rules-acceptance screen, a
membership-screening questionnaire, or a verification level that requires a verified
email/phone or an account-age threshold.

| Item | Evidence |
|---|---|
| Invite creation UI: expiry options, use-count options, default values | `[OBS] PENDING` |
| What an invite preview shows before joining (name, icon, member counts) | `[OBS] PENDING` |
| The rules-acceptance / screening screen, if the test community enables it | `[OBS] PENDING` |
| Expired-invite state and its message | `[OBS] PENDING` |
| Revoked-invite state, and whether it differs visibly from expired | `[OBS] PENDING` |
| Invite to a community the account is banned from | `[OBS] PENDING` |
| Already-a-member invite behavior (does it just open the community?) | `[OBS] PENDING` |

**Leave / kick / ban** `[INF]` leaving is self-service with a confirmation; kick removes
membership but allows rejoin with a new invite; ban removes membership and blocks rejoin.

| Item | Evidence |
|---|---|
| Leave confirmation copy and whether owner-leave is blocked | `[OBS] PENDING` |
| What the kicked account sees at the moment of the kick (if signed in) | `[OBS] PENDING` |
| What the banned account sees when trying the invite again | `[OBS] PENDING` |
| Whether a kick/ban leaves the member's past messages in place | `[OBS] PENDING` |
| Whether kick/ban generates a visible system message in a channel | `[OBS] PENDING` |

### 2.2 Channel structure

`[INF]` Channels live in a community, optionally grouped under collapsible categories,
ordered by an explicit position. Channel kinds visible in a standard community include text,
voice, announcement, forum, and stage; threads hang off a text channel.

| Item | Evidence |
|---|---|
| Channel kinds offered in the create-channel dialog | `[OBS] PENDING` |
| Whether categories can nest more than one level | `[OBS] PENDING` |
| Reordering mechanics (drag) and whether order is per-member or global | `[OBS] PENDING` |
| Channel name normalization (case, spaces → separator) as typed | `[OBS] PENDING` |
| Name length limit and boundary error | `[OBS] PENDING` |
| Topic/description field, its limit, and where it is displayed | `[OBS] PENDING` |
| Slow-mode option granularity, and the visible state when throttled | `[OBS] PENDING` |
| Age-restricted channel gate and its confirmation screen | `[OBS] PENDING` |
| What a member without view access sees (channel absent vs. visible-but-locked) | `[OBS] PENDING` |
| Channel delete confirmation, and whether message history is recoverable | `[OBS] PENDING` |

`[DOC]` (S1) On permission inheritance between a category and its channels: a child channel
is **synced** with its category while its permission overwrites match the category's; this
is described as syncing rather than live inheritance. `[DOC?]`

`[DOC]` (S1) Threads inherit the parent channel's permissions with one documented exception:
the send-messages capability is not inherited; posting in a thread is governed by a separate
`SEND_MESSAGES_IN_THREADS` flag, while seeing any thread requires `VIEW_CHANNEL`. `[DOC?]`

`[INF]` That exception exists so a channel can be made read-only at the top level while
still allowing discussion in threads. Our design handles the same need differently and more
simply (§12.4) rather than copying the special case.

---

## 3. Direct messages between test accounts

**Inputs** `[INF]` a DM is opened by selecting a user from a member list, a profile, a search,
or an existing DM entry in a dedicated DM rail. A group DM is created by adding further
recipients to a DM, up to a cap.

| Item | Evidence |
|---|---|
| Entry points that open a DM | `[OBS] PENDING` |
| Whether sending the first DM requires an existing relationship | `[OBS] PENDING` |
| What happens when the recipient's privacy settings block DMs from non-friends | `[OBS] PENDING` |
| Whether the DM appears in the recipient's rail before they read it | `[OBS] PENDING` |
| Group-DM recipient cap, and the message at the cap | `[OBS] PENDING` |
| Whether closing a DM deletes history or only hides the entry | `[OBS] PENDING` |
| Whether a blocked account's DM is delivered, hidden, or rejected | `[OBS] PENDING` |
| Friend-request states (none / outgoing / incoming / friends / blocked) and transitions | `[OBS] PENDING` |
| Typing indicator presence and roughly how long it persists | `[OBS] PENDING` |
| Read-state behavior: does the sender see a read receipt? | `[OBS] PENDING` — `[INF]` no read receipts in this product class; worth confirming, because it is a product decision we must make too. |

**Visible error cases** `[OBS] PENDING` — DM blocked by recipient settings; DM to a blocked
account; DM to a deleted account; attachment too large; rate limit on rapid sends.

`[UNK]` Any server-side storage, retention, or encryption property of DMs. Not observable;
not to be probed. Our own choices are stated in §12.5 and are made on first principles, not
by imitation.

**Not recorded here:** message contents exchanged between the test accounts.

---

## 4. Messages, replies, reactions, and search

### 4.1 Sending a message

**Inputs** `[INF]` text body with inline markup (bold, italic, strikethrough, inline code,
code fences, block quote, spoiler, link), mentions of users / roles / channels, custom and
Unicode emoji, file attachments, and an optional reply reference.

| Item | Evidence |
|---|---|
| Composer affordances actually present (upload, emoji, sticker, GIF, poll, etc.) | `[OBS] PENDING` |
| Message length limit, and the visible counter/error at the boundary | `[OBS] PENDING` |
| Markup set that renders, confirmed one by one | `[OBS] PENDING` |
| Optimistic local echo: does the message appear before server acknowledgement? | `[OBS] PENDING` — directly informs §13.3. |
| Pending vs. sent vs. failed visual states | `[OBS] PENDING` |
| Failed-send affordance (retry / delete) | `[OBS] PENDING` |
| Attachment count and size limits, and the rejection message | `[OBS] PENDING` |
| Edit flow, and whether an edited marker is shown | `[OBS] PENDING` |
| Edit time window, if any | `[OBS] PENDING` |
| Delete flow, confirmation, and what remains in place of the message | `[OBS] PENDING` |
| Pin flow, pin cap, and whether pinning emits a system message | `[OBS] PENDING` |
| Ordering of messages sent in quick succession from two accounts | `[OBS] PENDING` — informs §8.2's ordering choice. |

### 4.2 Replies

`[INF]` A reply carries a reference to one earlier message, renders a compact quote of it
above the body, and by default pings the referenced author with an option to suppress that
ping.

| Item | Evidence |
|---|---|
| Reply affordance and the rendered reference block | `[OBS] PENDING` |
| The suppress-mention toggle, and its default | `[OBS] PENDING` |
| Clicking a reply reference — does it jump and highlight? | `[OBS] PENDING` |
| Reply to a message that is later deleted | `[OBS] PENDING` |
| Reply across a channel boundary, if allowed at all | `[OBS] PENDING` |
| Whether replies nest (reply-to-a-reply chains) or stay flat | `[OBS] PENDING` |

### 4.3 Reactions

`[INF]` A reaction is (message, emoji, user). Identical emoji aggregate into one chip with a
count; the chip is a toggle for the viewer; hovering reveals who reacted.

| Item | Evidence |
|---|---|
| Add / remove by clicking the chip, and the viewer's own-reaction styling | `[OBS] PENDING` |
| Distinct-emoji cap per message, and the error at the cap | `[OBS] PENDING` |
| Reactor list display, and whether it truncates | `[OBS] PENDING` |
| Custom emoji from another community — allowed, and what if not | `[OBS] PENDING` |
| Propagation latency to the second test account | `[OBS] PENDING` |
| "Remove all reactions" moderation action and its permission | `[OBS] PENDING` |

`[DOC]` (S1) Adding a *new* reaction to a message is governed by `ADD_REACTIONS`; the docs
note that this permission does **not** apply to reacting with an emoji already present on the
message. `[DOC?]`

`[INF]` That split lets a locked-down channel allow agreement with existing reactions without
allowing new ones. We adopt the idea but as one explicit capability pair (§12.3), documented
rather than implicit.

### 4.4 Search

`[INF]` Search is scoped to a community or to DMs, with structured filters (author, mentions,
channel, has-attachment/link/embed, before/during/after date, pinned) plus free text, and
results are ranked or sorted newest-first with a jump-to-context action.

| Item | Evidence |
|---|---|
| Filter keys actually offered in the search UI | `[OBS] PENDING` |
| Default scope and whether it can be widened to all communities | `[OBS] PENDING` |
| Result ordering, and whether it is switchable | `[OBS] PENDING` |
| Jump-to-message from a result, and whether context loads around it | `[OBS] PENDING` |
| Whether results respect current channel visibility | `[OBS] PENDING` — important: our §12.6 requires it, and it is a correctness property worth seeing. |
| Indexing lag for a message just sent | `[OBS] PENDING` |
| Empty-result state and its copy | `[OBS] PENDING` |
| Behavior for very short queries, CJK input, and emoji-only queries | `[OBS] PENDING` |
| Rate limiting on rapid repeated searches | `[OBS] PENDING` |
| Whether a deleted message leaves the index immediately | `[OBS] PENDING` |
| Search engine, tokenizer, ranking function | `[UNK]` — not observable; not to be probed. |

---

## 5. Roles and channel permissions

This is the area with the most useful `[DOC]` grounding, because the permission model is
published in full.

### 5.1 Documented model (source S1)

`[DOC]` Permissions are a set of bit flags. Each flag is a bit position, documented both as
hex and as `(1 << n)`, with values observed up to `(1 << 52)`. A permission set is built by
OR-ing flags and tested by AND-ing. On API v8 and later the whole set — including the `allow`
and `deny` fields of channel overwrites — is serialized as a **decimal string**, not a
number, and the docs recommend a big-integer library for stability. `[DOC?]` on the exact
top bit.

`[INF]` The string serialization exists because the set outgrew JavaScript's safe integer
range. This is a concrete lesson for us: §8.5 fixes the width up front rather than growing
into the problem.

`[DOC]` Two levels exist: **community-level** permissions granted by roles, and
**channel-level overwrites** that target either a role or a single member and carry an
`allow` mask and a `deny` mask.

`[DOC]` The documented evaluation order:

1. Base permissions of the default `@everyone` role, at community level.
2. OR in the permissions of every role the member holds, at community level.
3. If the member is the community **owner**, the result is all permissions. Short-circuit.
4. If the accumulated base set contains `ADMINISTRATOR`, the result is all permissions, and
   **overwrites are skipped entirely**. Short-circuit.
5. Channel overwrite for `@everyone`: apply `deny`, then `allow`.
6. Channel overwrites for the member's roles: the `allow` masks of all such overwrites are
   OR-ed together and the `deny` masks are OR-ed together, then applied as one combined
   step — deny first, then allow.
7. Channel overwrite for the member specifically: apply `deny`, then `allow`.

Each application step is `perms &= ~deny; perms |= allow`.

`[DOC]` `ADMINISTRATOR` is `0x8`, `(1 << 3)`, documented as allowing all permissions and
bypassing channel overwrites.

`[DOC]` **Role hierarchy does not affect overwrites.** The docs give an explicit worked
example: if role A denies view-channel and role B allows it on the same channel, a member
holding both can view the channel regardless of the two roles' positions.

`[INF]` This follows mechanically from step 6: because role-level `allow` masks are unioned
and applied *after* the unioned `deny` masks, **allow wins at the role tier**. It is a real
source of operator surprise — a "muted" role cannot reliably mute someone who also holds any
role that allows sending. We deliberately invert this (§12.3) and document the inversion.

`[DOC]` **(S6, first-party, independent of S1.)** The help centre states the same resolution
order in end-user terms, and the two sources agree. Verbatim, server-wide permissions are
"determined by adding up all the allows for roles assigned to that individual along with the
allows for @everyone" — i.e. the community tier is **allow-only**, with no deny at all. Then
"channel permissions start with server permissions as a base", followed by, in order: denies
of `@everyone` on the channel; allows of `@everyone` on the channel; the summed denies of a
member's roles applied at once; the summed allows of a member's roles applied at once; denies
for a specific member; allows for a specific member.

`[INF]` **Three consequences that matter more than the allow-wins headline**, all mechanical
from the order above:

1. A channel-tier **deny beats a community-tier grant** — the community tier is only the base,
   and step 3 strips from it. So a "muted" role whose deny sits at the channel tier *does*
   reliably mute a member whose posting rights come from community-level roles, which is the
   ordinary configuration. The documented semantics misfire only when some other role carries
   an **explicit channel-tier allow**.
2. A **member-specific deny beats every role**, because it is applied at step 5, after all
   role allows. An operator who needs to silence one person can therefore always do so,
   whatever roles that person holds.
3. Together these make the allow-wins surprise much narrower than §7.4's I4 assumed. See the
   revised I4.

`[DOC]` Role hierarchy *does* govern management. Each role has a `position`; the default
role starts at 0; ties break by ID. The documented rules — written in terms of bot accounts —
are that an actor may grant roles below its own highest role, may edit roles below its own
highest role but may only grant permissions it itself holds, may only reorder roles below its
own highest role, and may only kick, ban, or rename members whose highest role is below its
own. `[UNK]` whether the docs state the identical rules for human members; the hierarchy
section is phrased for bots. The practical behavior for humans is `[OBS] PENDING`.

`[DOC]` **Implicit denials.** Denying view-channel on a text channel implicitly denies the
other channel capabilities there, since the member cannot read the channel at all. Denying
send-messages implicitly denies mention-everyone, TTS, attach-files, and embed-links. A
category is viewable if any child channel is.

`[DOC]` **Timeout.** A timed-out member loses all permissions except view-channel and
read-message-history. The owner and holders of `ADMINISTRATOR` are exempt.

`[DOC]` Flag names relevant to text chat, with documented values:

| Flag | Value | Documented meaning (paraphrased) |
|---|---|---|
| `CREATE_INSTANT_INVITE` | `1 << 0` | create invites |
| `KICK_MEMBERS` | `1 << 1` | kick members (community-level) |
| `BAN_MEMBERS` | `1 << 2` | ban members (community-level) |
| `ADMINISTRATOR` | `1 << 3` | all permissions; bypasses overwrites |
| `MANAGE_CHANNELS` | `1 << 4` | manage and edit channels |
| `ADD_REACTIONS` | `1 << 6` | add *new* reactions |
| `VIEW_CHANNEL` | `1 << 10` | view a channel / read its messages |
| `SEND_MESSAGES` | `1 << 11` | send messages; not in threads |
| `MANAGE_MESSAGES` | `1 << 13` | delete others' messages |
| `READ_MESSAGE_HISTORY` | `1 << 16` | read message history |
| `MENTION_EVERYONE` | `1 << 17` | use the broadcast mentions |
| `MANAGE_ROLES` | `1 << 28` | manage and edit roles ("Manage Permissions" in the client) |
| `SEND_MESSAGES_IN_THREADS` | `1 << 38` | send in threads |
| `PIN_MESSAGES` | `1 << 51` | pin messages |

`[DOC]` A subset of flags is marked as requiring the owner account to use two-factor
authentication when the community has community-wide 2FA enabled: the management and
moderation flags above (`KICK_MEMBERS`, `BAN_MEMBERS`, `MANAGE_CHANNELS`, `MANAGE_MESSAGES`,
`MANAGE_ROLES`, and others).

`[INF]` The separation of `VIEW_CHANNEL` from `READ_MESSAGE_HISTORY` supports a real pattern:
a channel a member can enter and post in but whose backlog is hidden. We keep that
distinction (§12.3).

### 5.2 Visible behavior to confirm

Five of these were settled from first-party documentation on 2026-12-17 (S7–S10) without an
observation session. They are tagged `[DOC]`, **not** `[OBS]`: a vendor describing its own
product is not the same as watching the product, and the age caveat in §0.6 applies.

| Item | Evidence |
|---|---|
| Channel overwrite editor: the three-state control | `[DOC]` (S7) Three states, verbatim: "X - the x means the option or setting is disabled", "/ - the slash means the option or setting will go by default settings", "Check - the checkmark means the option or setting is enabled". Neutral therefore *defers*, it does not grant. |
| Capability grouping and per-capability wording, channel tier | `[DOC]` (S7) Four groups: General Channel Permissions, Membership Permissions, Text Channel Permissions, Permissions Overview. Fifteen capabilities in the text group. |
| Whether a hidden channel is absent or shown locked | `[DOC]` (S8) **Absent** for text: "Users who do not have the ability to access this channel will not see it on their channel list." Voice differs — "people who can't access a voice channel will still be able to see the channel in their list" — which does not apply to us, as Hearth has no voice rooms. Confirms **I5**. |
| Whether the client shows a computed "effective permissions" view | `[DOC]` (S10) A **preview**, not a readout: "View Server As Role" renders the community as a holder of selected role(s) would see it, supports combining several roles, and is limited to the owner and `ADMINISTRATOR` holders. It shows *outcomes* (which channels appear), never *which grant decided them*, and being role-based it **cannot reflect member-specific overwrites** — the tier that S6 applies last and that therefore decides the hardest cases. |
| Category permission inheritance | `[DOC]` (S9) Channels are *synced* or *not-synced* with their category; a synced channel's permissions "completely match that of the category" and update automatically when the category changes; editing any single permission on a channel breaks the sync. Also verbatim: "Channel permissions will override server permissions." **Not previously modelled in this spec — see §16 Q9.** |
| Role editor's own control shape at the **community** tier | `[OBS] PENDING` — S6 says the community tier sums *allows* only, which implies a binary control there rather than three-state, but no source states the control's shape. `[INF]`, worth one glance. |
| Whether the UI warns that a grant has no effect because another role allows it | `[OBS] PENDING` — not addressed by S6–S10. Bears on how badly the allow-wins surprise actually bites in practice. |
| The documented allow-wins example, reproduced live | `[OBS] PENDING` — now **lower value than this spec previously claimed**: S1 and S6 agree on the order, from two independent first-party sources, so reproducing it confirms the product matches its own documentation rather than discovering anything. Still worth one run; no longer "the single most valuable observation in this section". |
| Error state when attempting an action above your hierarchy position | `[OBS] PENDING` — not addressed by any source. Genuinely observation-only, and decides whether our API answers with a capability error or `not_found`. |
| Latency between a role change and a second account seeing it | `[OBS] PENDING` — not addressed. Decides what `caps_version` (§10.3) has to do. |
| Whether an in-flight send is rejected when permission is revoked mid-compose, and whether the draft survives | `[OBS] PENDING` — not addressed. §13.3 must classify that failure as retryable (keep the draft) or terminal (drop it); losing a user's typed text is a visible defect either way. |

`[UNK]` Server-side permission caching, invalidation strategy, and whether permission checks
are re-evaluated per request or per session. Not observable without traffic inspection.

---

## 6. Notifications and error states

### 6.1 Notifications

`[INF]` A layered model: a per-account default, overridden per community, overridden per
channel, overridden per thread, with levels along the lines of *all messages* / *only
mentions* / *nothing*, plus independent suppression toggles for broadcast mentions and role
mentions, a mute with optional duration, and separate desktop / push / email channels.

| Item | Evidence |
|---|---|
| Exact level names and the override levels that exist | `[OBS] PENDING` |
| Unread indicator vs. mention badge: visual distinction and counting rules | `[OBS] PENDING` |
| Whether unread state is per-device or synced | `[OBS] PENDING` |
| What marks a channel read (opening it, scrolling to the end, focus) | `[OBS] PENDING` |
| Mute durations offered | `[OBS] PENDING` |
| Whether a mention in a muted channel still badges | `[OBS] PENDING` |
| Whether a reply ping obeys the suppress toggle from §4.2 | `[OBS] PENDING` |
| Desktop notification content when the app is unfocused | `[OBS] PENDING` — record only that it includes author/channel/preview, **not** the text itself. |
| Behavior of a mention delivered while the account is offline | `[OBS] PENDING` |
| Whether the unread divider survives a reconnect | `[OBS] PENDING` |

`[UNK]` Push delivery infrastructure, batching, and coalescing rules. Not observable.

### 6.2 Error and degraded states

`[INF]` Classes of visible state worth cataloguing: offline / reconnecting banner, rate-limit
notice, permission-denied toast, message-send failure, attachment rejection, channel or
community no longer accessible, invite invalid, and an outage banner.

| Item | Evidence |
|---|---|
| Connection-lost banner: wording class, and whether it shows retry progress | `[OBS] PENDING` |
| Whether the composer is disabled while disconnected or accepts queued input | `[OBS] PENDING` — directly decides §13.3. |
| What happens to a message typed-and-sent while offline | `[OBS] PENDING` |
| Recovery behavior on reconnect: does the backlog fill in without a reload? | `[OBS] PENDING` |
| Whether a gap in history is visibly marked after a long disconnect | `[OBS] PENDING` |
| Slow-mode throttle state: countdown, disabled composer, or post-hoc error | `[OBS] PENDING` |
| Permission-denied presentation: toast, inline, or silently hidden affordance | `[OBS] PENDING` |
| State when the open channel is deleted underneath you | `[OBS] PENDING` |
| State when you are removed from the open community underneath you | `[OBS] PENDING` |
| Whether any raw error codes are surfaced to the user | `[OBS] PENDING` |

### 6.3 Documented connection lifecycle (sources S2–S4)

Recorded because it is the single most useful published design precedent for §13, and because
the close-code taxonomy is a genuinely good idea worth adopting in spirit. **This describes the
gateway offered to third-party apps** (§0.6 scope caveat) — not the first-party client's
transport, which is `[UNK]`. It is read here as a published engineering design to learn from,
not as a description of the product users run.

`[DOC]` Connection is over WebSocket to a URL fetched from an HTTP endpoint and cached by the
client, with version and encoding as query parameters and optional stream compression.

`[DOC]` Handshake:
1. Server sends **Hello** (opcode 10) carrying `heartbeat_interval` in milliseconds.
2. Client sends **Identify** (opcode 2) with token, client properties, optional shard,
   optional presence, and a required intents mask on modern API versions.
3. Server sends **Ready** (a dispatch, opcode 0) with the protocol version, the user object,
   an initially-unavailable community list, a `session_id`, and a `resume_gateway_url`
   which the docs say should be used instead of the original URL for resumes.

`[DOC]` Heartbeating: the client waits `heartbeat_interval * jitter` for a random jitter in
[0,1) before its first heartbeat, then sends one every `heartbeat_interval`. A **Heartbeat**
(opcode 1) carries the last received sequence number, or null. The server replies with
**Heartbeat ACK** (opcode 11). The server may itself send opcode 1 to request an immediate
heartbeat. If the client sends a heartbeat and receives no ACK before the next one is due,
it must treat the connection as zombied, close it with **any code other than 1000 or 1001**,
reconnect, and resume.

`[INF]` The "any code other than 1000/1001" detail matters: `[DOC]` closing with 1000 or 1001
is defined as a deliberate client exit that invalidates the session, so a clean close would
destroy the very session the client is trying to resume. Non-clean closes leave the session
alive for a few minutes. This is an elegant encoding of intent in the close code and we copy
the *idea* (§13.2) with our own codes.

`[DOC]` Resuming: **Resume** (opcode 6) carries token, `session_id`, and `seq`. No
re-identify is needed. The server replays the missed dispatches in order and terminates the
replay with a **Resumed** event, after which events are new. A resume is appropriate after
a **Reconnect** (opcode 7), after a disconnect with a resumable close code, after a
disconnect with no close code at all, and after an **Invalid Session** (opcode 9) whose
payload is `true`.

`[DOC]` **Invalid Session** with payload `false` — the common case — means the client must
drop the connection, open a new one against the cached gateway URL, and identify afresh.

`[DOC]` Close-code taxonomy (source S4), with the documented "may reconnect" column:

| Code | Name | Reconnect |
|---|---|---|
| 4000 | unknown error | yes |
| 4001 | unknown opcode | yes |
| 4002 | decode error | yes |
| 4003 | not authenticated | yes |
| 4004 | authentication failed | **no** |
| 4005 | already authenticated | yes |
| 4007 | invalid sequence | yes — but start a *new* session |
| 4008 | rate limited | yes |
| 4009 | session timed out | yes |
| 4010 | invalid shard | **no** |
| 4011 | sharding required | **no** |
| 4012 | invalid API version | **no** |
| 4013 | invalid intents | **no** |
| 4014 | disallowed intents | **no** |

`[INF]` The organizing principle is: *is the failure transient (retry), stale-state (retry
but discard local state), or a permanent client defect (stop, and do not loop)*. The docs say
plainly that the table exists to prevent broken reconnect loops. §13.2 reuses that
three-way split.

`[DOC]` Rate limits: 120 gateway commands per connection per 60 seconds, with immediate
disconnect on exceeding it (close 4008). A payload over 4096 bytes closes the connection with
4002. Concurrent identifies are limited per 5 seconds, with Invalid Session as the response.
Identifies are capped at 1000 per 24 hours, and exceeding it is documented to terminate all
sessions and reset the token.

`[DOC?]` Delivery semantics. The consistency section states that an event may never be sent
to a client, may be sent exactly once, or may be sent more than once, and that clients should
behave idempotently. This came from the portion of S2 that was model-extracted rather than
verbatim (§0.6), so it is tagged `[DOC?]` and the exact wording must be re-read before
anything leans on it.

`[INF]` **Correction to Draft 1,** which called this "an at-least-once bus". That was wrong in
the permissive direction. What is described is weaker than at-least-once: "may never be sent"
admits outright loss, so it is a bus with *no* delivery guarantee, compensated for by the
resume mechanism rather than by a delivery promise. A client there cannot assume it will
eventually see every event; it needs idempotency for duplicates **and** a reconciliation path
for loss.

`[INF]` **At-least-once is therefore Hearth's own design choice, not a borrowed guarantee**
(§13). The published docs are cited in §13 only for their documented *resume* behavior —
replay from a client-supplied sequence number, terminated by a Resumed event — which is the
part that is genuinely well-specified and worth following.

---

## 7. Recon gaps, and how to close them

### 7.1 Permanently unknown without prohibited methods

- Wire protocol framing, opcode numbering, and payload schemas beyond what is published.
- Storage engines, sharding, replication, and consistency guarantees.
- Search indexing and ranking internals.
- Token formats, lifetimes, and refresh mechanics.
- Push-notification delivery and coalescing.
- Rate-limit bucket keys and windows beyond the published gateway numbers.
- Media pipeline, transcoding, CDN signing.

None of these are needed. Our design decides each independently in §8–§15.

### 7.2 Unknown but confirmable by observation

Everything marked `[OBS] PENDING`: **132 items** as of Draft 2, concentrated in §1–§6.
(The count is mechanical: `grep -c '\[OBS\] PENDING' RECON_SPEC.md`. Draft 1 said "roughly
95" here and in §16; that was an estimate written before the tables were finished, and it
was wrong. Re-run the grep rather than trusting any number written in prose.)

### 7.3 Unknown and deliberately not pursued

- Account-level caps that would require abusive volume to find (community count, friend
  count, rate-limit thresholds).
- CAPTCHA triggering conditions.
- Anything requiring a second person's account rather than a second test account of yours.

### 7.4 Inferences most load-bearing on the design

Flagged because if any is wrong, a design decision changes:

| # | Inference | Depends on | If wrong |
|---|---|---|---|
| I1 | Clients echo sends optimistically before acknowledgement | §4.1 obs | §13.3 outbox UX simplifies to send-on-ack |
| I2 | No read receipts in this product class | §3 obs | §8.4 read-state model gains a per-message dimension |
| I3 | Unread state is server-side and synced across devices | §6.1 obs | §8.4 could be client-local, much cheaper |
| I4 | ~~Allow-wins at the role tier is a real operator pain point~~ **Revised 2026-12-17, and largely withdrawn.** S6 makes the surprise narrow: a channel-tier deny beats a community-tier grant, and a member-specific deny beats every role. Muting works under the ordinary configuration and has a guaranteed per-member escape hatch. The surprise needs an operator to have granted a channel-tier allow to some other role. | S6 `[DOC]`; what remains is whether the UI warns (§5.2) | **§12.3's Divergence 2 has largely lost its justification. See §16 Q3.** |
| I5 | ~~Hidden channels are absent rather than locked in the sidebar~~ **Confirmed 2026-12-17** by S8, verbatim, for text channels. No longer an inference. | S8 `[DOC]` | — resolved; §12.6 stands |

### 7.5 Original-work boundary

This project takes from the recon only **problem-space understanding**: which states exist,
which transitions users expect, which errors are reachable. It takes no code, no asset, no
copy text, no schema, no protocol, and no visual design. §8–§15 are our own, and §12.3 and
§13.2 record places where we deliberately diverge from documented precedent after
understanding why the precedent is the way it is.

### 7.6 Observation session plan

**Pass 3 is written up as an executable runbook** in `OBSERVATION_RUNBOOK.md`, with results
recorded in `OBSERVATION_LOG.md`. Read the runbook's own preamble before running it: it
corrects an overstatement made earlier in this spec about what the pass can settle. §5.1's
allow-wins behaviour is `[DOC]` and authoritative; the pass confirms the live product matches
it, and — more usefully — establishes *when* the resulting surprise actually bites, which is
what decides I4 and therefore Divergence 2.

When you are ready, with two test accounts of yours:

1. **Setup.** Test account A creates a Space; test account B joins by invite. You drive both
   sign-ins. I never see or handle a credential.
2. **Pass 1 — §1, §2.** Sign-in and profile states; community create / invite / join /
   leave / kick / ban; channel create / rename / reorder / delete.
3. **Pass 2 — §4.** Send, edit, delete, reply, react, pin, search. Include the boundary cases
   (length limits, attachment limits, rapid sends from both accounts).
4. **Pass 3 — §5.** Build two roles that reproduce the S1 allow-wins example and confirm it.
   Then a muted-role scenario, a hidden channel, and a hierarchy-violation attempt.
5. **Pass 4 — §6.** Notification levels, unread vs. mention badges, then disconnect
   behavior: send while offline, reconnect, long disconnect, channel deleted underneath you.
6. **Record** only structure: inputs, outputs, state transitions, error classes. No message
   contents, no handles, no avatars, no screenshots containing personal data.

Each pass updates this file in place, turning `[OBS] PENDING` into `[OBS]` plus a date, or
into `[UNK]` with a reason. `[INF]` entries contradicted by observation get struck and
rewritten, and §7.4 is re-checked.

---

# Part II — Proposed design

Everything below is original work. Where it was informed by a documented precedent, the
precedent is cited and the divergence is stated.

---

## 8. Data model

### 8.1 Domain vocabulary

Original terms, chosen to avoid both Discord's words and their API words:

| Our term | Means |
|---|---|
| **Account** | A person's login identity. |
| **Profile** | The presentation of an account: handle, display name, avatar, bio. |
| **Space** | A community. Owns rooms, roles, and members. |
| **Membership** | An account's participation in a space, with a nickname and roles. |
| **Room** | A text channel inside a space. |
| **Shelf** | A collapsible group of rooms (a category). |
| **Thread** | A sub-conversation rooted at a message in a room. |
| **Chat** | A direct conversation: one-to-one or a small closed group. Not inside a space. |
| **Post** | A message, in a room, thread, or chat. |
| **Mark** | A reaction: (post, emoji, account). |
| **Role** | A named capability grant inside a space, with a rank. |
| **Grant** | A room-level override of a role's or member's capabilities. |
| **Cursor** | An account's read position in a room, thread, or chat. |

The deliberate simplification versus the observed product: **one** conversation container
abstraction (`channel`) underneath three user-facing kinds (room, thread, chat), rather than
three parallel subsystems. Posts, marks, cursors, and search all hang off `channel_id`, so
every feature works in all three places for free. This is the single biggest structural
decision in the model.

### 8.2 Identifiers

**UUIDv7** (RFC 9562) for every entity. 128-bit, k-sortable by creation time, 48-bit
Unix-millisecond prefix plus random tail.

Rationale, and the explicit divergence: `[DOC]` (S5) the precedent uses a 64-bit Twitter-style
snowflake — 42-bit millisecond timestamp over a custom 2015 epoch, 5-bit worker, 5-bit
process, 12-bit sequence — serialized as a decimal string to survive JavaScript's integer
range, and uses it directly as a pagination key since a snowflake for any instant can be
synthesized. That design is sound but carries costs we don't need to take on: a central
worker/process ID allocation scheme, a custom epoch to explain forever, a 4096-per-
millisecond-per-process ceiling, and timestamp extraction as an API contract.

UUIDv7 gets us the one property that actually matters — **monotonic-ish IDs usable as a
pagination key** — from a standard, with no ID-allocation coordination. The precedent's
genuinely good idea that we *do* keep: **IDs serialize as strings in the API**, always, so no
client can silently lose precision or reformat them.

We do **not** treat the embedded timestamp as a trustworthy field. `created_at` is a real
column. The ID's time prefix is an ordering hint, not a clock.

**Post ordering** needs more than ID order, because two servers can mint UUIDv7s whose
millisecond prefixes tie or skew. Each channel carries a monotonic `seq`, a per-channel
`BIGINT` assigned server-side at insert. `seq` is the sort key, the pagination key, and the
resume key (§13). This makes ordering a per-channel invariant that does not depend on clocks
at all.

### 8.3 Core schema

PostgreSQL. `ck_*` = check constraint, `ix_*` = index. Abbreviated but complete enough to
review. Not final DDL.

```sql
-- ---------- identity ----------
CREATE TABLE account (
  id              UUID PRIMARY KEY,
  handle          CITEXT UNIQUE NOT NULL,         -- ck: ^[a-z0-9](?:[a-z0-9_.-]{1,30})$
  email           CITEXT UNIQUE,                  -- nullable: future SSO-only accounts
  email_verified  BOOLEAN NOT NULL DEFAULT FALSE,
  password_hash   TEXT,                           -- Argon2id, NULL if SSO-only
  mfa_secret_enc  BYTEA,                          -- envelope-encrypted TOTP secret
  mfa_enabled     BOOLEAN NOT NULL DEFAULT FALSE,
  state           account_state NOT NULL DEFAULT 'active',  -- active|locked|deactivated|deleted
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  deleted_at      TIMESTAMPTZ
);

-- ---------- assets ----------
-- Declared before `profile` and `space`, which reference it. Table order in this
-- section is the creation order: every FK target precedes its referrer.
CREATE TABLE asset (
  id              UUID PRIMARY KEY,
  storage_key     TEXT NOT NULL,                   -- object-store key
  content_type    TEXT NOT NULL,
  byte_size       BIGINT NOT NULL,
  sha256          BYTEA NOT NULL,
  uploader_id     UUID REFERENCES account(id),
  scan_state      scan_state NOT NULL DEFAULT 'pending', -- pending|clean|rejected
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ---------- profiles ----------
CREATE TABLE profile (
  account_id      UUID PRIMARY KEY REFERENCES account(id) ON DELETE CASCADE,
  display_name    TEXT NOT NULL,                  -- ck length 1..64
  bio             TEXT,                            -- ck length <= 400
  avatar_asset_id UUID REFERENCES asset(id),
  accent          INTEGER,                         -- 0xRRGGBB
  pronouns        TEXT,                            -- ck length <= 40
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Opaque, rotating refresh tokens. Access tokens are not stored (§12.1).
CREATE TABLE session (
  id              UUID PRIMARY KEY,
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  family_id       UUID NOT NULL,                   -- rotation lineage
  refresh_hash    BYTEA NOT NULL,                  -- SHA-256 of the opaque token
  device_label    TEXT,
  ip_prefix       INET,                            -- /24 or /48 only, for display
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  last_seen_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
  expires_at      TIMESTAMPTZ NOT NULL,
  revoked_at      TIMESTAMPTZ,
  revoked_reason  TEXT
);
CREATE INDEX ix_session_account ON session(account_id) WHERE revoked_at IS NULL;

-- ---------- spaces ----------
CREATE TABLE space (
  id              UUID PRIMARY KEY,
  slug            CITEXT UNIQUE,                   -- optional vanity
  name            TEXT NOT NULL,                   -- ck length 2..64
  icon_asset_id   UUID REFERENCES asset(id),
  owner_id        UUID NOT NULL REFERENCES account(id),
  gate            space_gate NOT NULL DEFAULT 'open', -- open|verified_email|invite_only
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  deleted_at      TIMESTAMPTZ
);

CREATE TABLE membership (
  space_id        UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  nickname        TEXT,                            -- ck length 1..48
  joined_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
  muted_until     TIMESTAMPTZ,                     -- our "timeout" equivalent
  PRIMARY KEY (space_id, account_id)
);

CREATE TABLE space_ban (
  space_id        UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  by_account_id   UUID NOT NULL REFERENCES account(id),
  reason          TEXT,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (space_id, account_id)
);

CREATE TABLE shelf (
  id              UUID PRIMARY KEY,
  space_id        UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  name            TEXT NOT NULL,
  position        INTEGER NOT NULL
);
-- No nesting. One level only, by decision (§8.6 D1).

-- ---------- channels: one table, three kinds ----------
CREATE TABLE channel (
  id              UUID PRIMARY KEY,
  kind            channel_kind NOT NULL,           -- room|thread|chat
  space_id        UUID REFERENCES space(id) ON DELETE CASCADE,   -- room/thread only
  shelf_id        UUID REFERENCES shelf(id) ON DELETE SET NULL,  -- room only
  parent_id       UUID REFERENCES channel(id) ON DELETE CASCADE, -- thread only
  root_post_id    UUID,                            -- thread only; FK added in ALTER below
                                                   --   (circular: post.channel_id -> channel)
  thread_access   thread_access,                   -- thread only: 'room'|'members' (§12.5)
  name            TEXT,                            -- room/thread; NULL for chat
  topic           TEXT,                            -- ck length <= 1024
  slow_mode_secs  INTEGER NOT NULL DEFAULT 0,      -- ck 0..21600
  seq_head        BIGINT NOT NULL DEFAULT 0,       -- monotonic post counter (§8.2)
  position        INTEGER,                         -- room only
  archived_at     TIMESTAMPTZ,                     -- thread only
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  deleted_at      TIMESTAMPTZ,
  CONSTRAINT ck_channel_shape CHECK (
    (kind = 'room'   AND space_id IS NOT NULL AND parent_id IS NULL     AND name IS NOT NULL) OR
    (kind = 'thread' AND space_id IS NOT NULL AND parent_id IS NOT NULL) OR
    (kind = 'chat'   AND space_id IS NULL     AND parent_id IS NULL     AND name IS NULL)
  )
);

-- Explicit participant list. For rooms this table is EMPTY: room access is computed
-- from roles and grants (§12.3). For threads and chats it is authoritative.
CREATE TABLE channel_member (
  channel_id      UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  added_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (channel_id, account_id)
);

-- Canonical dedupe key for 1:1 chats: sorted, hashed participant set.
CREATE TABLE chat_key (
  participant_digest BYTEA PRIMARY KEY,
  channel_id         UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE
);

-- ---------- posts ----------
CREATE TABLE post (
  id              UUID PRIMARY KEY,
  channel_id      UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
  seq             BIGINT NOT NULL,                 -- per-channel, server-assigned
  author_id       UUID REFERENCES account(id),     -- NULL for system posts
  kind            post_kind NOT NULL DEFAULT 'user', -- user|system_join|system_pin|...
  body            TEXT,                            -- ck length <= 4000
  reply_to_id     UUID REFERENCES post(id) ON DELETE SET NULL,
  reply_pings     BOOLEAN NOT NULL DEFAULT TRUE,
  idem_key        UUID,                            -- client-supplied (§13.4)
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  edited_at       TIMESTAMPTZ,
  deleted_at      TIMESTAMPTZ,
  deleted_by_id   UUID REFERENCES account(id),
  tsv             TSVECTOR GENERATED ALWAYS AS (to_tsvector('simple', coalesce(body,''))) STORED
);
-- Resolves the channel <-> post cycle: channel.root_post_id could not be declared
-- as an FK above because `post` did not exist yet. Deferrable so a thread and its root
-- post can be inserted in either order inside one transaction.
ALTER TABLE channel
  ADD CONSTRAINT fk_channel_root_post
  FOREIGN KEY (root_post_id) REFERENCES post(id) ON DELETE SET NULL
  DEFERRABLE INITIALLY DEFERRED;
-- Only threads may carry a root post. (A thread's root_post_id is also NOT NULL in
-- practice, but that is enforced in the create-thread transaction rather than as a
-- column constraint, since the deferred FK above allows either insert order.)
ALTER TABLE channel
  ADD CONSTRAINT ck_channel_root_post
  CHECK (kind = 'thread' OR root_post_id IS NULL);

CREATE UNIQUE INDEX ux_post_channel_seq ON post(channel_id, seq);
CREATE UNIQUE INDEX ux_post_idem ON post(channel_id, author_id, idem_key)
  WHERE idem_key IS NOT NULL;
CREATE INDEX ix_post_channel_seq_desc ON post(channel_id, seq DESC);
CREATE INDEX ix_post_tsv ON post USING GIN(tsv);
CREATE INDEX ix_post_author ON post(author_id, created_at DESC);

-- Mentions are extracted at write time, not re-parsed at read time.
CREATE TABLE post_mention (
  post_id         UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
  target_kind     mention_kind NOT NULL,           -- account|role|channel|broadcast
  target_id       UUID,                            -- NULL for broadcast
  PRIMARY KEY (post_id, target_kind, target_id)
);

CREATE TABLE attachment (
  id              UUID PRIMARY KEY,
  post_id         UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
  asset_id        UUID NOT NULL REFERENCES asset(id),
  filename        TEXT NOT NULL,
  content_type    TEXT NOT NULL,
  byte_size       BIGINT NOT NULL,
  width           INTEGER,
  height          INTEGER,
  position        SMALLINT NOT NULL DEFAULT 0
);

CREATE TABLE mark (                                -- reaction
  post_id         UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  emoji           TEXT NOT NULL,                   -- unicode, or :pack_emoji_id:
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (post_id, account_id, emoji)
);
CREATE INDEX ix_mark_post ON mark(post_id, emoji);

CREATE TABLE pin (
  channel_id      UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
  post_id         UUID NOT NULL REFERENCES post(id) ON DELETE CASCADE,
  by_account_id   UUID NOT NULL REFERENCES account(id),
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (channel_id, post_id)
);

-- ---------- roles and grants ----------
CREATE TABLE role (
  id              UUID PRIMARY KEY,
  space_id        UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  name            TEXT NOT NULL,
  color           INTEGER,
  rank            INTEGER NOT NULL,                -- higher = more authority
  caps            BIGINT NOT NULL DEFAULT 0,       -- capability bitset (§8.5)
  is_base         BOOLEAN NOT NULL DEFAULT FALSE,  -- the implicit everyone-role
  mentionable     BOOLEAN NOT NULL DEFAULT FALSE,
  managed         BOOLEAN NOT NULL DEFAULT FALSE   -- integration-owned, not hand-editable
);
CREATE UNIQUE INDEX ux_role_base ON role(space_id) WHERE is_base;
CREATE UNIQUE INDEX ux_role_rank ON role(space_id, rank);

CREATE TABLE member_role (
  space_id        UUID NOT NULL,
  account_id      UUID NOT NULL,
  role_id         UUID NOT NULL REFERENCES role(id) ON DELETE CASCADE,
  PRIMARY KEY (space_id, account_id, role_id),
  FOREIGN KEY (space_id, account_id) REFERENCES membership(space_id, account_id) ON DELETE CASCADE
);

CREATE TABLE grant_rule (                          -- channel-level override
  channel_id      UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
  subject_kind    subject_kind NOT NULL,           -- role|account
  subject_id      UUID NOT NULL,
  allow           BIGINT NOT NULL DEFAULT 0,
  deny            BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (channel_id, subject_kind, subject_id),
  CONSTRAINT ck_grant_disjoint CHECK (allow & deny = 0)
);

-- §16 Q9(b), added in Phase 4: the coarser tier a room inherits from its shelf. A separate
-- table rather than a scope_kind/scope_id pair above, because a polymorphic scope cannot
-- carry a foreign key, and trading a real ON DELETE CASCADE for one fewer table is a bad
-- bargain. The shapes are identical on purpose.
CREATE TABLE shelf_grant (                         -- shelf-level override
  shelf_id        UUID NOT NULL REFERENCES shelf(id) ON DELETE CASCADE,
  subject_kind    subject_kind NOT NULL,           -- role|account
  subject_id      UUID NOT NULL,
  allow           BIGINT NOT NULL DEFAULT 0,
  deny            BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (shelf_id, subject_kind, subject_id),
  CONSTRAINT ck_shelf_grant_disjoint CHECK (allow & deny = 0)
);
```

`ck_grant_disjoint` is a small but real improvement on the precedent: a bit cannot be both
allowed and denied in the same rule, so "which wins within one rule" is never a question.

```sql
-- ---------- relationships ----------
CREATE TABLE block (
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE, -- blocker
  blocked_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (account_id, blocked_id),
  CONSTRAINT ck_block_not_self CHECK (account_id <> blocked_id)
);
-- Reverse lookup: "who has blocked me", needed on every chat write (§12.5.2).
CREATE INDEX ix_block_blocked ON block(blocked_id);

-- ---------- invites ----------
CREATE TABLE invite (
  code            TEXT PRIMARY KEY,                -- 10 chars, base32-crockford, CSPRNG
  space_id        UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  channel_id      UUID REFERENCES channel(id) ON DELETE SET NULL,
  by_account_id   UUID NOT NULL REFERENCES account(id),
  max_uses        INTEGER,                         -- NULL = unlimited
  uses            INTEGER NOT NULL DEFAULT 0,
  expires_at      TIMESTAMPTZ,
  revoked_at      TIMESTAMPTZ,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ---------- read state and notifications ----------
CREATE TABLE cursor (
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  channel_id      UUID NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
  read_seq        BIGINT NOT NULL DEFAULT 0,
  mention_count   INTEGER NOT NULL DEFAULT 0,
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (account_id, channel_id)
);

CREATE TABLE notify_pref (
  account_id      UUID NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  scope_kind      notify_scope NOT NULL,           -- global|space|channel
  scope_id        UUID,                            -- NULL for global
  -- Corrected in migration 0006, Draft 9. These three were declared NOT NULL with defaults,
  -- which makes the documented resolution semantics (most specific *set* value wins, per
  -- field) impossible to express: a channel row setting only `muted_until` would store
  -- level='mentions' and suppress_*=FALSE and override a broader row that had set them.
  -- Dropping NOT NULL was not sufficient on its own -- DEFAULT survives it, so an INSERT
  -- omitting a column still wrote FALSE. 0006 drops both, and adds a CHECK refusing an
  -- all-unset row, which would shadow nothing while still costing a read.
  level           notify_level,                    -- all|mentions|none; NULL = inherit
  suppress_broadcast BOOLEAN,                      -- NULL = inherit
  suppress_roles  BOOLEAN,                         -- NULL = inherit
  muted_until     TIMESTAMPTZ,
  -- No primary key: the global scope stores scope_id IS NULL, and a primary key would force
  -- it NOT NULL. Uniqueness comes from two partial unique indexes instead, which is also why
  -- an upsert has to repeat their predicates (see `notify::put_pref`).
  CHECK ((scope_kind = 'global') = (scope_id IS NULL))
);

-- ---------- event log: the spine of resume (§13) ----------
CREATE TABLE event (
  stream_kind     stream_kind NOT NULL,            -- space|channel|account
  stream_id       UUID NOT NULL,
  seq             BIGINT NOT NULL,
  kind            TEXT NOT NULL,                   -- "post.created", "role.updated", ...
  payload         JSONB NOT NULL,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (stream_kind, stream_id, seq)
) PARTITION BY RANGE (created_at);
-- Retained 7 days (§13.2 D4). Older gaps force a resync, not a replay.

CREATE TABLE audit_entry (
  id              UUID PRIMARY KEY,
  space_id        UUID NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  actor_id        UUID REFERENCES account(id),
  action          TEXT NOT NULL,
  target_kind     TEXT,
  target_id       UUID,
  detail          JSONB,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
```

### 8.4 Read state

One `cursor` row per (account, channel), holding `read_seq` and a denormalized
`mention_count`. Unread = `channel.seq_head > cursor.read_seq`. A badge count is the stored
`mention_count`, recomputed on write rather than counted on read.

Server-side and synced across devices — assumption **I3** (§7.4). If observation shows
client-local read state is the norm and acceptable, this table becomes much cheaper and the
sync path disappears; the schema survives either way.

No per-post read receipts — assumption **I2**. The model has no place to put them, which is
deliberate: adding them later is a real migration, and that friction is a feature.

### 8.5 Capability bitset

`BIGINT` — a signed 64-bit integer — with **48 bits usable** and bits 48–62 reserved, bit 63
never used. That is a hard ceiling by design, and it is the lesson from §5.1: the precedent
started at 31 usable bits, outgrew them, and now serializes permissions as decimal strings
with a documented recommendation to use a big-integer library. We take the ceiling now.

When 48 bits run out, the answer is **not** a wider integer. It is a second, separately named
set (`caps2`) with its own explicit semantics, or a capability that is a scoped setting rather
than a bit. Fixed width means no big-integer dependency on any client, native `&`/`|` in the
database, and `i64` in Rust.

Proposed initial capabilities (our names, our groupings — 24 of 48 used):

```
// space-scoped (0..15)
 0  SPACE_ADMIN          all capabilities; see §12.3 for how it interacts with grants
 1  SPACE_EDIT           rename, icon, gate
 2  ROOM_MANAGE          create / edit / delete / reorder rooms and shelves
 3  ROLE_MANAGE          create / edit / delete / reorder roles, assign roles
 4  GRANT_MANAGE         edit channel-level grant rules
 5  INVITE_CREATE
 6  INVITE_MANAGE        list and revoke others' invites
 7  MEMBER_KICK
 8  MEMBER_BAN
 9  MEMBER_MUTE          time-limited mute
10  MEMBER_RENAME        change others' nicknames
11  NICK_SELF            change own nickname
12  AUDIT_VIEW
13  EMOJI_MANAGE
14  WEBHOOK_MANAGE
15  (reserved)

// channel-scoped (16..31)
16  CH_VIEW              see the channel exists and read live posts
17  CH_HISTORY           read posts from before you could view (§12.3 note)
18  CH_POST
19  CH_POST_THREAD       post in a thread of this room
20  CH_THREAD_CREATE
21  CH_ATTACH
22  CH_EMBED             let our server unfurl your links
23  CH_MARK_ADD          add an emoji not yet on the post
24  CH_MARK_JOIN         join an emoji already on the post
25  CH_POST_EDIT_OWN     (always implicitly held; listed for revocability)
26  CH_POST_DELETE_OWN   (same)
27  CH_POST_DELETE_ANY   moderation
28  CH_PIN
29  CH_MENTION_BROADCAST @space / @here equivalents
30  CH_MENTION_ROLE      mention a mentionable role
31  CH_SLOWMODE_BYPASS
```

`CH_MARK_ADD` / `CH_MARK_JOIN` makes explicit what §4.3 found implicit in the precedent: the
distinction between introducing a new reaction and joining an existing one is a genuinely
useful moderation lever, so it gets two named bits instead of one bit with a documented
exception.

### 8.6 Model decisions, stated

| # | Decision | Why |
|---|---|---|
| D1 | Shelves do not nest | One level covers the real need; nesting multiplies permission-resolution complexity and UI edge cases for little gain. |
| D2 | One `channel` table, three kinds | Posts, marks, cursors, search, and resume all work identically in rooms, threads, and chats, with no parallel code paths. |
| D3 | Per-channel `seq`, not global | Ordering becomes a per-channel invariant independent of clocks and of ID generation; pagination and resume share one key. |
| D4 | Mentions extracted at write time | Read-path fan-out and notification routing need an index, not a parser. Also means a renamed role doesn't change who was pinged historically. |
| D5 | Soft delete on post, hard delete on `mark` | A deleted post leaves a tombstone so replies and pins stay coherent; a removed reaction has nothing to keep. |
| D6 | Thread root is a post in the parent room | A thread is a view over a conversation, not a copy. The root post stays in the room timeline. |
| D7 | No `space_id` on `post` | Reachability is via `channel`. Denormalizing it invites the two columns to disagree. |
| D8 | `grant_rule` requires `allow & deny = 0` | Removes an entire class of "which wins" question at the schema level. |
| D9 | Event log is retained 7 days and partitioned | Resume is for minutes-to-hours gaps. Longer gaps resync from state (§13.2). Unbounded logs are an operational trap. |

---

## 9. Architecture overview

Standard, documented, boring Rust. Nothing exotic; every piece is a widely used crate with
real documentation.

```
                    ┌─────────────────────────────────┐
   clients  ────────▶│  edge: TLS, HTTP/2, WS upgrade  │
  (web, desktop,     │  (reverse proxy / ingress)      │
   mobile)           └───────────┬─────────────────────┘
                                 │
         ┌───────────────────────┼───────────────────────┐
         ▼                       ▼                       ▼
   ┌───────────┐          ┌─────────────┐         ┌──────────────┐
   │ hearth-api│          │hearth-gate  │         │ hearth-media │
   │ axum REST │          │ WebSocket   │         │ upload/serve │
   └─────┬─────┘          └──────┬──────┘         └──────┬───────┘
         │                       │                       │
         │   ┌───────────────────┴──────────┐            │
         │   │  Redis: pub/sub fan-out,     │            │
         │   │  presence, rate-limit state  │            │
         │   └───────────────────┬──────────┘            │
         ▼                       ▼                       ▼
   ┌──────────────────────────────────────┐      ┌───────────────┐
   │        PostgreSQL (primary + RR)     │      │ object store  │
   │  state of record + event log         │      │ (S3-compatible)│
   └──────────────┬───────────────────────┘      └───────────────┘
                  │
                  ▼
         ┌──────────────────┐
         │  hearth-worker   │  notifications, unfurls, media
         │  (queue consumer)│  derivatives, search maintenance,
         └──────────────────┘  retention jobs
```

### 9.1 Crate layout

A Cargo workspace. Domain logic does not depend on the web framework; this is the one
architectural rule worth enforcing from day one.

```
hearth/
├── crates/
│   ├── hearth-domain/     pure types + invariants. no tokio, no sqlx, no axum.
│   │                      capability bitset, authz decision fn, validation, errors.
│   ├── hearth-proto/      wire DTOs + event envelopes. serde. versioned. no deps on store.
│   ├── hearth-store/      sqlx repositories, migrations, transactions. depends on domain.
│   ├── hearth-bus/        publish/subscribe over Redis; trait-abstracted for test doubles.
│   ├── hearth-api/        axum router, extractors, handlers, OpenAPI. the REST binary.
│   ├── hearth-gate/       WebSocket gateway: sessions, heartbeat, resume, fan-out.
│   ├── hearth-worker/     background jobs.
│   ├── hearth-media/      upload handling, validation, derivative generation.
│   └── hearth-testkit/    fixtures, fake clock, fake bus, test harness.
└── clients/
    └── hearth-web/        web client (framework TBD; not this phase)
```

### 9.2 Chosen crates, and why

| Concern | Crate | Reason |
|---|---|---|
| Async runtime | `tokio` (multi-thread) | The default; everything below targets it. |
| HTTP server | `axum` | Tower-based, typed extractors, excellent docs, minimal magic. |
| Middleware | `tower`, `tower-http` | Timeouts, concurrency limits, tracing, CORS, compression — all off the shelf. |
| Database | `sqlx` (Postgres, with `macros`) | Compile-time-checked SQL against a real schema, no ORM indirection. |
| Migrations | `sqlx::migrate!` | Embedded, ordered, checksummed. One tool, not two. |
| Pooling | `sqlx::PgPool` | Sufficient; a pooler can sit in front later if needed. |
| WebSocket | `axum::extract::ws` + `tokio-tungstenite` | Same server, same middleware, same auth. |
| Serialization | `serde`, `serde_json` | Wire format is JSON at v1 (§10.3). |
| IDs | `uuid` with `v7` | §8.2. |
| Password hashing | `argon2` (Argon2id) | A modern memory-hard KDF, RustCrypto, well documented. |
| Tokens | `jsonwebtoken` (EdDSA/Ed25519) | Short-lived access tokens only; refresh is opaque (§12.1). |
| TOTP | `totp-rs` | RFC 6238. |
| Cache / pub-sub | `redis` (with `tokio-comp`) | Fan-out, presence, rate-limit counters. |
| Rate limiting | `tower-governor` at the edge, plus a Redis token bucket for per-account quotas | Two tiers, because edge limits can't see identity. |
| Validation | `validator` + domain newtypes | Shape at the boundary, invariants in the type. |
| Tracing | `tracing`, `tracing-subscriber`, `opentelemetry` | Structured spans end to end. |
| Metrics | `metrics` + `metrics-exporter-prometheus` | Standard scrape endpoint. |
| Config | `figment` or `config` | Layered: file, then env, then flags. |
| Errors | `thiserror` in libraries, `anyhow` only in binaries | The conventional split. |
| API docs | `utoipa` | **Not yet realised.** The dependency is present and ~32 DTOs derive `ToSchema`, but there are no `#[utoipa::path]` annotations, no `OpenApi` document and no served spec, so no OpenAPI document exists. Annotating the handlers is Phase 10 work. |
| Tests | `sqlx::test`, `testcontainers`, `insta` | Real Postgres per test, snapshot assertions on wire shapes. |
| Fuzzing | `cargo-fuzz` on the markup parser and the event decoder | The two places untrusted input meets a parser. |

### 9.3 Patterns

- **Hexagonal-ish, but not dogmatic.** `hearth-domain` is pure and has no I/O. `hearth-store`
  implements repository traits that the domain declares. Handlers compose: extract → authorize
  → call domain → persist → publish event → respond. No service-locator, no `Arc<dyn
  Everything>` god object.
- **Transactional outbox.** A post insert and its `event` row are written in **one**
  transaction. The bus publish happens after commit. If the publish fails, a worker sweeps
  recent committed events and republishes. This is why the event log is a table and not only
  a Redis stream: the database is the single source of truth about what happened, so an event
  can never exist without its state change, or vice versa.
- **Idempotency everywhere on the write path** (§13.4), as a direct consequence of `[DOC]`
  at-least-once delivery commitment (§13).
- **Authorization as a pure function** (§12.3) over an explicitly fetched context. Not
  middleware magic, not a database view — a function that takes a struct and returns a
  decision, so it is exhaustively unit-testable without a database.

---

## 10. API surface

### 10.1 REST, for state change and bulk read

`/v1`, JSON, cursor-paginated. Representative routes:

```
POST   /v1/auth/register            POST  /v1/auth/login
POST   /v1/auth/mfa/verify          POST  /v1/auth/refresh
POST   /v1/auth/logout              GET   /v1/auth/sessions
DELETE /v1/auth/sessions/{id}

GET    /v1/me                       PATCH /v1/me/profile
GET    /v1/me/spaces                GET   /v1/me/chats
GET    /v1/me/cursors

POST   /v1/spaces                   GET   /v1/spaces/{id}
PATCH  /v1/spaces/{id}              DELETE /v1/spaces/{id}
GET    /v1/spaces/{id}/members      DELETE /v1/spaces/{id}/members/{aid}
POST   /v1/spaces/{id}/bans         DELETE /v1/spaces/{id}/bans/{aid}
GET    /v1/spaces/{id}/roles        POST  /v1/spaces/{id}/roles
PATCH  /v1/spaces/{id}/roles/{rid}  PUT   /v1/spaces/{id}/roles/order
PUT    /v1/spaces/{id}/members/{aid}/roles
GET    /v1/spaces/{id}/audit

POST   /v1/spaces/{id}/rooms        PATCH /v1/channels/{cid}
PUT    /v1/channels/{cid}/grants    GET   /v1/channels/{cid}/grants
GET    /v1/channels/{cid}/effective-caps?account_id=...   -- see §12.7

GET    /v1/channels/{cid}/posts?before=<seq>&limit=50
GET    /v1/channels/{cid}/posts?around=<seq>&limit=50
POST   /v1/channels/{cid}/posts                   -- Idempotency-Key required
PATCH  /v1/posts/{pid}              DELETE /v1/posts/{pid}
PUT    /v1/posts/{pid}/marks/{emoji}              -- add own mark
DELETE /v1/posts/{pid}/marks/{emoji}
GET    /v1/posts/{pid}/marks/{emoji}/accounts
POST   /v1/channels/{cid}/pins/{pid}
PUT    /v1/channels/{cid}/cursor    -- {read_seq}

GET    /v1/me/blocks                -- accounts I have blocked
PUT    /v1/me/blocks/{account_id}   -- block; idempotent
DELETE /v1/me/blocks/{account_id}   -- unblock; idempotent

POST   /v1/chats                    -- {participant_ids}
POST   /v1/posts/{pid}/thread       -- create a thread rooted at a post

POST   /v1/spaces/{id}/invites      GET  /v1/invites/{code}   -- preview, unauthenticated
POST   /v1/invites/{code}/accept    DELETE /v1/invites/{code}

GET    /v1/search?q=...&space_id=...&author_id=...&channel_id=...
                 &has=attachment|link&before=<iso>&after=<iso>&cursor=...

POST   /v1/uploads                  -- returns a presigned target + asset_id
```

Pagination is `seq`-based for posts (§8.2) and opaque-cursor for everything else. No
offset pagination anywhere: it is wrong under concurrent insertion.

### 10.2 Error envelope

One shape, always:

```json
{ "error": { "code": "cap_denied",
              "message": "You can't post in this room.",
              "detail": { "capability": "CH_POST" },
              "retry_after_ms": null,
              "trace_id": "0af7651916cd43dd8448eb211c80319c" } }
```

- `code` is a stable machine string. Clients branch on it, never on `message`.
- `message` is end-user text, localizable, and never contains internals.
- `trace_id` is the W3C trace ID, so a user-reported error maps to a server trace.

Initial code set: `unauthenticated`, `mfa_required`, `token_expired`, `cap_denied`,
`rank_too_low`, `not_found`, `gone`, `conflict`, `idempotency_mismatch`, `validation_failed`,
`rate_limited`, `slow_mode`, `payload_too_large`, `unsupported_media`, `banned`,
`gate_unsatisfied`, `upstream_unavailable`, `internal`.

Note on `not_found` vs `cap_denied`: when a member lacks `CH_VIEW`, the API returns
`not_found`, never `cap_denied` — otherwise the error itself discloses that the room exists
(§12.6).

### 10.3 Gateway protocol

WebSocket at `/v1/gate?v=1&encoding=json`. JSON at v1; a binary encoding is a v2 concern and
the `encoding` parameter exists so adding one is not a breaking change.

Frames are `{ "op": <u8>, "t": <string?>, "s": <u64?>, "d": <object?> }`.

| op | Name | Direction | Payload |
|---|---|---|---|
| 0 | `HELLO` | S→C | `{heartbeat_ms, resume_window_s, gate_url}` |
| 1 | `AUTH` | C→S | `{access_token, caps_version, subscribe:[...]}` |
| 2 | `READY` | S→C | `{session_id, account, spaces[], chats[], cursors[], heads[]}` |
| 3 | `RESUME` | C→S | `{session_id, access_token, acks:[{stream, id, seq}]}` |
| 4 | `RESUMED` | S→C | `{replayed_count}` — end of replay |
| 5 | `RESYNC` | S→C | `{streams:[...], reason}` — gap too large; refetch state |
| 6 | `BEAT` | C→S | `{acks:[{stream, id, seq}]}` |
| 7 | `BEAT_ACK` | S→C | `{}` |
| 8 | `EVENT` | S→C | `{stream, id, seq}` + `t` + `d` |
| 9 | `SUBSCRIBE` | C→S | `{streams:[...]}` |
| 10 | `UNSUBSCRIBE` | C→S | `{streams:[...]}` |
| 11 | `TYPING` | C↔S | `{channel_id}` — ephemeral, never logged |
| 12 | `PRESENCE` | C↔S | `{status, custom?}` — ephemeral |
| 13 | `FAULT` | S→C | `{code, message, retryable, retry_after_ms}` |

Differences from the precedent in §6.3, all deliberate:

1. **Heartbeats carry acknowledgements.** `BEAT` includes per-stream high-water marks, so the
   server always knows what the client actually has, not just what it was sent. Resume
   becomes exact rather than best-effort, and §13.4's dedupe window shrinks.
2. **`RESYNC` is a first-class frame.** The precedent conflates "your session is gone,
   re-identify" with "your gap is too large" via Invalid Session plus a boolean.
   Distinguishing them lets the client keep its session and refetch only the affected
   streams, instead of tearing everything down.
3. **`gate_url` is in `HELLO`,** not in `READY`, so a client being drained learns where to go
   before authenticating.
4. **`caps_version` in `AUTH`** lets the server decide whether the client's cached capability
   semantics are current, and send a full permission snapshot if not.

Close codes, following the §6.3 three-way split (transient / stale-state / permanent) with
an explicit column, because `[DOC]` says the taxonomy exists to prevent reconnect loops:

| Code | Meaning | Client action |
|---|---|---|
| 4400 | malformed frame | reconnect, fresh session; log a client bug |
| 4401 | auth failed or token expired | refresh the token, then fresh session |
| 4403 | token valid but account cannot connect (banned, deactivated) | **stop.** do not retry |
| 4408 | heartbeat timeout | reconnect, resume |
| 4409 | session superseded by a newer connection | **stop.** do not retry |
| 4426 | protocol version unsupported | **stop.** prompt for client update |
| 4429 | command rate limit exceeded | reconnect after `retry_after_ms`, resume |
| 4500 | server error | reconnect with backoff, resume |
| 4503 | server draining | reconnect immediately to `gate_url`, resume |

Only 4403, 4409, and 4426 are terminal. Every terminal code corresponds to a user-visible
state, not a silent stall.

### 10.4 Gateway limits

- 60 client frames per connection per 30s, excluding `BEAT`. Over it: `FAULT` with
  `retry_after_ms`, then close 4429 on continued violation. `BEAT` is excluded so a
  rate-limited client can still prove it is alive.
- 64 KiB per client frame; over it, close 4400.
- 8 concurrent gateway connections per account; a 9th supersedes the oldest with 4409.
- Subscriptions are capped at 500 streams per connection; beyond that, the client subscribes
  lazily per visible channel.

---

## 11. Client architecture (sketch — not this phase)

Recorded only so §13 has something concrete to reconnect *to*.

- **Local store** as the single source of truth for the UI: channels, a windowed slice of
  posts per channel, marks, cursors, roles, and effective capabilities. The network writes to
  the store; the UI only ever reads from it.
- **Outbox** of pending writes, each with its idempotency key and attempt count, persisted
  across restarts (§13.3).
- **Three-state post rendering:** `pending`, `confirmed`, `failed`. A pending post is visible
  immediately, placed after the highest known `seq`, and reconciled when the server assigns
  its real `seq`.
- **Capability-driven UI.** Affordances come from effective capabilities (§12.7), so the
  composer disables itself rather than offering an action that will be refused. The server
  still enforces; the client merely stops lying to the user.
- **Original visual identity** (§14).

---

## 12. Authorization rules

### 12.1 Authentication

- Argon2id password hashing. Target parameters benchmarked to ~250 ms on production hardware,
  recorded with the hash, and re-hashed on login when parameters change.
- **Access tokens:** Ed25519-signed JWT, 10-minute TTL, carrying `sub` (account), `sid`
  (session), `jti`, `iat`, `exp`, and `cv` (capability-semantics version). Not stored
  server-side. Validated with a cached key set; key rotation by `kid`.
- **Refresh tokens:** opaque, 256 bits of CSPRNG, stored only as a SHA-256 hash, 30-day TTL,
  **single-use with rotation**. A reused refresh token invalidates the entire `family_id`
  lineage and logs a security event — the standard reuse-detection pattern, which turns token
  theft into a detectable event rather than a silent one.
- **Sign-in responses are uniform.** Unknown identifier and wrong password return the same
  `code`, same `message`, and same latency (constant-time path, dummy hash on the
  unknown-identifier branch). This is what §1.1 flagged as worth confirming in the
  precedent; we do it regardless.
- **MFA:** TOTP with a ±1 window, plus 10 single-use recovery codes stored hashed. Enabling
  MFA revokes all other sessions.
- **Revocation window.** A 10-minute access-token TTL means revocation is not instant. Closing
  it: the gateway holds a long-lived connection and checks a Redis revocation set on every
  reconnect and every token refresh, and a `session.revoked` event closes live connections
  immediately with 4401. The residual exposure is bounded by the TTL on REST only.

### 12.2 Authorization context

Every decision is a pure function over an explicitly loaded struct. No ambient state.

```rust
pub struct AuthzCtx {
    pub actor: AccountId,
    pub space: Option<SpaceCtx>,
    pub channel: Option<ChannelCtx>,
}
pub struct SpaceCtx {
    pub space_id: SpaceId,
    pub owner_id: AccountId,
    pub is_member: bool,
    pub is_banned: bool,
    pub muted_until: Option<Timestamp>,
    pub base_caps: Caps,                 // the base role
    pub roles: Vec<RoleSnapshot>,        // actor's roles: {id, rank, caps}
}
pub struct ChannelCtx {
    pub channel_id: ChannelId,
    pub kind: ChannelKind,
    pub is_explicit_member: Option<bool>, // Some(..) for chat, and for a 'members'
                                          //   thread; None when access is computed
    pub parent_visible: Option<bool>,     // thread only: CH_VIEW on the parent room
    pub role_grants: Vec<GrantRule>,     // rules for the actor's roles, with rank
    pub member_grant: Option<GrantRule>,
    pub slow_mode_secs: u32,
    pub last_post_at: Option<Timestamp>, // actor's own, for slow mode
}
```

### 12.3 Resolution algorithm

Our order, with the divergences from `[DOC]` §5.1 marked and justified.

```
fn resolve(ctx) -> Caps:

  // 0. Hard gates. These are not capabilities and cannot be granted.
  if ctx.space.is_banned:        return NONE
  if not ctx.space.is_member:    return NONE
  if channel is chat and actor not in channel_member:              return NONE
  if channel is thread and not channel.parent_visible:            return NONE
  if channel is thread and thread_access = 'members'
                       and actor not in channel_member:           return NONE

  // 1. Space base.
  caps = space.base_caps
  for role in space.roles: caps |= role.caps

  // 2. Owner and admin.
  if actor == space.owner_id:    caps = ALL
  else if caps has SPACE_ADMIN:  caps = ALL

  // 3. Grants — skipped only for the owner.
  //    *** DIVERGENCE 1 ***
  if actor != space.owner_id:
      // Shelf first, then the channel, so a room overrides the shelf it sits on. (Q9(b).)
      caps = apply_tier(caps, shelf_grants)
      caps = apply_tier(caps, channel_grants)

  // The documented order (§5.1, S1 and S6), within one scope:
  fn apply_tier(caps, grants) -> Caps:
      caps = apply(caps, grant_of(base_role))          // weakest
      role_allow = union of g.allow for role grants
      role_deny  = union of g.deny  for role grants
      caps = apply(caps, {allow: role_allow, deny: role_deny})   // allow wins at this tier
      caps = apply(caps, grant_of(actor))              // member tier: beats every role
      return caps

  // 4. Mute. Overrides everything except the owner.
  if space.muted_until > now and actor != space.owner_id:
      caps &= (CH_VIEW | CH_HISTORY)

  // 5. Implied denials, applied last so they cannot be re-granted above.
  if not caps.CH_VIEW:
      caps &= !(CH_POST | CH_POST_THREAD | CH_THREAD_CREATE | CH_ATTACH | CH_EMBED
                | CH_MARK_ADD | CH_MARK_JOIN | CH_PIN | CH_MENTION_BROADCAST
                | CH_MENTION_ROLE | CH_HISTORY)
  if not caps.CH_POST:
      caps &= !(CH_ATTACH | CH_EMBED | CH_MENTION_BROADCAST | CH_MENTION_ROLE)
  if not caps.CH_MARK_ADD and not caps.CH_MARK_JOIN:
      ; // nothing further implied
  return caps

fn apply(caps, rule) -> Caps:
  if rule is none: return caps
  caps &= !rule.deny     // ck_grant_disjoint guarantees allow & deny == 0
  caps |= rule.allow
  return caps
```

**Divergence 1 — admin does not bypass channel grants.**
`[DOC]` (§5.1) an `ADMINISTRATOR` holder gets all permissions and channel overwrites are
skipped entirely. We keep the all-capabilities part but **still apply channel grants** to
everyone except the space owner. Reason: "admin bypasses all channel rules" makes a private
room genuinely impossible to build — any admin is in it, always, and a space cannot have a
moderators-only room that excludes other admins. Only the owner is unconditionally
unstoppable, and the owner is the one account that can already reassign everything.

Cost, stated plainly: an admin can lock themselves out of a room. Mitigations — the owner can
always fix it, `GRANT_MANAGE` can always edit grants from the space settings screen (which is
not itself a channel), and the UI warns before saving a grant that would remove the editor's
own `CH_VIEW`.

**Divergence 2 — ~~role grants resolve by rank, and the highest rank wins~~ — REVERTED.**

Drafts 1–5 inverted the documented role tier: each role's grant applied separately in
ascending `rank`, so the highest-ranked role won per bit. **Draft 7 reverted it.** Hearth now
implements the documented union semantics exactly, as the `apply_tier` above shows.

Why it was there: `[DOC]` §5.1 unions all role allows and all role denies and applies them as
one step with deny first, so **an allow anywhere at the role tier beats a deny anywhere**. A
"Muted" role that denies `CH_POST` therefore fails to mute anyone who also holds a role with
a channel-tier `CH_POST` allow. Assumption **I4** held that this was a frequent operator pain
point, and the divergence existed to fix it.

Why it is gone (§7.4, S6): the *space* tier is allow-only — a role's `caps` can add
capabilities and can never subtract them — so a channel-tier deny applies to a capability
granted at the space tier and strips it. In the ordinary configuration, where members hold
`CH_POST` from the base role and a `Muted` role denies it on the channel, **the deny wins**.
The surprise needs an operator to have granted a channel-tier *allow* for `CH_POST` to
another role the member also holds, and even then the member tier — applied last, beating
every role — is a guaranteed escape hatch. That is too narrow to justify inverting a rule
every operator arriving from the precedent already knows.

What the revert bought, beyond conformance: resolution is no longer order-dependent, so a
tier reduces to two precomputed masks and `role_grant_order_does_not_change_the_answer`
asserts it. The stated cost of Divergence 2 — "cannot be reduced to two precomputed masks" —
is simply gone. `rank` now governs only §12.4, authority over people.

**`ux_role_rank` is still unique**, though resolution no longer needs it: §12.4's comparisons
must stay total, or two roles at the same rank could not be ordered for who-may-act-on-whom.

The surprising case is pinned rather than hidden, by
`a_role_tier_allow_defeats_a_role_tier_deny` in `authz.rs` and
`a_role_allow_defeats_a_role_deny_in_the_same_channel` end-to-end. Reverting a divergence is
not the same as pretending the behaviour it worried about is comfortable.

**Tier 0 — shelf grants (§16 Q9, answered (b)).**
A shelf carries grants that its rooms resolve through, as a coarser tier beneath the room's
own. Inheritance is **live**, not copied: there is no synced/not-synced flag, no propagation
step and nothing to drift. A room's own grant overrides its shelf's for the bits it names and
leaves the rest inherited. This is the precedent's affordance (S9) minus its state machine,
and the divergence is deliberate: a desynced channel in the precedent keeps a *snapshot* of
its category's permissions, which is a second source of truth.

Cost, stated plainly: a shelf grant is edited with space-level `GRANT_MANAGE` rather than a
per-room check, because a shelf has no capabilities of its own to check against. Someone who
can edit a shelf therefore influences rooms on it that they may not be able to see. The
escalation rule — nobody may allow a capability they do not themselves hold — is what keeps
that from being a privilege hole, and `a_grant_cannot_allow_what_its_author_does_not_hold`
asserts it.

**Kept from the precedent, deliberately:** separating `CH_VIEW` from `CH_HISTORY` (§5.1
`[INF]`), because read-on-join-only is a real pattern; and applying implied denials last, so
granting `CH_POST` on a room the member cannot view does not quietly create a write-only
channel.

### 12.4 Rank rules (who can act on whom)

`rank(actor)` = the maximum `rank` among the actor's roles, or `-1` with no roles. The base
role is rank `0`. The owner is `+∞`. Every member holds the base role implicitly, so a member
with no assigned roles stands at `0`, not `-1`; `-1` is reserved for a non-member, whom step 0
rejects before any rank question arises.

**Role creation takes no rank check.** A new role is inserted at the *bottom* of the order
(rank 1, shifting every other role up), so it begins below its creator and has authority over
nobody. Creating at the top — which Phase 4 tried first — makes `ROLE_MANAGE` useless to
every account except the owner, since the creator cannot outrank what they just made. Only
the no-escalation rule applies, and comparing against a rank *before* the shift is not merely
redundant but wrong, because the insert renumbers the thing being compared.

```
assign/remove role R to member M  requires ROLE_MANAGE
                                   and rank(actor) > R.rank
                                   and rank(actor) > rank(M)
edit role R                        requires ROLE_MANAGE and rank(actor) > R.rank
                                   and the caps being added ⊆ resolve(actor) at space scope
reorder roles                      requires ROLE_MANAGE; no role may be moved to or above
                                   rank(actor)
kick / ban / mute / rename M       requires the matching cap and rank(actor) > rank(M)
delete any post by M               requires CH_POST_DELETE_ANY; no rank check
                                   (moderation of content, not of people)
transfer ownership                 owner only, and requires MFA enabled on the owner account
```

`[DOC]` (§5.1) the precedent states equivalent rules but phrases them for bot accounts, and
whether humans are governed identically is `[UNK]`. We apply them uniformly to every actor,
human or integration, and the "can only grant capabilities you hold" rule is what stops
privilege escalation through role editing.

The `ux_role_rank` unique index means rank ties are impossible, so every comparison above is
total. Reordering is an atomic transaction over the whole space's roles.

### 12.5 Chats and threads

- A chat's participants are the authoritative access list. No space roles apply. No
  administrator of any space can read a chat.
- 1:1 chats dedupe via `chat_key.participant_digest` = SHA-256 over sorted participant UUIDs,
  so opening a chat twice reuses one channel.
- Group chats: 2–16 participants. Any participant may add another unless a creator-only flag
  is set. Leaving is permanent for that participant; the chat persists for the rest.

#### 12.5.1 Threads — access and membership

Draft 1 left this contradictory: §12.3 required explicit `channel_member` entry to read a
thread, which silently made every thread private, while nothing said how anyone got added.
Resolved as follows.

**A thread is public within its room by default.** `channel_member` on a thread is a
*participation* list used for notification routing and for the "threads you're following"
view — **it is not an access list.** This is the opposite of a chat, where it is.

```
view a thread          requires CH_VIEW on the PARENT ROOM, re-checked at read time
                       plus, if thread_access = 'members', membership in channel_member
read thread history    requires CH_HISTORY on the parent room
post in a thread       requires CH_POST_THREAD on the parent room (not CH_POST)
create a thread        requires CH_THREAD_CREATE + CH_VIEW on the parent room
```

`channel.thread_access` is `'room'` (default) or `'members'`:

- **`'room'`** — visible to everyone who can view the parent room. `channel_member` affects
  only notifications.
- **`'members'`** — visible only to listed members, *in addition to* needing parent-room
  `CH_VIEW`. Creating one requires `CH_THREAD_CREATE`; it cannot be used to escape the room's
  permissions, only to narrow them.

**How membership is acquired** (all kinds):

| Path | Effect |
|---|---|
| Creating the thread | creator is added |
| Posting in the thread | author is auto-added |
| Being @-mentioned in the thread | mentioned account is added, if it can view the thread |
| Explicitly added by a member with `CH_POST_THREAD` | added; for `'members'` threads this is the only inbound path besides creation |
| Explicit follow (`PUT /v1/channels/{cid}/membership`) | self-added to a `'room'` thread |
| Leaving (`DELETE /v1/channels/{cid}/membership`) | removed; for a `'members'` thread this also removes access |

**Parent-room access is always re-checked at read time**, never cached into
`channel_member`. Losing `CH_VIEW` on a room loses every thread in it immediately, with no
per-thread cleanup job — and a stale `channel_member` row can therefore never grant access.

Threads are also where §12.6's non-disclosure rules need care: a `'members'` thread must be
absent from the thread list for non-members, and its name must not appear in the parent
room's timeline for them. Both get negative tests in Phase 5.

#### 12.5.2 Blocking

Backed by the `block` table (§8.3) and the `/v1/me/blocks` endpoints (§10.1). Blocking is
**directional in storage, symmetric in effect**: one row means neither account can reach the
other in a chat.

```
on POST to a chat channel:
    if EXISTS (block where {account_id, blocked_id} = any ordered pair
               of (author, other_participant)):
        refuse with code "blocked"          -- not cap_denied; a distinct code (§10.2)
```

Rules:

1. **Chats only.** Blocking does not hide posts in a space room — that is moderation's job,
   not an individual's, and silently hiding room content breaks conversations for everyone
   else. A space room post from a blocked account renders collapsed with a reveal control.
2. **1:1 chats** with a block in either direction are read-only for both sides. History
   stays; neither can post. The chat is hidden from the blocker's list.
3. **Group chats** are not dissolved by a block. Both accounts may post; the blocker's client
   collapses the blocked account's posts locally. Enforcing a posting ban in a group would
   let one participant mute another for the whole group.
4. **Blocking removes any pending friend request** in either direction and prevents new ones.
5. **A new 1:1 chat** cannot be created with a block in either direction: `POST /v1/chats`
   returns `blocked`.
6. **Non-disclosure.** The blocked account is never told. `blocked` and "this account cannot
   receive chats" are the same error code with the same message, so a block is
   indistinguishable from a privacy setting.
7. **Not moderation.** Blocking never affects role resolution, visibility of rooms, or
   mention delivery in rooms. It is a chat-surface control only.

`[OBS] PENDING` (§3) — whether the precedent delivers, hides, or rejects a blocked DM, and
how it handles group DMs. Rules 2 and 3 are our own choices and the group-chat one in
particular is worth re-examining after that observation.

- **Storage is not end-to-end encrypted at v1,** and the product will say so plainly rather
  than implying otherwise. Chats are encrypted at rest and in transit, readable by the
  service. E2E for chats is a post-v1 design with its own key-management problem; promising
  it before building it would be the worse choice.

### 12.6 Non-disclosure rules

A member who lacks `CH_VIEW` on a channel must not be able to learn it exists.

1. Channel listings omit it entirely (**I5**, §7.4 — confirm in §2.2's observation pass).
2. Direct fetch returns `not_found`, never `cap_denied` (§10.2).
3. Search filters by effective capability **before** ranking, not after, so result counts
   cannot be used to probe. Specifically: the search query joins against the set of channels
   the actor can view, computed per query; it never filters a superset afterwards.
4. Mention autocomplete and member lists are scoped to the channel in view.
5. A post quoted by a `reply_to_id` from a channel the actor cannot view renders as
   "unavailable", with no author, no body, no timestamp.
6. Audit entries referencing an invisible channel show the action but not the channel name.
7. Shelves containing only invisible rooms are omitted — a visible empty shelf is itself a
   disclosure.
8. `mention_count` and unread badges are never computed for invisible channels.

Each of these gets an explicit integration test asserting the *negative* — that the name does
not appear in the response body — because this is the class of bug that reviews miss.

### 12.7 Effective capabilities, exposed

`GET /v1/channels/{cid}/effective-caps?account_id=...` returns the resolved bitset plus a
**step-by-step trace** of how it was reached: the base, each role contribution, each grant
applied in order, the mute clamp, and the implied denials.

Requires `GRANT_MANAGE` to query another account; any member may query themselves.

§5.2 asks whether the precedent exposes such a view (`[OBS] PENDING`). We expose it
regardless, because Divergence 2 makes resolution order-dependent, and order-dependent
permission systems are unusable without a way to see the order. It is also the client's
source for capability-driven UI (§11), and it makes the entire resolution path
black-box-testable.

---

## 13. Offline and reconnect behavior

**At-least-once delivery is Hearth's design choice, not something inherited from any
precedent.** Our gateway commits to it: every event written to the log is delivered at least
once to each subscribed session that is live or that resumes within the resume window
(§13.2), and a session that cannot be served that way is told to `RESYNC` rather than left
with a silent gap. Duplicates are permitted and expected.

What §6.3 cites from the published docs is narrower and separate: the **resume** design —
replay from a client-supplied sequence number, terminated by an explicit end-of-replay event.
That precedent is worth following and §13.2 follows it. The delivery guarantee on top of it
is ours.

Both halves drive the same two requirements: **idempotency** for duplicates (§13.4), and
**acknowledgement-carrying heartbeats plus `RESYNC`** for loss (§13.1–§13.2).

### 13.1 Streams and acknowledgement

Three stream kinds, each with its own monotonic `seq`:

| Stream | Carries |
|---|---|
| `channel:{id}` | posts, edits, deletes, marks, pins, typing (ephemeral, not logged) |
| `space:{id}` | roles, grants, rooms, shelves, membership, bans, audit |
| `account:{id}` | cursors, chat list changes, notification prefs, session events |

A client acknowledges per stream on every `BEAT` (§10.3). The server stores the high-water
mark per (session, stream) in Redis with the session's TTL. Resume then replays from what the
client **has**, not from what the server last **sent** — the reason acknowledgements ride on
heartbeats rather than being a separate frame.

### 13.2 Reconnect ladder

```
disconnect
   │
   ├─ terminal close (4403 banned, 4409 superseded, 4426 version)
   │     → stop. show a specific user-visible state. no retry.
   │
   ├─ 4401 auth
   │     → refresh the access token
   │        ├─ refresh succeeds → fresh AUTH, new session
   │        └─ refresh fails    → sign out, show sign-in
   │
   └─ anything else (network drop, 4408, 4429, 4500, 4503, no close code at all)
         → backoff, then RESUME with stored session_id + acks
              ├─ RESUMED      → replay applied; banner clears; no reload
              ├─ RESYNC       → refetch affected streams from REST, keep session
              └─ 4401/4400    → fresh AUTH, full state load
```

**Backoff:** full jitter — `delay = random(0, min(cap, base * 2^attempt))` with `base` 500 ms
and `cap` 30 s, reset on a successful `RESUMED` or `READY`. Full jitter rather than
exponential-with-jitter because it is the variant that actually avoids reconnect
thundering-herds. `[DOC]` the precedent applies the same reasoning to the *first heartbeat*,
multiplying the interval by a random factor in [0,1) to spread clients out; we apply it to
reconnects, where the herd is far larger.

**No-close-code disconnects resume.** `[DOC]` the precedent treats a disconnect with no close
code as resumable, and that is right — it is the signature of a network drop, which is the
most common case of all.

**Clean close destroys the session, deliberately.** WebSocket 1000/1001 from the client means
"I am leaving" and invalidates the session. A client that wants to resume must close
abnormally. `[DOC]` this is precisely the precedent's rule, and it is the right encoding: the
close code carries intent, so the server does not have to guess.

**Resume window (D9):** the event log is retained **7 days**, but a session's resume window is
**30 minutes** of idle time, after which the session record expires and the client must
re-`AUTH`. Within the window, a gap larger than **2,000 events on one stream**, or **20,000
across all streams**, triggers `RESYNC` for the affected streams rather than a replay —
refetching 50 posts is cheaper than replaying 5,000 events, and it bounds worst-case replay
cost. The numbers are first guesses to be tuned against real distributions.

**Server draining:** before shutdown the gateway sends `HELLO`-provided `gate_url` targets via
`FAULT`, then closes 4503. Clients reconnect immediately, without backoff, since the server
asked them to.

### 13.3 Offline writes — the outbox

Reads come from the local store, so the app is browsable offline. Writes queue.

```
user acts
   │
   ├─ validate locally (length, capability from §12.7, slow mode)
   │     fails → refuse now, inline, no queue entry
   │
   └─ append to outbox: {idem_key: uuid_v7(), op, payload, attempts: 0}
         │
         ├─ render optimistically: post in `pending` state
         │
         └─ drain when connected, in order per channel
               ├─ 2xx          → `confirmed`; replace local id with server id + seq
               ├─ 409 idem     → already applied; adopt the server's post; `confirmed`
               ├─ 4xx terminal → `failed`; show the reason; offer retry or discard
               └─ 5xx / network→ keep; retry with the §13.2 backoff
```

- **Per-channel ordering.** The outbox drains one channel's writes sequentially so two posts
  sent offline arrive in the order typed. Different channels drain concurrently.
- **Persisted across restarts.** A queued post survives quitting the app. On launch, pending
  posts are shown as pending, not silently dropped.
- **Bounded.** 200 entries or 7 days per channel, whichever first; beyond that the oldest
  pending writes are marked `failed` with an explicit reason rather than retried forever.
- **Marks and cursors are last-write-wins, not queued.** A reaction toggled offline resolves
  to its final state; replaying each toggle would be absurd. Cursors likewise: only the
  highest `read_seq` is sent.
- **Edits and deletes of a still-pending post** collapse into the queued entry rather than
  queueing a second operation against an ID the server has never seen. A delete of a pending
  post removes the entry outright.

Whether the precedent echoes optimistically at all is assumption **I1** (§7.4), `[OBS]
PENDING` in §4.1. If it does not, this design still stands — it is a better experience — but
the pending/failed visual states need design work we would otherwise copy the shape of.

### 13.4 Idempotency

Because our delivery commitment is at-least-once in both directions (§13):

- **Writes.** `POST /v1/channels/{cid}/posts` requires an `Idempotency-Key` header, a UUIDv7
  generated by the client at compose time. `ux_post_idem` on `(channel_id, author_id,
  idem_key)` makes a duplicate submission return the **original** post with `409 conflict`
  and code `idempotency_mismatch` only if the body differs; identical bodies return `200` with
  the original post. Keys are retained 7 days. Every mutating endpoint accepts the header;
  it is required only where a duplicate is user-visible.
- **Reads / events.** Clients key received events by `(stream, seq)` and discard any `seq` not
  greater than their high-water mark. Applying an event twice must be a no-op by
  construction: posts are keyed by ID, marks by `(post, account, emoji)`, cursors are
  max-merged. No event handler does a relative update (`count += 1`) — every one sets absolute
  state, which is what makes replay safe.
- **Workers.** Job consumers are idempotent on `(event_stream, event_seq)` via a processed-set
  with a 7-day TTL, so a redelivered notification job does not double-send a push.

### 13.5 Degraded states, user-visible

Each is a defined state with its own copy, not an exception trace:

| State | Trigger | Shown as |
|---|---|---|
| `connecting` | first connect, or reconnect in progress | subtle bar, attempt count after 3 tries |
| `offline` | no connection, backoff active | persistent bar; composer stays enabled, writes queue |
| `resyncing` | `RESYNC` received | brief indicator on the affected channel only |
| `history_gap` | resume window exceeded for a channel | explicit divider in the timeline with a "load" action |
| `throttled` | slow mode or rate limit | countdown on the send control, composer stays editable |
| `send_failed` | terminal 4xx on an outbox entry | inline on the post, with the reason and retry/discard |
| `access_lost` | kicked, banned, or room deleted while open | replaces the pane; never a blank screen |
| `update_required` | close 4426 | blocking notice with an update action |

The invariants: **never a blank pane, never a raw error code, never a silent stall**, and
`history_gap` is always visible rather than quietly showing an incomplete timeline. §6.2's
observation pass exists mostly to pressure-test this table against a mature product's.

---

## 14. Branding and UI

- **Name:** working title **Hearth**. Trademark clearance is a prerequisite before any public
  use; treat the name as provisional.
- **Identity:** original wordmark and icon, commissioned or generated for this project. No
  resemblance to any existing chat product's mark, silhouette, or color.
- **Palette:** our own, built from a single accent plus a neutral ramp, with light and dark
  themes derived from the same tokens. Explicitly **not** a blurple/indigo-on-dark-grey scheme.
- **Type:** an open-licensed family (e.g. Inter or Source Sans 3) with licensing recorded in
  `THIRD_PARTY.md`.
- **Icons:** one open-licensed set, or original, with the license recorded.
- **Sounds:** original or clearly-licensed; none sampled from any existing product.
- **Copy:** written from scratch. No string lifted from any product's UI, including error and
  empty-state text.
- **Layout:** industry-standard chat conventions are used — a navigation rail, a channel list,
  a message timeline, a composer, a member list — because they are genre conventions, not
  anyone's trade dress. Specific spacing, density, component shapes, motion, and
  information hierarchy are ours. Three concrete departures already planned: a single unified
  conversation list that merges spaces and chats by recency; threads as an inline expandable
  region rather than a side panel; and the capability trace from §12.7 surfaced as a
  user-facing "why can't I post here?" explainer.
- **Accessibility as a gate, not a polish pass:** WCAG 2.2 AA contrast, full keyboard
  operation, visible focus, screen-reader labels on every control, respect for
  `prefers-reduced-motion`, and no meaning conveyed by color alone. Verified per phase, not at
  the end.

---

## 15. MVP implementation plan

Each phase ends in something demonstrably working. No phase is "infrastructure only".

### Phase 0 — Foundations (~1 week)

Cargo workspace per §9.1. Postgres and Redis via docker-compose. `sqlx::migrate!` wired.
`tracing` + `metrics` + `/healthz` + `/readyz`. Error envelope (§10.2) as a typed
`ApiError`. CI: `fmt`, `clippy -D warnings`, `test`, `cargo deny`, migration round-trip.
`hearth-testkit` with a fake clock and a fake bus.
**Done when:** CI is green and a request produces a trace-correlated structured log.

### Phase 1 — Identity (~1.5 weeks)

Register, login, refresh rotation with reuse detection, logout, session list and revocation.
Argon2id. TOTP enrolment and verification plus recovery codes. Profile read and update.
Uniform sign-in errors with a constant-time path.
**Done when:** two accounts exist, each can sign in, rotate tokens, enumerate and revoke their
own sessions; a replayed refresh token provably kills its family; register/login timing is
indistinguishable between unknown-identifier and wrong-password.

### Phase 2 — Spaces, rooms, posts (~2 weeks)

Space create/edit/delete. Shelves and rooms. The `channel` abstraction (§8.3). Post create,
edit, delete, with per-channel `seq` assignment inside the insert transaction. `seq`-based
pagination, `before` and `around`. The transactional outbox writing `event` rows. Idempotency
on post create.
**Done when:** two accounts post in a shared room over REST, pagination is stable under
concurrent inserts, and every post has a matching `event` row written in the same transaction.

### Phase 3 — Gateway (~2 weeks)

WebSocket per §10.3: `HELLO`/`AUTH`/`READY`, heartbeats with acknowledgements, Redis fan-out,
subscribe/unsubscribe, `RESUME` with replay and `RESUMED`, `RESYNC` on oversized gaps, the
full close-code taxonomy, frame and connection limits, `TYPING` and `PRESENCE` as ephemeral.
**Done when:** account A posts and account B sees it live; killing B's socket for 5 minutes and
resuming replays exactly the missed posts, with no duplicates and no gaps; a 10,000-event gap
produces `RESYNC` instead of a replay; each close code produces the documented client action.

### Phase 4 — Roles and grants (~2 weeks)

Roles with ranks and capability bitsets. Role assignment. `grant_rule` with the disjointness
constraint. The §12.3 resolver as a pure function in `hearth-domain`. Rank rules (§12.4).
Non-disclosure rules (§12.6) with negative tests. `effective-caps` with its trace (§12.7).
Audit log.
**Done when:** a hidden room is absent from listings, returns `not_found` on direct fetch, is
absent from search, and renders as "unavailable" when quoted — each asserted by a test on
response **bodies**; a `Muted` role reliably denies posting to a member who holds a posting
role (see below); and the resolver has exhaustive unit tests with no database.

**Restated after the Divergence 2 revert (Draft 7).** The muting criterion as written above
assumed rank-ordered resolution and is not achievable under the documented semantics, which
Hearth now implements. What is asserted instead, and is the configuration operators actually
use: a channel-tier deny strips a capability granted at the space tier, so a `Muted` role
silences a member in that room while leaving every other room untouched
(`a_channel_deny_silences_a_member_who_can_post_elsewhere`). The case the original criterion
demanded — a deny beating a *channel-tier allow* on another role — is now asserted to behave
the documented way instead (`a_role_allow_defeats_a_role_deny_in_the_same_channel`), with the
member tier as the escape hatch. Rank is no longer part of this answer.

**Two criteria are deferred, not met.** "Absent from search" and "renders as unavailable when
quoted" are §12.6 rules 3 and 5. Neither surface exists yet: search arrives in Phase 7, and a
quoted-reply preview in Phase 6 (a post carries `reply_to_id` from Phase 2, but nothing
renders the quoted post). Both are added to those phases' done-criteria rather than being
quietly dropped. The other six §12.6 rules that have a surface today are tested on response
bodies.

### Phase 5 — Chats and threads (~1.5 weeks)

1:1 and group chats with `chat_key` dedupe. The `block` table and `/v1/me/blocks` endpoints,
with the §12.5.2 rules. Threads rooted at a post, `thread_access` of `'room'` and `'members'`,
the six membership-acquisition paths, and parent re-check at read time.
**Done when:** a chat between A and B is unreachable from any space role including the space
owner's, confirmed by test; a thread loses access the instant its parent room does, with a
stale `channel_member` row proven not to grant access; a `'members'` thread is absent from
non-members' thread lists and its name absent from the parent timeline (negative tests); a
block makes a 1:1 chat read-only in both directions and is indistinguishable from a privacy
setting to the blocked account.

**Status (Draft 8): met, with one criterion restated.** All four clauses are asserted in
`crates/hearth-api/tests/chats.rs`, on response **bodies** rather than status codes. The
restatement: "its name absent from the parent timeline" has **no surface to test** — a thread's
name appears in a timeline only once a client renders a thread affordance under its root post,
and no such payload exists before the web client in Phase 10. What is asserted instead is that
a `'members'` thread is absent from `GET /v1/channels/{cid}/threads`, absent from the socket's
`READY.heads`, and `not_found` on direct fetch, on history and on post. The timeline clause
moves to Phase 10 rather than being claimed here.

Two §12.5.1 membership paths were **not** implemented in Phase 5, and neither was deferred
silently: mention-based addition (path 3) needed write-time mention extraction, which is
Phase 6; and "added by a member with `CH_POST_THREAD`" is implemented as `POST
/v1/channels/{cid}/members/{aid}` rather than as an implicit effect of mentioning someone. The
other four paths — creator, poster auto-follow, explicit follow, leaving — were live and tested
from Phase 5.

**Path 3 was implemented in Draft 12, after an audit found it had been dropped.** Phase 6
delivered the mention extraction path 3 was waiting on and never wired this up, and Phase 6's
change-log entry did not record the omission either — it fell through the hand-off between
phases rather than being a deliberate deferral. All six paths are now live. Its rules, which
the §12.5.1 table states and `activity::fanout` implements:

- **Direct mentions only.** `@all` and role mentions do not add anyone. The table says
  "@-mentioned", meaning named; and a broadcast resolving to a membership insert would turn
  one post into an unbounded write against the participation list. A reply ping is likewise
  not a mention for this purpose.
- **Never for a `'members'` thread.** The table makes explicit addition "the only inbound path
  besides creation" there, because in a `'members'` thread `channel_member` *is* the access
  list — so a mention that added someone would let anyone able to post in the parent room
  admit themselves to a private thread by naming themselves in it.
- **Only if the account can view the thread**, which for a thread resolves through the parent
  room's `CH_VIEW`.
- **Applied after the post commits**, in the fan-out, because the condition needs the
  capability resolver per mentioned account and the fan-out has just run it for each
  recipient. Resolving N accounts inside a write transaction holding row locks would be the
  same work in a worse place. The consequence — a fan-out failure loses the follow — is
  acceptable exactly because for a `'room'` thread `channel_member` is a participation list
  and not an access list, so a lost row costs an auto-follow and never visibility.

### Phase 6 — Marks, pins, read state, notifications (~1.5 weeks)

Marks with the add/join split (§8.5). Pins. Cursors with max-merge. Write-time mention
extraction. Notification preference resolution (global → space → channel) and `mention_count`
maintenance. Worker-driven delivery with idempotent job consumption.
**Done when:** unread and mention state is consistent across two signed-in devices for one
account; a mention in a muted channel behaves per the resolved preference; a redelivered
notification job sends once; and — carried over from Phase 4 — a post quoted by `reply_to_id`
from a channel the reader cannot view renders as "unavailable" with no author, body or
timestamp (§12.6 rule 5), asserted on the response body.

**Status (Draft 9): met.** All four clauses are asserted in
`crates/hearth-api/tests/activity.rs`. Two notes on what "per the resolved preference" turned
out to mean, since §6 of the recon half is entirely unobserved and this section specified only
the shape:

- **Mute semantics are Hearth's own design**, stated in `hearth-domain/src/notify.rs`: a mute
  suppresses *delivery* and nothing else, so a mention still increments `mention_count` and the
  badge still appears. Silencing a direct mention outright is the notification failure people
  describe as the product being broken; an unwanted badge is a mild annoyance. The cost is that
  a muted channel can still show a number, which some people read as the mute not working.
- **Default level depends on channel kind**: `all` in a chat or a thread you are in, `mentions`
  in a room. A room can hold hundreds of people, so defaulting it to `all` makes joining a busy
  space an immediate flood the person then has to switch off.

The mention syntax is `@[<uuid>]`, `&[<uuid>]`, `#[<uuid>]` and `@all` — bracketed, so a bare
`@` in prose pings nobody and no escaping rule has to be learned, and id-based, so a mention
survives a rename and a freed handle cannot silently redirect existing mentions at someone else.

### Phase 7 — Search (~1.5 weeks)

Postgres full-text to start: `tsvector` column, GIN index, `websearch_to_tsquery`, filters per
§10.1, `ts_rank_cd` ranking, cursor pagination, jump-to-context via `around`.
Capability filtering applied **inside** the query (§12.6.3).
**Done when:** search never returns a post from a channel the actor cannot view — asserted
against a deliberately adversarial fixture — and a deleted post leaves the results
immediately.
Deferred: an external index. Postgres FTS is adequate well past MVP and adding OpenSearch
early buys an operational burden before there is traffic to justify it.

**Status (Draft 10): met.** Both clauses are asserted in `crates/hearth-api/tests/search.rs`.
The adversarial fixture is `search_never_returns_a_post_from_a_channel_the_actor_cannot_view`:
one needle planted in a room denied `CH_VIEW`, a `'members'` thread the actor is not in, a chat
between two other accounts, and a space the actor never joined — plus one visible room, so an
empty result set cannot pass the test by accident. The owner of the same fixture finds all five,
which proves the single hit is a restriction rather than an indexing failure.

Rule 3 is implemented as `access::searchable_channels`, which resolves the visible channel set
**before** the query and passes it in; `store::search::search` takes the set as a required
argument, so there is no code path that searches broadly and trims afterwards. Resolution is
batched per space — member facts and both grant tiers once — and threads resolve from their
**parent room's** grant rows with `ChannelShape::Thread`, never from their own, because a thread
carries no grant rows and reading its id would find none and treat a locked-down room as open.

Three things worth recording:

- **No total hit count is returned, deliberately.** A truthful total would have to be computed
  over the same restricted set, in which case it tells the actor nothing they cannot already
  see; an untruthful one is the oracle rule 3 exists to prevent. What is returned instead is
  `channels_searched` — the actor's *own* access surface, which explains an empty result without
  describing anything out of reach, and which
  `the_channel_count_is_the_actors_own_surface_and_not_a_probe` pins by adding an invisible room
  and asserting the number does not move.
- **`simple` does not stem.** §8.3 chose that configuration, and the consequence is that "run"
  does not match "running" — asserted in `search_does_not_stem` rather than left to be
  discovered. Picking a language configuration would stem correctly for one language and wrongly
  for every other, and there is no per-space language setting to choose from. Changing this
  means adding one and reindexing.
- **`websearch_to_tsquery`, not `to_tsquery`.** It is total: it never raises on malformed input,
  so there is no query syntax to police. `a_search_term_that_looks_like_tsquery_syntax_is_harmless`
  asserts that, so a later change to `to_tsquery` for operator support cannot pass quietly.

### Phase 8 — Media (~1 week)

Presigned uploads, server-side type sniffing (never trusting `Content-Type` or the filename),
size caps, image derivative generation in the worker, a `scan_state` gate before an attachment
becomes visible, signed delivery URLs.
**Done when:** a mislabelled file is rejected by content sniffing, not by extension; an
attachment is invisible until `scan_state = 'clean'`.

**Status (Draft 11): met.** Both clauses are asserted in `crates/hearth-api/tests/media.rs`,
by the two tests named after them. The mislabelling test covers four shapes of the same lie,
including the converse case that proves the extension is genuinely ignored: real PNG bytes
offered as `text/plain` are refused for *disagreeing*, not accepted because the label said
text, and the same bytes with no claim are stored as a PNG. The visibility test forces all
three scan states in turn and asserts the attachment is absent while pending or rejected and
returns when clean, so the gate is shown to read live state rather than a cached decision.

Recorded, because the field name promises more than the code does:

- **No malware scanning exists.** `scan_state = 'clean'` means the stored bytes still match
  their recorded digest and the type still matches the bytes. That is worth having — it
  catches a disagreement between what was validated and what was written — but it is not a
  virus scan, and `hearth-media::scan`'s own documentation says so. A real engine slots in as
  another `Verdict::Rejected` branch with no caller changes.
- **Nothing decodes an untrusted image.** Dimensions come from header fields, not a decoder,
  so there is no `image` dependency and no memory-unsafe parser in the request path. A
  derivative pipeline, if one is ever built, belongs in a sandboxed worker. **Image derivative
  generation, named in this phase's prose, is therefore not implemented** — it is not part of
  the done-criteria, and building it would mean running exactly the code this avoids.
- **Presigned targets are typed JWTs**, reusing §12.1's discipline rather than a new HMAC key.
  A media grant has no `sid` and cannot authorize an API request; an access token cannot sign a
  download. The asset id is verified inside `verify_media_grant` rather than compared by each
  call site, so no new endpoint can omit the check.
- **A signed URL is re-authorized on use.** Access can be revoked inside the 15-minute window,
  and delivery re-resolves reachability and scan state on every request.

### Phase 9 — Client and offline (~3 weeks)

Web client with the local store, the persisted outbox (§13.3), three-state post rendering, the
reconnect ladder (§13.2), the degraded-state table (§13.5), capability-driven affordances, and
the §14 identity.
**Done when:** with the network off, the app is browsable, three posts can be composed, and on
reconnect all three arrive in order exactly once; every state in §13.5 is reachable in a demo
script; a hard quit with pending writes loses nothing.

**Status (Draft 16): partly met — the behaviour is met and asserted; the identity is not.**
`clients/web`, TypeScript and React per §16 Q6, 155 tests.

| Done-criterion | Where it is asserted |
|---|---|
| Offline compose of three posts, arriving in order exactly once | `gate/drain.test.ts`, first case: three posts queued with no network, then drained against a recording double. Asserts the **order offered**, that each key is offered once per success, and that exactly three confirmed posts exist with no duplicates. |
| A hard quit with pending writes loses nothing | Same file, second case: the drain is interrupted after the first send succeeds, the database is closed and reopened — which is what a reload does — and the remaining two are delivered in order, under their original keys, with the first never re-offered. |
| Browsable with the network off | Reads come from the local store (`store/db.ts`); nothing in the read path touches the network. |
| Every state in §13.5 reachable | `ui/states.test.tsx` renders **all nine** and asserts §13.5's invariants over each: words rather than a blank pane, no raw code or machine string, a live region, and a glyph so nothing depends on colour. Stronger than the demo script the criterion asks for, and it keeps holding when nobody is running the demo. |

**Nine states, not eight.** §13.5's table has eight rows, but §13.2's ladder names **three**
terminal close codes — 4403, 4409, 4426 — and requires each to "show a specific user-visible
state". The table supplies copy for 4403 (`access_lost`) and 4426 (`update_required`) and
**none for 4409**. It is not folded into `access_lost`: that row means "kicked, banned, or room
deleted", and telling someone they have lost access when they have merely opened the app
elsewhere would be false, with a different remedy. Added as `superseded`; §13.5's table should
gain the row.

**What is not met.** The §14 identity: there is no original wordmark or icon (the header
typesets the name, which is not a mark), no icon set with its licence recorded, and no
`THIRD_PARTY.md`. The palette *is* done and is §14-compliant — one warm accent and a warm
neutral ramp, explicitly not blurple-on-dark-grey — and every foreground/background pair it
defines is checked against WCAG 2.2 AA in both themes by `ui/contrast.test.ts`, which parses
`tokens.css` rather than taking a comment's word for it. Sign-in is not built, so the client
cannot yet reach a live server: `Connection` is tested against a socket double, and the gateway
has never been driven from a browser. Radix and TanStack Virtual were named in §16 Q6 and are
**not** used — the components here are small enough not to need them, and the timeline is not
virtualized, which will matter at a few thousand posts.

### Phase 10 — Hardening (~2 weeks)

Two-tier rate limiting. `cargo-fuzz` on the markup parser and the event decoder. Load test of
the gateway: target 10k concurrent connections per instance, measuring fan-out latency at
p50/p99. Backup and point-in-time-recovery drill, including a restore rehearsal. Retention
jobs for the event log and idempotency keys. Accessibility audit. Threat model review.
`audit_release_exposure` run against **our own** binaries to check for leaked symbols or
embedded secrets.
**Done when:** the load target is met with p99 fan-out under 250 ms, a restore drill succeeds
from backup alone, and the accessibility audit passes AA.

**Total: roughly 19 weeks of focused work for one developer**, server-heavy. The client phase
is the least certain estimate by a wide margin.

### Explicitly out of MVP scope

Voice and video. Stage/broadcast rooms. Forum rooms. Screen sharing. Bots, an app platform,
or slash commands. Webhooks beyond the schema placeholder. Custom emoji packs. Stickers.
Polls. Federation. E2E-encrypted chats. Moderation automation. Mobile clients. Payments.
Scheduled posts. Message translation.

Each is a real product, not a feature. The `channel` abstraction (§8.6 D2) and the capability
bitset (§8.5) are the two places where that future growth was designed for, and they are the
two places to look before adding any of it.

### Invites

Never assigned to a phase. Draft 4 recorded them as "Phase 7"; Phase 7 turned out to be search
and the hand-off was dropped, so the `invite` table and §8.5 bits 5 and 6 sat unused through
every phase that followed.

**Status (Draft 14): met.** All five §10.1 endpoints exist, `max_uses` is exact under
concurrent accepts, and the `invite_only` gate that Phase 2 could only refuse is now
satisfiable. Nothing here is deferred.

### The background worker

Not a phase of its own in Draft 1, which assumed each phase would publish its own events and
drain its own queues. It became one piece of work because three phases had each left something
enqueued with nothing consuming it: Phase 2's event log (25 kinds appended, one published),
Phase 6's `notify_job` queue, and Phase 8's `pending` assets.

**Status (Draft 13): met.** All 25 event kinds are delivered live; the notification queue is
drained; stranded assets are settled. Two things are **not** done and are not claimed:

- **There is no notification transport.** No phase of §15 specifies email or push, so delivery
  records what it would have sent and sends nothing. This is stated in `delivery.rs`, in the
  README and here rather than left for someone to discover from an empty inbox.
- **No destructive jobs.** Event-log partition retention (§8.6 D9) and orphaned-blob collection
  would delete user data on a timer and neither is needed for anything to work.

---

## 16. Open questions for you

Answers change the design, so they are worth settling before Phase 0.

1. **Scale target.** Tens of users, or tens of thousands? The §9 architecture is sized for low
   tens of thousands of concurrent connections. A smaller target would let Phase 3 drop Redis
   and fan out in-process, saving real time.
2. **Self-hosted or managed?** Self-hosting makes the operational surface a product
   requirement and pushes toward a single-binary deployment with embedded defaults.
3. **Divergence 2 (§12.3) — keep or revert? — ANSWERED, reverted in Phase 4 (Draft 7).**
   Reverted on the evidence in S6, which undercut assumption **I4** (§7.4). The documented
   union semantics are now implemented exactly. The surprising case is pinned by a test rather
   than hidden, and reverting removed the order-dependence that was Divergence 2's stated
   cost. See §12.3 for the full argument. No longer open.
4. **Read state server-side (§8.4, assumption I3)?** Client-local read state would be
   significantly cheaper and would shrink Phase 6.
5. **Threads in MVP at all?** Phase 5 could ship chats only and defer threads, saving ~1 week.
   The `channel` abstraction means adding them later is genuinely cheap.
6. **Web client framework — ANSWERED on 2026-12-20: TypeScript + React.** Vite, Dexie over
   IndexedDB for the local store and the persisted outbox, and hand-written wire types. A
   desktop wrapper was considered and deferred: a Tauri shell is additive on top of this
   choice, so nothing is foreclosed.

   **Correction (Draft 16).** This answer originally said the API client would be *generated
   from the `utoipa` OpenAPI schema*, and leaned on that to dismiss the drift objection. That
   was wrong, and it was wrong when written. `utoipa` is a dependency and about 32 DTOs carry
   `ToSchema`, but there are **no** `#[utoipa::path]` annotations, **no** `OpenApi` document
   struct, and nothing serving a spec — so there is no schema to generate from. §9.2's tooling
   table claims "OpenAPI generated from the handlers, so it cannot drift", which describes an
   intention rather than the code. Producing a real schema means annotating roughly sixty
   handlers; that is API-documentation work, it belongs with Phase 10, and it was recorded as
   outstanding rather than quietly folded into Phase 9.

   So the drift objection stands, and is answered differently: only the endpoints the client
   actually uses are typed, which is a much smaller surface, and the two places where the
   client mirrors something the server *computes* rather than merely echoes — the capability
   bitset and the gateway's op and close codes — are guarded by tests that parse `caps.rs` and
   `gate.rs` and fail on any disagreement, in either direction. Plain data shapes have no such
   guard: a field renamed on the server surfaces as `undefined` in the client. That is the
   honest residual cost of this decision.

   Chosen on where the risk in Phase 9 actually sits. Its done-criteria are a persisted outbox
   that survives a hard quit, offline browsing, and exactly-once ordered replay on reconnect —
   a persistence and state-machine problem, not a rendering one. The framework's job is
   therefore to de-risk everything *around* that: §14 makes WCAG 2.2 AA a gate rather than a
   polish pass, and a chat timeline needs virtualization. Those are the two places where a
   large, tested component ecosystem is worth more than elegance.

   **A Rust client was the real alternative and was measured, not guessed.** Its argument is
   strong: `hearth-domain` compiled to wasm would let the client run *the same* `authz::resolve`
   as the server, making capability-driven affordances and §12.7's "why can't I post here?"
   explainer exact rather than a reimplementation. It does **not** compile to
   `wasm32-unknown-unknown` today — `jsonwebtoken` pulls in `ring`, whose C sources fail under
   `clang --target=wasm32-unknown-unknown`, and `uuid` needs its `js` feature with
   `getrandom`'s `wasm_js` backend. Both are fixable by feature-gating `auth` out of a client
   build, but that is a refactor of the crate first, so the headline benefit is not available
   for free. Recorded here because the next person to propose a Rust client will have the same
   good idea.

   **If you want to reverse this**, the cost is bounded: the generated API client and the
   §13.3 outbox state machine are the portable parts, and only the view layer is thrown away.
7. **Name.** "Hearth" is a working title with no trademark clearance behind it. Still open,
   and still a prerequisite before any public use.
8. **Observation session (§7.6)** — do you want to run it, and when? 128 `[OBS] PENDING`
   items are waiting on it (down from 132; four were settled from first-party documentation on
   2026-12-17, see §0.6 S6–S10). Phases 0–3 do not depend on any of them. Phase 4's dependency
   has shrunk to **four** items in §5.2, of which only three are genuinely observation-only:
   the hierarchy-violation error state, propagation latency, and whether a revoked permission
   loses the user's draft. Phase 9 still depends on §6.2 in full.
9. **Should shelves carry grants that rooms inherit? — ANSWERED (b), built in Phase 4.**
   Taken without waiting, because Phase 4 could not settle the grant schema around an open
   question and option (b) is additive: a shelf grant is one more resolution tier, not a state
   machine. §8.6 D1 made a `shelf` purely organizational; S9 shows the precedent treats a
   category as a permission-propagation mechanism with an explicit **synced / not-synced**
   state, where a synced channel's grants "completely match" the category's, and editing a
   single grant breaks the sync. The copying problem was real: twenty rooms configured alike
   meant twenty unlinked copies.

   Built as option (b): a `shelf_grant` table of the same shape as `grant_rule`, resolved as a
   coarser tier beneath the channel's own, with **live** inheritance — no flag, no propagation
   step, nothing to drift. Option (c), the full sync state machine, was rejected for keeping a
   second source of truth (a desynced channel holds a snapshot). Option (a) was rejected for
   leaving the affordance unbuilt.

   **If you want (a) or (c) instead, say so**: (a) is dropping one tier from `apply_tier`'s
   caller and one table; (c) is additive on top of what is now built. The cost of (b) is
   recorded honestly in §12.3 — a shelf grant is authorized at the space level, because a
   shelf has no capabilities of its own.

---

## 17. Approval

Draft 2 was approved on 2026-12-17. Phases 0–8 of §15 are implemented; Phases 9–11 are not.
Later drafts record changes the implementation forced, not a re-opening of that approval — the
reversal of Divergence 2 (Draft 6/7) and the answer to Q9 (Draft 7) are the two that change
behaviour, and both are described in §12.3 and §16 so they can be reversed deliberately.

When you approve, please also answer §16 — or say "defaults" and I will proceed with: scale
target low tens of thousands, self-hosted-capable single binary, Divergence 2 kept, read state
server-side, threads included, and Phases 0–2 started while §7.6 stays pending.

### Change log

| Draft | Date | Change |
|---|---|---|
| 1 | 2026-12-06 | Initial. `[DOC]` from S1–S5. All `[OBS]` pending; no observation session run. |
| 2 | 2026-12-06 | Review fixes. §8.3 table order corrected so every FK target precedes its referrer (`asset` moved ahead of `profile`/`space`); `channel.root_post_id` FK actually declared, as a deferrable post-hoc `ALTER`. §12.5 split: threads are room-public by default with `channel_member` as a participation list, plus a `'members'` mode and six membership paths — Draft 1 made every thread accidentally private and never said how anyone joined. §12.3 step 0 and `ChannelCtx` updated to match. `block` table, `/v1/me/blocks` endpoints and §12.5.2 rules added; Draft 1 described blocking with nothing behind it. `[OBS] PENDING` count corrected from "~95" to the actual 132. Draft 1's claim that the docs establish an at-least-once bus withdrawn: the cited text describes *no* delivery guarantee, at-least-once is now stated as Hearth's own commitment, and the docs are cited only for resume behavior. §0.6 scope caveat added: S1–S5 document the third-party app platform, not the first-party client. |
| 3 | 2026-12-17 | Phase 1 (Identity) implemented. Three corrections to this spec, all made because the code forced the question. (a) §12.1 described an MFA login without saying what carries state between the password step and the code step; implemented as a **typed, 5-minute JWT challenge** with an explicit `typ` claim, so a challenge is structurally unable to authorize a request — recorded here as a design addition, not a pre-existing fact. (b) §12.1's TOTP "±1 step" tolerance left a replay window inside that tolerance; closed with `account.mfa_last_step` and a conditional `UPDATE`, which also makes two concurrent sign-ins unable to both win. (c) The store layer initially compared session expiry against PostgreSQL `now()` while `refresh::decide` used the injected clock — two clocks for one rule, identical in production and divergent under test. Every store query now takes time as a parameter. Migration `0002_mfa_recovery.sql` adds `recovery_code`, `account.mfa_last_step`, and `security_event`. Registration's email-collision response is a **known enumeration vector**, documented in `handlers.rs::register` rather than quietly shipped: closing it needs email delivery, which no phase yet covers. |
| 4 | 2026-12-17 | Phase 2 (Spaces, rooms, posts) implemented. Spec additions forced by the code: (a) §8.3 gave `event` a `PRIMARY KEY (stream_kind, stream_id, seq)` but nothing that *allocates* that seq — `max(seq)+1` races, so migration `0003_stream_head.sql` adds a `stream_head` counter allocated by `UPDATE ... RETURNING`, kept separate from `channel.seq_head` because post `seq` must stay dense over posts alone. (b) §12.3 is implemented as a pure function now rather than in Phase 4, because the alternative was a throwaway gate; steps 0, 1, 2, 4 and 5 are live and **step 3 (channel grants) is not**, with a test (`grants_are_not_yet_applied`) that fails the day a caller populates them, so Divergence 2 is switched on deliberately. Its mechanics are already tested. (c) `Caps` gained `Not` as complement *within* `ALL` rather than over `u64`, since a bitwise complement would set the reserved bits the 48-bit ceiling forbids. (d) §15 Phase 2 says nothing about how a second account reaches a space before invites exist (Phase 7); `POST /v1/spaces/{id}/join` is added for `open` spaces only and **refuses** `verified_email` and `invite_only` with `gate_unsatisfied`, rather than treating unimplemented gates as open. Editing another account's post is refused unconditionally and no capability will be added for it: moderation is removal, not rewriting. |
| 5 | 2026-12-17 | Phase 3 (Gateway) implemented. Spec additions and corrections forced by the code: (a) §10.3 names the ops but not their numbers' authority; `Op` now carries `#[serde(into = "u8", try_from = "u8")]`, because `#[repr(u8)]` governs memory layout and **not** serde — without it `Op::Hello` serialized as `"Hello"`, violating §10.3's `{ "op": <u8> }`. (b) §10.4's "60 frames per 30 seconds, excluding `BEAT`" is implemented as a **fixed** window and the budget covers post-handshake commands only: `AUTH` and `RESUME` are already bounded by the handshake timeout and the per-account connection cap, so a client gets the full documented budget for actual commands. (c) §13.2's supersession rule says the oldest connection is superseded, but gave no definition of oldest; ordering by expiry is wrong, because every beat pushes expiry forward and so tracks last activity rather than age, and two sessions created in the same millisecond share a UUIDv7 timestamp. The session store now assigns a monotonic `created_order`. (d) §13.2 says a clean close destroys the session; the first implementation closed the socket without destroying it, so anyone holding the id could resume a session its owner had deliberately ended. A terminal or fresh-session close code now also destroys it, while a transient one does not — resuming is precisely what those codes tell the client to do. (e) §13.1 specifies Redis for session storage; the implementation is a trait with an **in-process** store, which means a client reconnecting to a *different* gateway process will not find its session and will be told to re-`AUTH`. That is a correct, visible degradation rather than a silent gap, but horizontal scaling needs the Redis implementation before it is useful, and **no Redis is installed on the development machine**, so the `redis-bus` path compiles and lints but remains unexercised. (f) A client is implicitly subscribed to its own account stream whether it asks or not, since session revocations and chat-list changes must not be missable by a client that forgot to subscribe. (g) A subscription request for a stream the account cannot see is **filtered out rather than refused**, so one stale room does not cost a client its whole connection; the omission is visible through `READY`'s `heads`. |
| 6 | 2026-12-17 | Documentation pass on §5, no observation session. Five first-party help-centre articles added as S6–S10 — public pages, no account, no tooling against the product. This **narrows §0.6's scope caveat**: S6–S10 are the vendor documenting its own client, not the third-party app platform, and S6 states the channel-permission resolution order independently of S1 in end-user terms, with the two agreeing. Four §5.2 markers became `[DOC]`: the three-state overwrite control and its meanings, capability grouping, hidden text channels being **absent** rather than locked (confirming **I5**, now struck as an inference), and the existence of a role-*preview* feature rather than a computed effective-permissions readout. Counter-caveat recorded: these articles are stamped 1–6 years old and describe intended behavior, which is weaker evidence than watching the product. **I4 is largely withdrawn**, and with it my recommendation on Divergence 2: S6 makes clear a channel-tier deny beats a community-tier grant and a member-specific deny beats every role, so muting works under the ordinary configuration and always has a per-member escape hatch. The surprise needs an operator to have granted a channel-tier allow to another role. §16 Q3 now recommends **reverting** Divergence 2, reversing the position earlier drafts argued. New **§16 Q9**: S9 documents categories as a permission-propagation mechanism with synced/not-synced state, which §8.6 D1 does not model at all — shelves are purely organizational here, so configuring twenty rooms alike means twenty unlinked copies of the same grants. Needs an answer before Phase 4 fixes the `grant` schema. Pending count 132 → 128. |
| 7 | 2026-12-18 | Phase 4 (Roles and grants) implemented, and with it two answers. **§16 Q3 — Divergence 2 reverted**: `authz::resolve` now implements the documented union semantics (base-role grant → unioned role denies → unioned role allows → member grant), so an allow at the role tier beats a deny at the role tier. `GrantRule` lost its `rank` field in favour of a `GrantSubject` tier enum, because rank cannot express union semantics and leaving it would imply ordering mattered. Resolution is now order-independent, which `role_grant_order_does_not_change_the_answer` pins; the surprising case is pinned too, not hidden. **§16 Q9 — answered (b)**, taken without waiting because Phase 4 could not settle the grant schema around an open question and (b) is additive: a `shelf_grant` table resolved as a coarser tier beneath the channel's, with live inheritance and no sync state machine. Spec corrections the implementation forced: (a) Phase 4's done-criterion demanding a rank-ordered mute is **not achievable** under the documented semantics and is restated — what is asserted is that a channel-tier deny strips a space-tier grant, which is the configuration operators use; (b) two §12.6 criteria ("absent from search", "renders as unavailable when quoted") have **no surface to test** before Phases 7 and 6 and are moved there rather than claimed; (c) §12.4 gains the rule that role creation takes **no** rank check, since a new role is inserted at the bottom — creating at the top makes `ROLE_MANAGE` useless to everyone but the owner, and comparing a rank before the insert renumbers it; (d) the `ux_role_rank` note no longer credits Divergence 2 and records that migration 0004 makes it a deferrable constraint. Bugs this phase found in **earlier** phases: `channel_access` resolved capabilities but never gated on `CH_VIEW`, so any route needing no capability (the channel record, effective-caps) confirmed a hidden room's existence — now gated centrally, with `channel_admin_access` as the one documented exception for the grant editor (Divergence 1's stated mitigation); `GET /spaces/{id}/rooms` returned every room regardless of visibility, violating §12.6 rule 1 with a perfectly ordinary 200; and four room-management routes required `SPACE_EDIT` where the capability is `ROOM_MANAGE`, so `ROOM_MANAGE` granted nothing and `SPACE_EDIT` granted room control — invisible in Phase 2, where only owners, who hold everything, exercised those routes. 310 tests pass. |
| 8 | 2026-12-18 | Phase 5 (Chats and threads) implemented. The one-table channel model paid off as designed: posting, `seq` pagination, idempotency, the outbox, live delivery and resume needed **no** new code for chats or threads — all the work was in access resolution, which `access::channel_access` now dispatches by kind into `room_access`, `chat_access` and `thread_access`. `ChannelAccess.space_id` became `Option<SpaceId>`, because a chat belongs to no space and pretending otherwise was the only way the owner could ever have reached one. **A gap in Phase 3 found and closed**: §10.3 specifies `READY` as carrying `chats[]`, and the Phase 3 implementation omitted it — a client therefore had to make a REST call before it could subscribe to its own direct messages, on *every* reconnect. `Ready.chats` is now populated through a new `StreamAccess::chats_for`, `#[serde(default)]` so a Phase 3 client still parses a Phase 5 `READY`. (`cursors[]`, also specified there, remains unimplemented until Phase 6.) **A gap in Phase 5's own first pass, found by auditing what the tests actually exercised rather than that they passed**: §12.5.1 path 2, "posting in a thread follows it", was never implemented, and a test comment of mine asserted it worked; it is now done inside the post's own transaction, and the test asserts `following` rather than asserting the comment. Spec corrections: (a) Phase 5's criterion "its name absent from the parent timeline" has **no surface to test** before the web client and moves to Phase 10, with three substitute assertions named; (b) two of the six §12.5.1 membership paths are declared unimplemented rather than claimed — mention-based addition needs Phase 6's mention extraction, and explicit addition is an endpoint rather than an implicit effect. Deliberate choices recorded in code: group chats are **not** deduped and a 1:1 cannot be grown into one (the `chat_key` digest covers the original pair, so the chat would become reachable as a "new" 1:1 while also being a group); a block does not dissolve a group chat, because enforcing it there would let one participant silence another for everyone; and opening a chat with an account that has blocked you returns exactly what an account id that never existed returns, asserted by comparing both responses field by field. Migration `0005` adds `ux_channel_root_post` (one thread per post) and a trigger refusing a thread parented by anything but a room — both verified against PostgreSQL 18.6 by trying to violate them, not assumed. 333 tests pass. |
| 9 | 2026-12-18 | Phase 6 (Marks, pins, read state, notifications) implemented. New pure domain modules: `mention` (bracketed, id-based syntax with a 64-target cap), `marks` (the §8.5 add/join split and mark validation), `cursor` (max-merge and clamping) and `notify` (three-scope resolution and a per-recipient `decide` returning a typed `Outcome`/`Skip` rather than a bool, so "why was I not notified" is answerable from a log). **A schema correction the spec forced**: §8.3 declared `notify_pref.level`, `suppress_broadcast` and `suppress_roles` NOT NULL with defaults, which makes the documented per-field inheritance impossible to express — a channel row setting only `muted_until` would store `level='mentions'` and `suppress_*=FALSE` and override a broader row that had set them. Migration 0006 drops NOT NULL **and the defaults**: dropping NOT NULL alone was not enough, because a DEFAULT survives it, so an INSERT omitting a column still wrote FALSE and "unset" was reachable only by binding NULL explicitly. The integration tests could not catch that second half — the store does bind every field — and it showed up only when the columns were inserted directly in SQL. 0006 also adds `ck_notify_pref_not_empty`. **A second schema fact the spec got wrong**: `notify_pref` has **no primary key**, because the global scope stores `scope_id IS NULL` and a primary key would force it NOT NULL; uniqueness comes from two *partial* unique indexes, which is why an upsert must repeat their predicates and why a single `ON CONFLICT (account_id, scope_kind, scope_id)` matched neither index and failed outright. **A second Phase 3 `READY` gap closed**: §10.3 specifies `cursors[]` and Phase 3 omitted it, as it had omitted `chats[]`; `Ready.cursors` is now populated through `StreamAccess::cursors_for`, filtered by `CH_VIEW` per channel so a cursor cannot disclose a room (§12.6 rule 8). §12.6 rule 5 is implemented as a `reply_preview` on every post in a page, redacted to `{post_id, available: false}` when the quoted post is deleted or invisible — the two cases deliberately indistinguishable. Mark validation was tightened after a test fed it a percent-encoded emoji with a trailing letter: checking "is it entirely ASCII" accepted `🙂x`, so it now refuses any ASCII alphanumeric outside the `:name:` form. Notification fan-out runs after the post commits, resolves `CH_VIEW` per recipient, and is made idempotent by `notify_job`'s (post_id, account_id) primary key — idempotent *production*, so a retried fan-out cannot double-send even if a consumer is careless; `claim` uses `FOR UPDATE SKIP LOCKED` and is a global queue, not a per-account one. 383 tests pass. |
| 10 | 2026-12-18 | Phase 7 (Search) implemented. §12.6 rule 3 is enforced structurally rather than by discipline: `store::search::search` takes the visible channel set as a **required argument**, so no code path can search broadly and trim afterwards, and `access::searchable_channels` computes that set per query with grants batched per space. Threads resolve from their parent room's grant rows with `ChannelShape::Thread` — never their own, since a thread carries no grant rows and reading its id would find none and treat a locked-down room as open. Both directions are tested: a `'members'` thread is absent, and a room-public thread *is* present and disappears with its parent, because a bug making every thread invisible would have passed the adversarial test silently. **No total hit count is returned**, on the reasoning that a truthful total over the restricted set tells the actor nothing new while an untruthful one is exactly the oracle rule 3 forbids; `channels_searched` reports the actor's own access surface instead. Migration 0007 adds `post.has_link` as a stored generated column (`body ~* 'https?://'`), because the predicate in a WHERE clause cannot use an index, plus three partial indexes carrying `deleted_at IS NULL`. **A redundant index from Phase 6 dropped**: 0006 created `ix_mark_post_emoji ON mark(post_id, emoji)`, byte-for-byte identical to 0001's `ix_mark_post`; the comment justifying it claimed `ix_mark_post` grouped only by post, which was simply wrong. Found while checking whether 0007's own indexes already existed — `ix_attachment_post` did, as (post_id, position). Also recorded: the `simple` configuration does no stemming, asserted rather than left to be discovered, and the cursor carries (rank, created_at, id) because rank alone ties, with an explicit lexicographic comparison rather than ROW() since the leading component is a computed expression. 404 tests pass. |
| 11 | 2026-12-18 | Phase 8 (Media) implemented. Content sniffing decides the stored type: a declared `Content-Type` that disagrees is rejected rather than corrected, and `scan::accept` takes no filename parameter at all, so a future caller cannot pass one for it to consider. **No image decoder is used** — dimensions are read from PNG IHDR, GIF's little-endian pair, WebP's three sub-formats and a bounded JPEG marker walk, which is why there is no `image` dependency and why the deferred derivative pipeline stays deferred rather than half-built. **Stated plainly: `scan_state` is not a virus scan** — `clean` means the stored bytes match their digest and the type matches the bytes. Presigned targets are typed JWTs reusing §12.1 rather than a new HMAC key, so a media grant cannot authorize an API request and an access token cannot sign a download, both asserted; the asset id is checked inside `verify_media_grant` rather than by each call site. A signed delivery URL is re-authorized on use, because access can be revoked inside its 15-minute window. An unattached asset is private to its uploader, or an upload would be a way to host arbitrary bytes for anyone holding the id. The blob is written before the row (the reverse leaves a row claiming bytes that do not exist, which is a confident 404 for something the database calls clean; this order leaves only unreferenced garbage, and no sweep collects it yet), and attachment rows commit inside the post's own transaction. Migration 0008 moves width/height onto `asset`, where they are known at upload time, and adds `ck_asset_scan_detail` so a rejection must carry a reason and a clean row cannot keep a stale one — verified by trying to violate it, including the rejected→clean transition. `MemoryBlobStore` exists so the `BlobStore` trait has two implementations held to one shared conformance test, rather than one implementation and an assertion about abstraction. 447 tests pass. |
| 12 | 2026-12-18 | **§12.5.1 membership path 3 implemented**, found by auditing what was left rather than by a failure. Phase 5 declared it unimplemented and said it needed Phase 6's write-time mention extraction; Phase 6 delivered the extraction, never wired this up, and did not record the omission — it fell through the hand-off between phases. Being @-mentioned in a `'room'` thread now adds the named account to it, subject to the §12.5.1 table's own condition that it can view the thread. Three negative rules are tested as hard as the positive one: a mention cannot admit anyone to a `'members'` thread (where `channel_member` is the access list, so otherwise anyone able to post in the parent room could admit themselves by naming themselves), a mention does not add an account denied parent-room `CH_VIEW`, and neither `@all`, a role mention nor a reply ping adds anyone. Implemented in `activity::fanout` rather than in the post's transaction, because the condition needs the capability resolver per mentioned account and the fan-out has just run it — resolving N accounts inside a write transaction holding row locks is the same work in a worse place; the resulting eventual consistency is acceptable only because for a `'room'` thread the list routes notifications and does not grant access. The positive test was verified to **fail without the change**, since four of this session's tests had already passed while exercising nothing. 451 tests pass. |
| 13 | 2026-12-18 | **Background worker implemented** (`hearth-worker`), closing three things earlier phases left enqueued with nothing consuming them. The finding that reframed it: the API appends **25 event kinds** through `outbox::append` across 19 call sites and published exactly **one** of them, `post.created`, inline — so a connected client learned about a reaction, a pin, a deletion, a role change or a new member only on resume. The worker makes the event log the publisher of record and all 25 are now delivered live. Design decisions and the reasoning: (a) §9.3's "sweeps recent committed events" is implemented as a **per-stream watermark** (`0009_outbox_cursor.sql`) rather than a time window, which is sound only because `outbox::append`'s `ON CONFLICT DO UPDATE ... RETURNING` holds a row lock on `stream_head` for the rest of its transaction — so within a stream, seq order *is* commit order with no gaps, and there is no window in which seq 6 is visible while seq 5 is uncommitted. Verified against PostgreSQL 18.6, not assumed. (b) Posting **keeps** its inline publish, because a chat message should not wait for a polling interval; to stop the worker delivering every post a second time, a successful inline publish advances the watermark, **conditionally on being contiguous** (`published_seq = seq - 1`). An unconditional advance would be a lost-event bug, since publishes happen after commit and two concurrent posts in one channel can finish in either order: seq 5 recording itself while seq 4 was unpublished would mark seq 4 delivered forever. An out-of-order inline publish therefore records nothing and leaves the stream to the worker — costing a *duplicate*, which §13.1's at-least-once already requires clients to tolerate, rather than a *loss*, which it does not. Both guards (contiguity, and refusing to create a watermark above seq 1) have tests confirmed to fail without them; the first version of the out-of-order test passed with the guard weakened, because an empty cursor cannot distinguish a correct check from a broken one, and was rewritten to skip a seq over an existing watermark. (c) The publisher **stops at the first failure on a stream** rather than skipping ahead, because the watermark is one number and advancing past a gap would strand the failed event permanently. (d) **No notification transport exists in any phase of §15** — not email, not push. `RecordingDeliverer` records ids and sends nothing, which is the correct behaviour for a deployment with none configured rather than a stub; it logs no message text, since a notification's content is the post body and an operator's log has different access rules from the conversation. The claim/deliver/defer protocol, the attempt counter and the drop-after-8 rule are real and tested. (e) The jobs run **in the API process by default**: with the in-process bus a separate worker would publish into a void, because the gateway holding the subscribers is in the API process, so it would mark events published, deliver them to nobody, and log nothing alarming. `hearth-worker`'s binary therefore refuses to start without a Redis URL. This also makes explicit a deployment constraint the spec had not stated: with `MemoryBus` you must run exactly **one** API instance, since two would share one watermark while holding separate buses. (f) **Deliberately not built**: event-log partition retention (§8.6 D9) and orphaned-blob collection. Both delete user data on a timer, both are the kind of job that is wrong in a way nobody notices until the data is gone, and neither is needed for anything to work. (g) Every job is a **global sweep**, which makes them safe across several worker processes and impossible to test in parallel against one database — a drain with a working deliverer claims the job a deferring test is asserting about. The 16 worker tests serialize on one lock; this surfaced as a failure only on a *freshly created* database, which is now part of the verification routine. (h) Housekeeping found while editing: draft rows 7–12 had been appended into the middle of §15, after "Explicitly out of MVP scope", with no table header — six drafts of history were rendering as a stray block instead of as change-log rows. Moved into this table. 468 tests pass. |
| 14 | 2026-12-18 | **Invites implemented** — the last unclaimed piece of the §10.1 surface. Nothing in §15 ever owned it: draft 4 recorded invites as "Phase 7", Phase 7 turned out to be search, and the hand-off was never picked up, so the `invite` table has sat unused since `0001_init.sql` and §8.5 bits 5 and 6 granted nothing. Five endpoints, 32 tests, no migration needed. Decisions and the reasoning: (a) **`max_uses` is exact under concurrency.** `accept` takes a `SELECT ... FOR UPDATE` row lock on the invite before deciding whether a seat is free, so two accounts racing for the last one serialize instead of both reading `uses = 0` and both getting in. (b) **A test that proved nothing, found by the usual control.** The first concurrency test passed with `FOR UPDATE` deliberately removed, because `#[tokio::test]` builds a *single-threaded* runtime: `join_all` interleaves the accepts at await points but they never genuinely overlap. Switched to `flavor = "multi_thread"`, it now fails three times out of three without the lock and passes five out of five with it. **This generalizes**, so `pagination_is_stable_under_concurrent_inserts` — Phase 2's 40-post race, which spawns tasks on the same single-threaded runtime — was switched to a multi-threaded runtime as well; it still passes, so the property holds, but until now the test was weaker than its name claimed. Any future concurrency test in this project must say `flavor = "multi_thread"` or it is decoration. (c) Codes are 10 characters of Crockford base32 (digits and letters less `I`, `L`, `O`, `U`), drawn **five bits at a time** from the CSPRNG rather than by `% 32` — both are unbiased at exactly 32 symbols, but only the bit-width draw stays unbiased if anyone edits the alphabet. On input, case, spaces and hyphens are ignored and `I`/`L` fold to `1`, `O` to `0`; **`U` is not folded onto `V`**, because turning one mistyped character into a different *valid* code is worse than refusing. (d) A malformed code answers **`not_found`, not `validation_failed`**: the code is the invite's only secret, and reporting "not well-formed" would let someone narrow the code space without guessing a whole code. (e) Expired, revoked and exhausted are **told apart** in a `410 Gone` `reason`, with revocation reported ahead of expiry when both hold. §2.2 asks whether the precedent distinguishes revoked from expired and that observable is still unrecorded, so this is Hearth's own choice: holding the code already proves someone shared it, so distinguishing leaks nothing, while collapsing them would make a revocation indistinguishable from a server fault. (f) An invite satisfies `invite_only` — its purpose — but **not** `verified_email`, which is a fact about the account rather than about reachability. Implementing that check made draft 4's `/join` behaviour inconsistent, since Phase 2 refused *every* non-open gate on the grounds that neither could be satisfied; `/join` now enforces `verified_email` properly, so one rule no longer has two behaviours. (g) A repeat accept by an existing member is **success with `joined: false` and no use counted**: a second click on a link must not burn a seat. Revoking twice is likewise success, and keeps the first `revoked_at` so the record shows when the decision was made rather than when it was last clicked. (h) The unauthenticated preview (§10.1) shows name, icon, member count, target room, gate and state, and deliberately **omits** `uses`, `max_uses` and the creator — a visitor deciding whether to join has no use for them, and they would tell an unauthenticated caller how fast a space is growing. A soft-deleted space previews as `not_found`, so invites cannot outlive it. (i) The audit entry carries a **four-character prefix**, not the code: `audit_entry.target_id` is a UUID and an invite is keyed by text, and a full code in the detail would let anyone with `AUDIT_VIEW` but not `INVITE_CREATE` lift a live invite. (j) Ceilings on `max_uses` (1,000,000) and lifetime (30 days) — unlimited is still available by omitting the field, so an explicit value beyond these is more likely a unit mix-up. 499 tests pass. |
| 15 | 2026-12-20 | **§16 Q6 answered: TypeScript + React** for the Phase 9 client, with the API client generated from the existing `utoipa` OpenAPI schema; a Tauri desktop wrapper considered and deferred as additive. No code changed. Reasoning is in §16 Q6, but one finding is worth recording on its own: the Rust-client alternative was **measured rather than assumed**, and `hearth-domain` does **not** compile to `wasm32-unknown-unknown` today — `jsonwebtoken` → `ring` fails to build its C sources for that target, and `uuid` needs its `js` feature plus `getrandom`'s `wasm_js` backend. So the appealing claim that a wasm client could share `authz::resolve` with the server, making §12.7's explainer exact instead of a reimplementation, costs a feature-gating refactor of the crate before it is true at all. Also corrects something said in conversation: Phase 9 was described as blocked only on this question, but Q8 records it as depending on §6.2 **in full** — 20 unrecorded observations covering notifications and error states, which §13.5 names as the pass that exists to pressure-test the degraded-state table. Choosing a framework unblocks building; that table would still be designed without evidence. 499 tests pass, unchanged. |
| 16 | 2026-12-20 | **Phase 9 part-built: the web client's behaviour, not its identity.** `clients/web` — TypeScript and React per §16 Q6 — with the local store and persisted outbox (§13.3), the reconnect ladder (§13.2), the degraded-state table (§13.5) and the §12.7 explainer. 155 client tests; the Rust workspace is unchanged at 499. Phase 9's two hardest done-criteria are asserted rather than demonstrated: offline compose of three posts arriving in order exactly once, and a hard quit mid-drain losing nothing. **Corrects §16 Q6 and §9.2:** both claimed the client would be generated from a `utoipa` OpenAPI schema, and there is no such schema — no `#[utoipa::path]`, no `OpenApi` document, nothing served. Wire types are hand-written for the endpoints used; the capability bitset and the gateway's op and close codes are guarded by tests that parse `caps.rs` and `gate.rs`. **Adds a ninth degraded state,** `superseded`: §13.2 names three terminal closes and §13.5 supplies copy for two. Not met: the §14 identity (no wordmark, icon set or `THIRD_PARTY.md`), sign-in, and timeline virtualization. |
