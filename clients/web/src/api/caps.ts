/**
 * The capability bitset, mirrored from `hearth-domain/src/caps.rs`.
 *
 * `my_caps` crosses the wire as a **decimal string** of a 48-bit set (RECON_SPEC.md §8.5), so
 * the client has to decode it to drive affordances. This file is therefore a hand-maintained
 * copy of a Rust source of truth — the one real cost of writing the client in TypeScript
 * rather than in Rust (§16 Q6).
 *
 * It is not left to vigilance: `caps.drift.test.ts` parses `caps.rs` and fails if these
 * assignments and that enum ever disagree, in either direction. A capability added on the
 * server without being added here would otherwise silently disable a control, and one removed
 * would silently enable it.
 *
 * `bigint`, not `number`: the set is 48 bits wide and JavaScript's bitwise operators coerce to
 * 32, so `1 << 32` is `1` and every channel capability would alias a space one.
 */
export const CAPS = {
  SPACE_ADMIN: 0n,
  SPACE_EDIT: 1n,
  ROOM_MANAGE: 2n,
  ROLE_MANAGE: 3n,
  GRANT_MANAGE: 4n,
  INVITE_CREATE: 5n,
  INVITE_MANAGE: 6n,
  MEMBER_KICK: 7n,
  MEMBER_BAN: 8n,
  MEMBER_MUTE: 9n,
  MEMBER_RENAME: 10n,
  NICK_SELF: 11n,
  AUDIT_VIEW: 12n,
  EMOJI_MANAGE: 13n,
  WEBHOOK_MANAGE: 14n,
  CH_VIEW: 16n,
  CH_HISTORY: 17n,
  CH_POST: 18n,
  CH_POST_THREAD: 19n,
  CH_THREAD_CREATE: 20n,
  CH_ATTACH: 21n,
  CH_EMBED: 22n,
  CH_MARK_ADD: 23n,
  CH_MARK_JOIN: 24n,
  CH_POST_EDIT_OWN: 25n,
  CH_POST_DELETE_OWN: 26n,
  CH_POST_DELETE_ANY: 27n,
  CH_PIN: 28n,
  CH_MENTION_BROADCAST: 29n,
  CH_MENTION_ROLE: 30n,
  CH_SLOWMODE_BYPASS: 31n,
} as const;

export type CapName = keyof typeof CAPS;

/** A decoded capability set. */
export class Caps {
  private constructor(private readonly bits: bigint) {}

  static readonly NONE = new Caps(0n);

  /**
   * Parses the decimal string the API sends.
   *
   * An unparseable value yields `NONE` rather than throwing. A malformed field should hide
   * controls, never white-screen the app: §13.5's invariant is "never a blank pane".
   */
  static parse(decimal: string | null | undefined): Caps {
    if (decimal === null || decimal === undefined || decimal === "") return Caps.NONE;
    try {
      const bits = BigInt(decimal);
      return bits < 0n ? Caps.NONE : new Caps(bits);
    } catch {
      return Caps.NONE;
    }
  }

  static of(...names: readonly CapName[]): Caps {
    let bits = 0n;
    for (const name of names) bits |= 1n << CAPS[name];
    return new Caps(bits);
  }

  has(name: CapName): boolean {
    return (this.bits & (1n << CAPS[name])) !== 0n;
  }

  hasAll(...names: readonly CapName[]): boolean {
    return names.every((n) => this.has(n));
  }

  /** The names held, sorted, for the §12.7 "why can't I post here?" explainer. */
  names(): CapName[] {
    return (Object.keys(CAPS) as CapName[]).filter((n) => this.has(n)).sort();
  }

  toString(): string {
    return this.bits.toString();
  }
}
