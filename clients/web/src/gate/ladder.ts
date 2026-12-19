/**
 * The reconnect ladder. RECON_SPEC.md §13.2.
 *
 * A pure decision function plus the backoff. Deliberately free of sockets, timers and state so
 * that every branch of §13.2's diagram is a test rather than something you reach by unplugging
 * a network cable: the branches that matter most are the ones that are hardest to reproduce
 * on demand.
 */
import { CLOSE } from "./protocol";

/** What the client should do after a disconnect. */
export type Action =
  | { kind: "stop"; state: TerminalState }
  | { kind: "refresh" }
  | { kind: "resume"; immediate: boolean };

/** Terminal states, each of which §13.5 requires to have its own copy. */
export type TerminalState = "access_lost" | "superseded" | "update_required";

/**
 * Decides what a disconnect means.
 *
 * `code` is `undefined` for a disconnect with no close code at all. That case **resumes**: it
 * is the signature of a network drop, which §13.2 calls the most common case of all, and
 * treating it as terminal would strand a client every time a laptop lid closed.
 *
 * `wasCleanClientClose` covers the client's own 1000/1001. §13.2 makes that destroy the
 * session deliberately — the close code carries intent, so the server does not have to guess —
 * which means there is nothing left to resume into.
 */
export function decide(code: number | undefined, wasCleanClientClose = false): Action {
  if (wasCleanClientClose) {
    // We said we were leaving. Reconnecting would be a fresh session, not a resume, and
    // nothing here should start one behind the user's back.
    return { kind: "stop", state: "access_lost" };
  }

  switch (code) {
    case CLOSE.FORBIDDEN:
      return { kind: "stop", state: "access_lost" };
    case CLOSE.SESSION_SUPERSEDED:
      return { kind: "stop", state: "superseded" };
    case CLOSE.UNSUPPORTED_VERSION:
      return { kind: "stop", state: "update_required" };
    case CLOSE.AUTH_FAILED:
      return { kind: "refresh" };
    case CLOSE.DRAINING:
      // §13.2: the server asked us to move, so reconnect at once. Backing off here would
      // leave the client idle for seconds during a deploy for no reason, and the herd the
      // backoff exists to prevent is already being spread by the server's own rollout.
      return { kind: "resume", immediate: true };
    default:
      // 4400, 4408, 4429, 4500, a network drop, or no code at all.
      return { kind: "resume", immediate: false };
  }
}

/** What a successful handshake reported, for the caller to act on. */
export type HandshakeOutcome = "ready" | "resumed" | "resync" | "reauth";

export const BACKOFF_BASE_MS = 500;
export const BACKOFF_CAP_MS = 30_000;

/**
 * Full-jitter backoff: `random(0, min(cap, base * 2^attempt))`.
 *
 * Full jitter rather than exponential-with-jitter because §13.2 picked the variant that
 * actually avoids a reconnect thundering-herd — every client waiting *some* fraction of the
 * window beats every client waiting most of it. The consequence is that an individual delay
 * can be near zero, which looks wrong in a log and is the point.
 */
export function backoffMs(attempt: number, random: () => number = Math.random): number {
  const bounded = Math.max(0, Math.min(attempt, 31));
  const ceiling = Math.min(BACKOFF_CAP_MS, BACKOFF_BASE_MS * 2 ** bounded);
  return Math.floor(random() * ceiling);
}
