/**
 * The write queue. RECON_SPEC.md §13.3.
 *
 * Pure persistence and ordering rules; it does no network I/O of its own. The drainer
 * (`src/gate/drain.ts`) supplies a send function, which keeps every rule here testable with no
 * server and makes the §13.3 ordering guarantee something that can be asserted rather than
 * hoped for.
 */
import Dexie from "dexie";

import { db, type LocalPost, type OutboxEntry } from "./db";
import { uuidv7 } from "./uuid";

/** §13.3: 200 entries or 7 days per channel, whichever comes first. */
export const MAX_ENTRIES_PER_CHANNEL = 200;
export const MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;

export interface EnqueueResult {
  entry: OutboxEntry;
  post: LocalPost;
}

/**
 * Queues a post and renders it optimistically.
 *
 * The entry and the optimistic post are written in **one transaction**. Separately, a crash
 * between them would leave either a queued write with nothing on screen or a post on screen
 * that will never be sent — and "a hard quit with pending writes loses nothing" is one of
 * Phase 9's done-criteria.
 */
export async function enqueuePost(
  channelId: string,
  authorId: string,
  body: string,
  opts: { replyToId?: string; now?: number } = {},
): Promise<EnqueueResult> {
  const nowMs = opts.now ?? Date.now();
  const idemKey = uuidv7(nowMs);
  const queuedAt = new Date(nowMs).toISOString();

  const entry: OutboxEntry = {
    idem_key: idemKey,
    op: "post.create",
    channel_id: channelId,
    payload: opts.replyToId === undefined ? { body } : { body, reply_to_id: opts.replyToId },
    attempts: 0,
    queued_at: queuedAt,
    state: "pending",
  };

  // The optimistic post carries the idempotency key as its id, so the UI has a stable React
  // key from the moment of typing to the moment the server's id replaces it.
  const post: LocalPost = {
    id: idemKey,
    channel_id: channelId,
    seq: null,
    author_id: authorId,
    body,
    reply_to_id: opts.replyToId ?? null,
    created_at: queuedAt,
    edited_at: null,
    deleted_at: null,
    state: "pending",
    idem_key: idemKey,
  };

  await db.transaction("rw", db.outbox, db.posts, async () => {
    await db.outbox.add(entry);
    await db.posts.put(post);
  });
  await enforceBounds(channelId, nowMs);
  return { entry, post };
}

/**
 * The next entry to send for a channel, oldest first.
 *
 * One at a time per channel, because §13.3 requires two posts typed offline to arrive in the
 * order they were typed. Different channels are free to drain concurrently, which is why this
 * is scoped to a channel rather than returning a global queue.
 */
export async function nextForChannel(channelId: string): Promise<OutboxEntry | undefined> {
  return db.outbox
    .where("[channel_id+queued_at]")
    .between([channelId, Dexie.minKey], [channelId, Dexie.maxKey])
    .filter((e) => e.state === "pending")
    .first();
}

/** Every channel with something waiting. */
export async function channelsWithWork(): Promise<string[]> {
  const pending = await db.outbox.where("state").equals("pending").toArray();
  return [...new Set(pending.map((e) => e.channel_id))];
}

/**
 * Confirms an entry: the post becomes the server's.
 *
 * The optimistic row is **deleted and re-added** under the server's id rather than updated in
 * place, because the primary key itself changes. Doing both in one transaction with the
 * entry's removal means a crash cannot leave a confirmed post still queued, which would send
 * it twice — the `Idempotency-Key` would make the server return the original, so nothing would
 * break, but the client would do needless work on every launch.
 */
export async function confirm(
  idemKey: string,
  serverPost: Pick<LocalPost, "id" | "seq" | "created_at"> & Partial<LocalPost>,
): Promise<void> {
  await db.transaction("rw", db.outbox, db.posts, async () => {
    const optimistic = await db.posts.get(idemKey);
    await db.posts.delete(idemKey);
    await db.posts.put({
      ...(optimistic ?? ({} as LocalPost)),
      ...serverPost,
      state: "confirmed",
      // Cleared, not left pointing at a queue entry that no longer exists.
      idem_key: undefined,
    });
    await db.outbox.delete(idemKey);
  });
}

