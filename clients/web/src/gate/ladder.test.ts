import { describe, expect, it } from "vitest";

import { backoffMs, BACKOFF_CAP_MS, decide } from "./ladder";
import { CLOSE } from "./protocol";

describe("what a disconnect means", () => {
  it("stops on the three terminal codes, each with its own state", () => {
    // §13.2: no retry, and §13.5 requires each to have distinct user-visible copy rather than
    // a shared "disconnected" message.
    expect(decide(CLOSE.FORBIDDEN)).toEqual({ kind: "stop", state: "access_lost" });
    expect(decide(CLOSE.SESSION_SUPERSEDED)).toEqual({ kind: "stop", state: "superseded" });
    expect(decide(CLOSE.UNSUPPORTED_VERSION)).toEqual({
      kind: "stop",
      state: "update_required",
    });
  });

  it("refreshes the token on 4401 rather than resuming or giving up", () => {
    expect(decide(CLOSE.AUTH_FAILED)).toEqual({ kind: "refresh" });
  });

  it("resumes with no backoff when the server is draining", () => {
    // The server asked us to move; waiting would idle the client through a deploy.
    expect(decide(CLOSE.DRAINING)).toEqual({ kind: "resume", immediate: true });
  });

  it("resumes after a disconnect with no close code at all", () => {
    // The single most important branch: this is what a network drop looks like, and §13.2
    // calls it the most common case of all. Treating it as terminal would strand a client
    // every time a laptop lid closed.
    expect(decide(undefined)).toEqual({ kind: "resume", immediate: false });
  });

  it("resumes on every transient code", () => {
    for (const code of [
      CLOSE.MALFORMED_FRAME,
      CLOSE.HEARTBEAT_TIMEOUT,
      CLOSE.RATE_LIMITED,
      CLOSE.SERVER_ERROR,
    ]) {
      expect(decide(code), `close ${code}`).toEqual({ kind: "resume", immediate: false });
    }
  });

  it("treats an unknown code as resumable rather than fatal", () => {
    // A code this build has never heard of is likelier to be a newer server than a reason to
    // strand the user. Failing open to "retry" is the recoverable direction.
    expect(decide(4499)).toEqual({ kind: "resume", immediate: false });
    expect(decide(1006)).toEqual({ kind: "resume", immediate: false });
  });

  it("does not resume a session the client itself closed cleanly", () => {
    // §13.2 makes a clean 1000/1001 destroy the session deliberately, so there is nothing to
    // resume into — and silently reconnecting would override the user's "I am leaving".
    expect(decide(1000, true)).toEqual({ kind: "stop", state: "access_lost" });
    expect(decide(undefined, true)).toEqual({ kind: "stop", state: "access_lost" });
  });
});

describe("backoff", () => {
  it("is full jitter: anywhere in [0, ceiling), not most of it", () => {
    // random() at its extremes pins the window exactly.
    expect(backoffMs(0, () => 0)).toBe(0);
    expect(backoffMs(0, () => 0.999_999)).toBe(499);
    expect(backoffMs(1, () => 0.999_999)).toBe(999);
    expect(backoffMs(2, () => 0.999_999)).toBe(1_999);
  });

  it("never exceeds the 30-second cap, however many attempts have failed", () => {
    for (const attempt of [6, 10, 50, 1_000, Number.MAX_SAFE_INTEGER]) {
      const delay = backoffMs(attempt, () => 0.999_999);
      expect(delay, `attempt ${attempt}`).toBeLessThan(BACKOFF_CAP_MS);
      expect(delay).toBeGreaterThanOrEqual(0);
    }
  });

  it("does not overflow or go negative on a silly attempt count", () => {
    // `2 ** 2000` is Infinity, and `Math.floor(random() * Infinity)` is not a delay.
    for (const attempt of [-5, 0, 2_000, Infinity]) {
      const delay = backoffMs(attempt, () => 0.5);
      expect(Number.isFinite(delay), `attempt ${attempt} gave ${delay}`).toBe(true);
      expect(delay).toBeGreaterThanOrEqual(0);
    }
  });

  it("actually spreads clients out", () => {
    // The property the variant was chosen for. A thousand clients at the same attempt should
    // land across the whole window, not bunch at the end of it.
    const delays = Array.from({ length: 1_000 }, () => backoffMs(8));
    const max = Math.min(BACKOFF_CAP_MS, 500 * 2 ** 8);
    expect(Math.min(...delays)).toBeLessThan(max * 0.1);
    expect(Math.max(...delays)).toBeGreaterThan(max * 0.9);
  });
});
