# Observation runbook — Pass 3 (§5, roles and channel permissions)

This is the pass that unblocks Phase 4. It is written to be executed top to bottom in one
sitting of roughly 30–40 minutes, by you, with two test accounts of yours.

Record results in [OBSERVATION_LOG.md](OBSERVATION_LOG.md), which has one empty row per
experiment. Anything you cannot confirm safely stays `UNKNOWN` with a reason — a blank is
better than a guess, and a guess here becomes a design decision.

## Status after the documentation pass of 2026-12-17 — read this first

Most of this runbook has been answered without running it. On 2026-12-17 I read five
first-party help-centre articles (§0.6 S6–S10) — public pages, no sign-in, no account, no
tooling against the product — and they settle more than I had credited. Four `[OBS] PENDING`
markers became `[DOC]`; the spec's count went 132 → 128.

| Experiment | Status now |
|---|---|
| **E1** allow-wins example | **Answered** by S6, which states the resolution order independently of the developer docs. Run only to confirm the product matches its own documentation. |
| **E2** when the surprise bites | **Answered** by S6, mechanically. A channel-tier deny beats a community-tier grant, so E2b and E2c are blocked and only E2a sends. This was the experiment I called "the important one"; it turned out to be derivable. **E2d — how the block presents to the user — is still unanswered** and is the part worth running. |
| **E3** member-specific overwrite | **Answered** by S6: member denies apply after all role allows, so a per-member deny always wins. |
| **E4** administrator bypass | **Partly answered.** S9: the owner "will always have access to everything"; S10: `ADMINISTRATOR` "grants full access to all permissions". Neither states the overwrite *bypass* in client terms; S1 does. Low value to run. |
| **E5** hierarchy violation | **Unanswered. Worth running.** No source describes what a user sees. |
| **E6** hidden channel | **Answered** by S8, verbatim: a text channel you cannot view is **absent** from the channel list. Confirms I5. |
| **E7** effective-permissions view | **Answered** by S10, and not as I assumed — see below. |
| **E8** editor control shapes | **Mostly answered** by S7 (three states, groups, wording). E8c — whether anything warns you a grant is ineffective — is unanswered. |
| **E9** propagation latency | **Unanswered. Worth running.** |
| **E10** revocation mid-compose | **Unanswered. Worth running**, and it is the one with a direct design consequence. |

**So the pass is now four observations, not eleven:** E2d, E5, E8c, E9, E10. Twenty minutes,
not forty.

**Two findings worth knowing before you run anything.**

*My recommendation on Divergence 2 has reversed.* S6 shows the allow-wins surprise is narrow:
muting works under the ordinary configuration, and a member-specific deny is a guaranteed
escape hatch. Inverting a documented resolution rule every operator already knows is no longer
a good trade. §16 Q3 now recommends reverting it — the opposite of what I argued in the spec.

*There is an effective-permissions feature, but it is a preview, not an explanation.* S10's
"View Server As Role" renders the community as a holder of selected roles would see it. It
shows which channels appear; it never shows which grant decided that, and being role-based it
cannot reflect member-specific overwrites — the tier S6 applies last, which decides the hardest
cases. §12.7's resolver trace is still worth building, but the spec should no longer imply
nothing comparable exists.

*A gap this opened:* categories carry permissions in the precedent and shelves do not in this
design. That is now §16 Q9, and it needs your answer before Phase 4 fixes the grant schema.

## What I do and do not do

- **You drive every sign-in.** I never see, handle, store or ask for a credential.
- **No reverse-engineering tooling is used against the product.** Every experiment below is
  ordinary use of a UI you already have access to, in a community you own, with accounts you
  own. Nothing here inspects a binary, intercepts traffic, probes an undocumented endpoint or
  touches anyone else's account.
- **Record structure, not content.** Role names below are chosen for you; keep them. Do not
  record handles, display names, message text, avatars, or screenshots containing any of it.
  "B could not send; an inline notice appeared under the composer" is the right shape.

## Read this before you start: what this pass is actually for

My earlier framing was wrong and I want it corrected before you spend time on it.

I told you Divergence 2 "rests on assumption I4, which this pass exists to test." That
overstates how much is unknown. The **resolution mechanism is already documented** — §5.1
carries the published worked example: if one role denies view-channel and another allows it
on the same channel, a member holding both can view it, whatever the roles' positions. That
is authoritative. It is not in doubt and this pass cannot overturn it.

What I4 actually claims (§7.4) is narrower: *"allow-wins at the role tier is a real operator
pain point."* That is a judgment about consequences, not a fact about mechanics.

So the purpose of this pass is:

1. **Confirm the live product matches its own documentation** (E1). Cheap, and worth knowing.
2. **Find out when the surprise actually bites** (E2). This is the experiment that matters,
   and it is the one I had not thought through. A deny at the channel tier *does* beat a
   community-level grant — that follows from the documented step order. The documented
   semantics only produce the surprise when **another role carries an explicit channel-level
   allow**. If the ordinary operator pattern is "grant at community level, deny at channel
   level", then a Muted role mutes perfectly well and I4 is weak — which would take away most
   of Divergence 2's justification. E2 is designed to separate those two cases.
