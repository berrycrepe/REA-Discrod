/**
 * The local store. RECON_SPEC.md §13.3.
 *
 * Reads come from here, which is what makes the app browsable with the network off, and the
 * outbox lives here too so a queued write survives quitting the app.
 *
 * IndexedDB via Dexie rather than `localStorage`: the outbox must survive a hard quit
 * mid-write, and `localStorage` is synchronous, string-only and has no transactions, so a
 * crash between two writes can leave it inconsistent. That is precisely the failure Phase 9's
 * done-criteria test for.
 */
import Dexie, { type EntityTable } from "dexie";

/** A post as held locally, which is a superset of what the server returns. */
export interface LocalPost {
  /** Server id, or the outbox entry's `idem_key` while the post is still pending. */
  id: string;
  channel_id: string;
  /**
   * Server sequence, or `null` while pending.
   *
   * Pending posts have no `seq` because only the server allocates one (§8.6 D3). They sort
   * after every confirmed post by `created_at`, which is why the timeline cannot simply sort
   * on `seq`.
   */
  seq: number | null;
  author_id: string | null;
  body: string | null;
  reply_to_id: string | null;
  created_at: string;
  edited_at: string | null;
  deleted_at: string | null;
  /** Three-state rendering, per §13.3. */
  state: "pending" | "confirmed" | "failed";
  /**
   * Why it failed, shown inline on the post. Only set when `state === "failed"`.
   *
   * `| undefined` explicitly, because `exactOptionalPropertyTypes` is on and these fields are
   * *cleared* on retry and on confirmation. Without it, "set this back to absent" would not
   * typecheck and the alternative is a cast, which would hide a real mistake later.
   */
  failure?: string | undefined;
  /** The outbox entry that produced it, while one exists. */
  idem_key?: string | undefined;
}

export interface LocalChannel {
  id: string;
  space_id: string | null;
  kind: "room" | "thread" | "chat";
  name: string | null;
  topic: string | null;
  slow_mode_secs: number;
  position: number | null;
  seq_head: number;
  /**
   * Whether the locally-held history is known to be contiguous back from `seq_head`.
   *
   * False after a `RESYNC` or a resume-window overrun, which is what `history_gap` in §13.5
   * renders as an explicit divider rather than a quietly incomplete timeline.
   */
  contiguous: boolean;
}

export interface LocalSpace {
  id: string;
  name: string;
  slug: string | null;
  owner_id: string;
  gate: string;
  /** Decimal bitset string, decoded with `Caps.parse`. */
  my_caps: string;
}

/** A queued write. §13.3. */
export interface OutboxEntry {
  /** UUIDv7, and also the `Idempotency-Key` header. Stable across retries by construction. */
  idem_key: string;
  /** Only `post.create` is queued; marks and cursors are last-write-wins (§13.3). */
  op: "post.create";
  channel_id: string;
  payload: { body: string; reply_to_id?: string };
  attempts: number;
  /** When it was queued, for the 7-day bound. */
  queued_at: string;
  /** Set once the server has refused it terminally. Clearable; see `LocalPost.failure`. */
  failure?: string | undefined;
  state: "pending" | "failed";
}

/** The highest read position per channel. Last-write-wins, never queued (§13.3). */
export interface LocalCursor {
  channel_id: string;
  read_seq: number;
  /** Whether this value still needs sending. */
  dirty: boolean;
}

/** Session state the reconnect ladder needs across reloads (§13.2). */
export interface SessionRecord {
  key: "current";
  account_id: string;
  access_token: string;
  refresh_token: string;
  /** Gateway session, for `RESUME`. */
  session_id: string | null;
  /** Highest `seq` acknowledged per stream, for the resume request. */
  acks: Record<string, number>;
}

export class HearthDb extends Dexie {
  posts!: EntityTable<LocalPost, "id">;
  channels!: EntityTable<LocalChannel, "id">;
  spaces!: EntityTable<LocalSpace, "id">;
  outbox!: EntityTable<OutboxEntry, "idem_key">;
  cursors!: EntityTable<LocalCursor, "channel_id">;
  session!: EntityTable<SessionRecord, "key">;

  constructor(name = "hearth") {
    super(name);
    this.version(1).stores({
      // `[channel_id+seq]` is the timeline's read path; `state` indexes the pending set so a
      // reload can render pending posts without scanning every post ever cached.
      posts: "id, channel_id, [channel_id+seq], state, idem_key",
      channels: "id, space_id",
      spaces: "id",
      // `[channel_id+queued_at]` is the drain order: §13.3 requires one channel's writes to
      // leave in the order they were typed.
      outbox: "idem_key, channel_id, state, [channel_id+queued_at]",
      cursors: "channel_id, dirty",
      session: "key",
    });
  }
}

export const db = new HearthDb();
