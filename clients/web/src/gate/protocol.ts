/**
 * Gateway wire constants, mirrored from `hearth-proto/src/gate.rs`. RECON_SPEC.md §10.3.
 *
 * Like `api/caps.ts`, this is a hand-maintained copy of a Rust source of truth, and
 * `protocol.drift.test.ts` fails if the two disagree. The op numbers matter more than they
 * look: §10.3 specifies `{ "op": <u8> }`, so a wrong number here does not fail loudly — it
 * silently routes `READY` into the `RESUMED` branch.
 */
export const OP = {
  HELLO: 0,
  AUTH: 1,
  READY: 2,
  RESUME: 3,
  RESUMED: 4,
  RESYNC: 5,
  BEAT: 6,
  BEAT_ACK: 7,
  EVENT: 8,
  SUBSCRIBE: 9,
  UNSUBSCRIBE: 10,
  TYPING: 11,
  PRESENCE: 12,
  FAULT: 13,
} as const;

export const CLOSE = {
  MALFORMED_FRAME: 4400,
  AUTH_FAILED: 4401,
  FORBIDDEN: 4403,
  HEARTBEAT_TIMEOUT: 4408,
  SESSION_SUPERSEDED: 4409,
  UNSUPPORTED_VERSION: 4426,
  RATE_LIMITED: 4429,
  SERVER_ERROR: 4500,
  DRAINING: 4503,
} as const;

/** A frame as it crosses the wire. */
export interface Frame {
  op: number;
  d?: unknown;
}