3. **Settle the UI facts that shape Phase 4's API** (E5–E8), which are genuinely unknown:
   whether an effective-permissions view exists at all (§12.7 proposes exposing a resolver
   trace — worth far more if the precedent has nothing like it), and whether hidden channels
   are absent or locked (I5, which §12.6's leak surface depends on).

## Setup

1. Test account **A** creates a community. A is its owner.
2. Test account **B** joins by invite.
3. Create one text channel named `lab`.
4. Create three roles, all with **no** community-level permissions except where stated:
   - `Rank-Low`
   - `Rank-High`, positioned **above** `Rank-Low`
   - `Muted`
5. Leave the default role's community-level permissions as they came.

Record in the log which permissions the default role shipped with — that is itself an
observation, and it tells us what a new community's baseline grant looks like.

---

## E1 — Does the live product match the documented allow-wins example?

Resolves §5.2 row 6. Confirms the documented mechanism.

| Step | Action (as A, unless stated) | Record |
|---|---|---|
| 1 | On `lab`, add a channel overwrite for `Rank-Low`: **deny** view-channel | — |
| 2 | On `lab`, add a channel overwrite for `Rank-High`: **allow** view-channel | — |
| 3 | Give B **both** roles | — |
| 4 | As B: is `lab` visible? | **E1a** |
| 5 | As A: swap the two roles' positions, so `Rank-Low` is above `Rank-High` | — |
| 6 | As B: is `lab` visible? | **E1b** |

Documented expectation: visible in both. If E1a and E1b disagree with each other, position
*does* affect overwrites, the documentation is wrong, and I need to know immediately.

---

## E2 — When does the surprise actually bite? (the important one)

Resolves §5.2 row 6 and decides I4. Reset `lab`'s overwrites to none before starting.

Three configurations, each asking: **can B send in `lab`?**

| # | Configuration | Record |
|---|---|---|
| **E2a** | `Muted`: channel overwrite **deny** send. `Rank-Low`: channel overwrite **allow** send. B holds both. | Can B send? |
| **E2b** | `Muted`: channel overwrite **deny** send. `Rank-Low`: **community-level** allow send, *no* channel overwrite. B holds both. | Can B send? |
| **E2c** | `Muted`: channel overwrite **deny** send. Default role: community-level send as shipped. B holds `Muted` only. | Can B send? |

What each answer means for the design:

- **E2a sends, E2b and E2c blocked** — the expected result. The surprise is real but narrow:
  it needs an operator to have granted a channel-level allow. I4 is *weak*, and Divergence 2
  is solving a problem most operators would never hit. **I would then recommend dropping
  Divergence 2** and following the documented semantics, which is one function's worth of
  change and removes a divergence I would otherwise have to defend forever.
- **E2b also sends** — a community-level grant beats a channel deny. That contradicts the
  documented step order, and is a far bigger finding than anything else in this pass.
- **E2a blocked** — the live product does not behave as its docs describe. Also a major
  finding; E1 should have caught it first.

Also record, for E2a: **how** the block presents. Disabled composer, inline notice, or an
attempted send that fails afterwards? This one detail decides §10.2's error surface for
Phase 4 — whether a client can know before sending.

---

## E3 — Member-specific overwrite

Resolves part of §5.1 step 7. Reset overwrites first.

| Step | Configuration | Record |
|---|---|---|
| 1 | `Rank-High`: channel overwrite **allow** send. B holds it. Confirm B can send. | **E3a** |
| 2 | Add a channel overwrite for **B specifically**: deny send. | — |
| 3 | Can B send? | **E3b** |

Documented expectation: blocked. The member tier is applied last and so beats every role.
If this holds, it is the escape hatch that makes the documented semantics survivable without
Divergence 2 — an operator who needs to mute one person can always do it per-member. That
matters to the E2 conclusion, so do not skip it.

---

## E4 — Does administrator really bypass overwrites?

Resolves the factual basis of Divergence 1. Reset overwrites first.

| Step | Configuration | Record |
|---|---|---|
| 1 | `Rank-High`: community-level **administrator**. B holds it. | — |
| 2 | `lab`: channel overwrite denying send to the default role **and** to `Rank-High` | — |
| 3 | Can B send? | **E4a** |
| 4 | Can B see a channel whose view is denied to everyone? | **E4b** |

Documented expectation: yes to both — overwrites skipped entirely. Hearth deliberately
diverges (admin does **not** bypass channel grants; only the owner does). Confirming the
precedent's behaviour is what makes that divergence an informed choice rather than an
oversight.

---

## E5 — Hierarchy violation: what does the error look like?

Resolves §5.2 row 8.

| Step | Action | Record |
|---|---|---|
| 1 | As A: give `Rank-Low` community-level **manage roles**. Give B only `Rank-Low`. | — |
| 2 | As B: attempt to edit `Rank-High` (above B's highest role) | **E5a** — is the control absent, visible-but-disabled, or does it fail on submit? |
| 3 | As B: attempt to assign `Rank-High` to yourself | **E5b** |
| 4 | As B: attempt to grant `Rank-Low` a permission B does not hold | **E5c** |
| 5 | As B: attempt to kick or rename A (the owner) | **E5d** |

Record the *class* of each response — hidden control, disabled control, inline error, toast,
or silent no-op. Not the wording.

This decides whether Phase 4's API should refuse these with a capability error or with
`not_found`, and whether a client can pre-disable controls or must try and handle failure.

---

## E6 — Hidden channel: absent or locked?

Resolves §5.2 row 7, §2.2, and inference **I5**.

| Step | Action | Record |
|---|---|---|
| 1 | As A: create channel `hidden`, deny view-channel to the default role, grant it to nobody | — |
| 2 | As B: is `hidden` in the sidebar at all? | **E6a** — absent / shown locked / shown greyed |
| 3 | As B: does any count, category header, or channel-ordering gap imply it exists? | **E6b** |
| 4 | As A: put `hidden` inside a category whose other channels B can see. As B: is the category still visible, and does it hint at a hidden child? | **E6c** |

If channels are *absent*, §12.6's non-disclosure model is aligned with the precedent. If they
are *shown locked*, the precedent leaks existence deliberately and I should say so in §12.6
rather than implying our stricter choice is the obvious one.

---

## E7 — Is there an effective-permissions view?

Resolves §5.2 row 5. This one bears directly on §12.7.

| Step | Action | Record |
|---|---|---|
| 1 | As A: look for anywhere the client shows a *computed* permission result for a member in a channel — not the role's settings, the resolved outcome | **E7a** — exists / does not exist / unsure |
| 2 | If it exists: does it explain *why* (which role or overwrite decided it), or only show the result? | **E7b** |

If no such view exists, §12.7's exposed resolver trace is a genuine advantage and should be
stated as one. If it exists and explains why, I should look at what it surfaces before
finalising the trace's shape.

---

## E8 — Control shapes in the two editors

Resolves §5.2 rows 1, 2, 3, 4.

| Step | Action | Record |
|---|---|---|
| 1 | Role editor, community level: is each capability on/off, or three-state? | **E8a** |
| 2 | Channel overwrite editor: confirm three states (allow / neutral / deny) | **E8b** |
| 3 | Does either editor warn that a grant will have no effect because another role allows it? | **E8c** |
| 4 | How are capabilities grouped, and roughly how many are in the text-channel group? | **E8d** — counts and group names only |

E8c is worth attention: if the precedent does **not** warn, then operator surprise is
unmitigated there, which strengthens I4 a little even if E2 weakens it.

---

## E9 — Propagation latency

Resolves §5.2 row 9. Order of magnitude only — "under a second", "a few seconds", "needed a
reload". Do not instrument anything.

| Step | Action | Record |
|---|---|---|
| 1 | B has `lab` open and visible. A revokes B's send permission. | **E9a** — how long until B's UI reflects it? |
| 2 | A grants it back. | **E9b** |
| 3 | Did either require B to reload or re-navigate? | **E9c** |

This tells us whether the precedent pushes permission changes over its socket or relies on
the client refetching — which Phase 4 has to decide for `caps_version` (§10.3 divergence 4).

---

## E10 — Revocation mid-compose

Resolves §5.2 row 10.

| Step | Action | Record |
|---|---|---|
| 1 | As B: start composing in `lab`, do not send | — |
| 2 | As A: revoke B's send permission | — |
| 3 | As B: send | **E10a** — rejected before leaving the client, or accepted and then failed? |
| 4 | Is the composed text preserved or lost? | **E10b** |

E10b matters more than it looks: §13.3's outbox has to decide whether a permission failure
is retryable (keep the draft) or terminal (drop it). Losing a user's text on a terminal
failure is a visible product defect, and I would rather copy a good answer than invent one.

---

## When you are done

Paste the filled-in log back to me, or edit `OBSERVATION_LOG.md` directly and tell me it is
ready. I will then:

1. Turn each resolved `[OBS] PENDING` in §5.2 into `[OBS]` with the date, or `[UNK]` with the
   reason it could not be confirmed.
2. Re-check §7.4 — specifically I4 and I5 — and strike any inference the results contradict.
3. Give you a recommendation on Divergence 2 **based on E2 and E3**, not on my prior
   preference for it. If E2 comes out as I expect, that recommendation will be to drop it.
4. Re-run the marker count so §7.2 stays honest.

## The other passes

This pass covers **11** markers (§5.1's one open item on human hierarchy rules, which E5
answers, plus all ten of §5.2). Counts below are mechanical; re-derive them rather than
trusting this table:

```bash
grep -c '\[OBS\] PENDING' RECON_SPEC.md
```


Not needed for Phase 4; listed so they are not lost. Phase 9 needs §6.2.

| Pass | Sections | Markers | Blocks |
|---|---|---|---|
| 1 | §1 sign-in and profile, §2 communities and channels | 49 | nothing currently |
| 2 | §4 messages, replies, reactions, search | 34 | Phase 6 |
| 4 | §6 notifications and degraded states | 20 | Phase 9 |
| — | §3 direct messages | 11 | Phase 5 |
