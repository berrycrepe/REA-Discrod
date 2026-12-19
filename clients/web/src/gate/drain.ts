/**
 * Drains the outbox. RECON_SPEC.md §13.3.
 *
 * The send function is injected, so the ordering and exactly-once properties can be asserted
 * against a recording double rather than a live server. Phase 9's done-criterion — "with the
 * network off, three posts can be composed, and on reconnect all three arrive in order exactly
 * once" — is a test in `drain.test.ts` and not a manual demo.
 */
import * as outbox from "../store/outbox";
import type { OutboxEntry } from "../store/db";
import type { PostResponse } from "../api/types";

/** What a send attempt came back with. */
export type SendResult =
  /** 2xx, or a 409 whose body carried the original post: both mean "applied". */
  | { kind: "applied"; post: PostResponse }
  /** A terminal 4xx. The reason is shown on the post. */
  | { kind: "refused"; reason: string }
  /** 5xx, a timeout, or no network. Keep it queued. */
  | { kind: "unavailable" };

export type SendFn = (entry: OutboxEntry) => Promise<SendResult>;

export interface DrainReport {
  sent: number;
  refused: number;
  /** True when the drain stopped because the network is unavailable. */
  stalled: boolean;
}

/**
 * Drains one channel, in order, stopping at the first thing that cannot be sent.
 *
 * Stopping rather than skipping is the whole point: §13.3 guarantees that two posts typed
 * offline arrive in the order typed, and skipping a stalled entry to try the next one would
 * deliver them backwards. A *refused* entry is different — it will never succeed, so the queue
 * moves past it, which is why `refused` does not set `stalled`.
 */
export async function drainChannel(channelId: string, send: SendFn): Promise<DrainReport> {
  const report: DrainReport = { sent: 0, refused: 0, stalled: false };

  for (;;) {
    const entry = await outbox.nextForChannel(channelId);
    if (entry === undefined) return report;

    const result = await send(entry);
    if (result.kind === "applied") {
      // A 409 and a 201 take the same path deliberately: with the idempotency key stable
      // across retries, "already applied" is success, and treating it as an error is how a
      // retry turns into a duplicate on screen.
      await outbox.confirm(entry.idem_key, {
        id: result.post.id,
        seq: result.post.seq,
        created_at: result.post.created_at,
        body: result.post.body,
        author_id: result.post.author_id,
        reply_to_id: result.post.reply_to_id,
        edited_at: result.post.edited_at,
        deleted_at: result.post.deleted_at,
      });
      report.sent += 1;
      continue;
    }

    if (result.kind === "refused") {
      await outbox.fail(entry.idem_key, result.reason);
      report.refused += 1;
      continue;
    }

    await outbox.recordAttempt(entry.idem_key);
    report.stalled = true;
    return report;
  }
}

/**
 * Drains every channel with work.
 *
 * Channels go concurrently — §13.3 only orders writes *within* a channel, and one unreachable
 * channel must not hold up the rest.
 */
export async function drainAll(send: SendFn): Promise<DrainReport> {
  const channels = await outbox.channelsWithWork();
  const reports = await Promise.all(channels.map((c) => drainChannel(c, send)));
  return reports.reduce<DrainReport>(
    (acc, r) => ({
      sent: acc.sent + r.sent,
      refused: acc.refused + r.refused,
      stalled: acc.stalled || r.stalled,
    }),
    { sent: 0, refused: 0, stalled: false },
  );
}
