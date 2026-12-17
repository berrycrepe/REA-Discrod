# Observation log

Results from [OBSERVATION_RUNBOOK.md](OBSERVATION_RUNBOOK.md). One row per observable.

**Fill in only the Result column.** Leave anything you could not confirm safely as `UNKNOWN`
and say why — a blank beats a guess, because a guess here turns into a design decision.

**No private data.** No handles, display names, message text, avatars, or screenshots
containing any of them. Describe shapes: "an inline notice appeared under the composer", not
what it said about whom.

- **Session date:**
- **Client used** (desktop app / browser / mobile), and version if shown:

## Setup

| Item | Result |
|---|---|
| Community-level permissions the default role shipped with | |
| Anything that differed from the runbook's setup steps | |

## E1 — documented allow-wins example

| ID | Observable | Result |
|---|---|---|
| E1a | `Rank-High` above `Rank-Low`: is `lab` visible to B? | |
| E1b | Positions swapped: is `lab` visible to B? | |

## E2 — when the surprise bites

| ID | Observable | Result |
|---|---|---|
| E2a | `Muted` channel-deny + `Rank-Low` channel-allow: can B send? | |
| E2b | `Muted` channel-deny + `Rank-Low` community-level allow, no overwrite: can B send? | |
| E2c | `Muted` channel-deny only, default role as shipped: can B send? | |
| E2d | For whichever case blocked: *how* did it present? (composer disabled / inline notice / send attempted then failed) | |

## E3 — member-specific overwrite

| ID | Observable | Result |
|---|---|---|
| E3a | `Rank-High` channel-allow send: can B send? | |
| E3b | Plus a member-specific deny for B: can B send? | |

## E4 — administrator bypass

| ID | Observable | Result |
|---|---|---|
| E4a | B holds administrator, channel denies send to its role and the default role: can B send? | |
| E4b | Can B see a channel whose view is denied to everyone? | |

## E5 — hierarchy violation

| ID | Observable | Result |
|---|---|---|
| E5a | B edits a role above its own: control absent / disabled / fails on submit? | |
| E5b | B assigns a role above its own to itself | |
| E5c | B grants a permission it does not itself hold | |
| E5d | B attempts to kick or rename the owner | |

## E6 — hidden channel presentation

| ID | Observable | Result |
|---|---|---|
| E6a | Is a view-denied channel absent, shown locked, or shown greyed? | |
| E6b | Does any count, header, or ordering gap imply it exists? | |
| E6c | Inside a visible category: is the category still shown, and does it hint at a hidden child? | |

## E7 — effective-permissions view

| ID | Observable | Result |
|---|---|---|
| E7a | Does a computed effective-permissions view exist for a member in a channel? | |
| E7b | If so, does it explain which role or overwrite decided it, or only show the result? | |

## E8 — editor control shapes

| ID | Observable | Result |
|---|---|---|
| E8a | Role editor, community level: on/off or three-state? | |
| E8b | Channel overwrite editor: are all three states present (allow / neutral / deny)? | |
| E8c | Does either editor warn a grant will have no effect because another role allows it? | |
| E8d | Capability grouping: group names, and roughly how many in the text-channel group | |

## E9 — propagation latency

| ID | Observable | Result |
|---|---|---|
| E9a | Time until B's open view reflects a revoked send permission (order of magnitude) | |
| E9b | Time until it reflects the grant being restored | |
| E9c | Did either need a reload or re-navigation? | |

## E10 — revocation mid-compose

| ID | Observable | Result |
|---|---|---|
| E10a | Send after revocation: rejected before leaving the client, or accepted then failed? | |
| E10b | Was the composed text preserved or lost? | |

## Anything else you noticed

Free text. Contradictions with §5.1's documented model are the most valuable thing you can
write here.