/** Marks an entry failed after a terminal 4xx, with the reason shown on the post. */
export async function fail(idemKey: string, reason: string): Promise<void> {
  await db.transaction("rw", db.outbox, db.posts, async () => {
    await db.outbox.update(idemKey, { state: "failed", failure: reason });
    await db.posts.update(idemKey, { state: "failed", failure: reason });
  });
}

/** Counts a failed attempt that is worth retrying (5xx or network). */
export async function recordAttempt(idemKey: string): Promise<void> {
  const entry = await db.outbox.get(idemKey);
  if (entry === undefined) return;
  await db.outbox.update(idemKey, { attempts: entry.attempts + 1 });
}

/** Puts a failed entry back in the queue, for the retry affordance in §13.5's `send_failed`. */
export async function retry(idemKey: string): Promise<void> {
  await db.transaction("rw", db.outbox, db.posts, async () => {
    await db.outbox.update(idemKey, { state: "pending", failure: undefined });
    await db.posts.update(idemKey, { state: "pending", failure: undefined });
  });
}

/** Drops a failed entry and its optimistic post, for the discard affordance. */
export async function discard(idemKey: string): Promise<void> {
  await db.transaction("rw", db.outbox, db.posts, async () => {
    await db.outbox.delete(idemKey);
    await db.posts.delete(idemKey);
  });
}

/**
 * Collapses an edit into a still-pending entry. §13.3.
 *
 * Editing a pending post must not queue a second operation against an id the server has never
 * seen. Returns false when there is no pending entry, meaning the caller should send a normal
 * edit against a real post id.
 */
export async function collapseEdit(idemKey: string, body: string): Promise<boolean> {
  const entry = await db.outbox.get(idemKey);
  if (entry === undefined || entry.state !== "pending") return false;
  await db.transaction("rw", db.outbox, db.posts, async () => {
    await db.outbox.update(idemKey, { payload: { ...entry.payload, body } });
    await db.posts.update(idemKey, { body });
  });
  return true;
}

/**
 * Deletes a still-pending post by removing its queue entry outright. §13.3.
 *
 * Returns false when nothing was pending, so the caller issues a real delete instead.
 */
export async function collapseDelete(idemKey: string): Promise<boolean> {
  const entry = await db.outbox.get(idemKey);
  if (entry === undefined) return false;
  await discard(idemKey);
  return true;
}

/**
 * Applies §13.3's bound: 200 entries or 7 days per channel.
 *
 * Over the bound, the **oldest** pending writes are marked failed with an explicit reason
 * rather than retried forever or silently dropped. A write that can never succeed should say
 * so on the post; a queue that grows without limit eventually takes the app down with it.
 */
export async function enforceBounds(channelId: string, nowMs: number = Date.now()): Promise<void> {
  const entries = await db.outbox
    .where("[channel_id+queued_at]")
    .between([channelId, Dexie.minKey], [channelId, Dexie.maxKey])
    .filter((e) => e.state === "pending")
    .toArray();

  const tooOld = entries.filter((e) => nowMs - Date.parse(e.queued_at) > MAX_AGE_MS);
  for (const entry of tooOld) {
    await fail(entry.idem_key, "This message sat unsent for more than seven days.");
  }

  const fresh = entries.filter((e) => !tooOld.includes(e));
  if (fresh.length > MAX_ENTRIES_PER_CHANNEL) {
    // Oldest first: `queued_at` ordering comes from the compound index.
    const excess = fresh.slice(0, fresh.length - MAX_ENTRIES_PER_CHANNEL);
    for (const entry of excess) {
      await fail(entry.idem_key, "Too many unsent messages in this channel.");
    }
  }
}
