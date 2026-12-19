import { beforeEach, describe, expect, it } from "vitest";

import { db } from "./db";
import * as outbox from "./outbox";

const CHANNEL = "11111111-1111-7111-8111-111111111111";
const OTHER = "22222222-2222-7222-8222-222222222222";
const ME = "33333333-3333-7333-8333-333333333333";

beforeEach(async () => {
  await db.delete();
  await db.open();
});

describe("queueing a write", () => {
  it("renders the post optimistically and queues it in one go", async () => {
    const { entry, post } = await outbox.enqueuePost(CHANNEL, ME, "hello");

    expect(post.state).toBe("pending");
    expect(post.seq).toBeNull();
    // The id is the idempotency key, so the UI has a stable key from typing to confirmation.
    expect(post.id).toBe(entry.idem_key);

    expect(await db.outbox.count()).toBe(1);
    expect(await db.posts.count()).toBe(1);
  });

  it("gives every write a distinct idempotency key", async () => {
    const keys = new Set<string>();
    for (let i = 0; i < 200; i += 1) {
      const { entry } = await outbox.enqueuePost(CHANNEL, ME, `m${i}`);
      keys.add(entry.idem_key);
    }
    expect(keys.size).toBe(200);
  });
});

describe("per-channel ordering", () => {
  it("drains one channel's writes in the order they were typed", async () => {
    // §13.3's guarantee: three posts composed offline arrive in the order typed.
    const first = await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    const second = await outbox.enqueuePost(CHANNEL, ME, "two", { now: 2_000 });
    const third = await outbox.enqueuePost(CHANNEL, ME, "three", { now: 3_000 });

    const order: string[] = [];
    for (;;) {
      const next = await outbox.nextForChannel(CHANNEL);
      if (next === undefined) break;
      order.push(next.payload.body);
      await outbox.confirm(next.idem_key, {
        id: `server-${next.payload.body}`,
        seq: order.length,
        created_at: next.queued_at,
      });
    }
    expect(order).toEqual(["one", "two", "three"]);
    expect([first, second, third].every((r) => r.entry.idem_key.length === 36)).toBe(true);
  });

  it("keeps channels independent, so one blocked channel does not hold up another", async () => {
    await outbox.enqueuePost(CHANNEL, ME, "mine", { now: 1_000 });
    await outbox.enqueuePost(OTHER, ME, "theirs", { now: 2_000 });

    expect((await outbox.nextForChannel(CHANNEL))?.payload.body).toBe("mine");
    expect((await outbox.nextForChannel(OTHER))?.payload.body).toBe("theirs");
    expect(await outbox.channelsWithWork()).toHaveLength(2);
  });

  it("does not offer a failed entry as the next one to send", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "doomed", { now: 1_000 });
    await outbox.enqueuePost(CHANNEL, ME, "after", { now: 2_000 });
    await outbox.fail(entry.idem_key, "nope");

    // A failed head must not block the queue behind it, and must not be retried silently.
    expect((await outbox.nextForChannel(CHANNEL))?.payload.body).toBe("after");
  });
});

describe("confirming", () => {
  it("replaces the local id with the server's and leaves nothing queued", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "hello");
    await outbox.confirm(entry.idem_key, {
      id: "server-id",
      seq: 42,
      created_at: "2026-12-20T00:00:00Z",
    });

    expect(await db.posts.get(entry.idem_key)).toBeUndefined();
    const stored = await db.posts.get("server-id");
    expect(stored?.state).toBe("confirmed");
    expect(stored?.seq).toBe(42);
    // Still carries what was typed: confirmation must not blank the body.
    expect(stored?.body).toBe("hello");
    // And no longer points at a queue entry that has gone.
    expect(stored?.idem_key).toBeUndefined();
    expect(await db.outbox.count()).toBe(0);
  });
});

describe("failing, retrying and discarding", () => {
  it("shows the reason on the post, not just in the queue", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "hello");
    await outbox.fail(entry.idem_key, "You can't post here.");

    expect((await db.posts.get(entry.idem_key))?.state).toBe("failed");
    expect((await db.posts.get(entry.idem_key))?.failure).toBe("You can't post here.");
  });

  it("clears the reason when retried, rather than leaving stale text on the post", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "hello");
    await outbox.fail(entry.idem_key, "You can't post here.");
    await outbox.retry(entry.idem_key);

    const post = await db.posts.get(entry.idem_key);
    expect(post?.state).toBe("pending");
    expect(post?.failure).toBeUndefined();
    expect((await outbox.nextForChannel(CHANNEL))?.idem_key).toBe(entry.idem_key);
  });

  it("discarding removes the post as well as the queue entry", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "hello");
    await outbox.discard(entry.idem_key);

    expect(await db.posts.count()).toBe(0);
    expect(await db.outbox.count()).toBe(0);
  });

  it("counts attempts so a retry loop is visible rather than invisible", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "hello");
    await outbox.recordAttempt(entry.idem_key);
    await outbox.recordAttempt(entry.idem_key);
    expect((await db.outbox.get(entry.idem_key))?.attempts).toBe(2);
  });
});

describe("collapsing edits and deletes of a pending post", () => {
  it("an edit rewrites the queued entry instead of queueing a second operation", async () => {
    // §13.3: an edit against an id the server has never seen cannot be a separate request.
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "frist");
    expect(await outbox.collapseEdit(entry.idem_key, "first")).toBe(true);

    expect(await db.outbox.count()).toBe(1);
    expect((await db.outbox.get(entry.idem_key))?.payload.body).toBe("first");
    expect((await db.posts.get(entry.idem_key))?.body).toBe("first");
  });

  it("a delete removes the entry outright", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "oops");
    expect(await outbox.collapseDelete(entry.idem_key)).toBe(true);
    expect(await db.outbox.count()).toBe(0);
    expect(await db.posts.count()).toBe(0);
  });

  it("reports when there was nothing pending, so the caller sends a real request", async () => {
    expect(await outbox.collapseEdit("not-a-key", "x")).toBe(false);
    expect(await outbox.collapseDelete("not-a-key")).toBe(false);
  });

  it("will not collapse an edit into an entry that has already failed", async () => {
    // A failed entry is awaiting a human decision — retry or discard. Quietly editing it
    // would make that decision on their behalf.
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "hello");
    await outbox.fail(entry.idem_key, "nope");
    expect(await outbox.collapseEdit(entry.idem_key, "changed")).toBe(false);
  });
});

describe("the queue is bounded", () => {
  it("fails the oldest writes past 200 per channel, with a reason", async () => {
    for (let i = 0; i < 205; i += 1) {
      await outbox.enqueuePost(CHANNEL, ME, `m${i}`, { now: 1_000 + i });
    }

    const pending = await db.outbox.where("state").equals("pending").toArray();
    const failed = await db.outbox.where("state").equals("failed").toArray();
    expect(pending).toHaveLength(outbox.MAX_ENTRIES_PER_CHANNEL);
    expect(failed).toHaveLength(5);
    // The *oldest* are the ones dropped, and they say why.
    expect(failed.map((e) => e.payload.body)).toEqual(["m0", "m1", "m2", "m3", "m4"]);
    expect(failed[0]?.failure).toMatch(/too many/i);
  });

  it("fails writes older than seven days rather than retrying them forever", async () => {
    const start = Date.parse("2026-12-01T00:00:00Z");
    await outbox.enqueuePost(CHANNEL, ME, "ancient", { now: start });
    await outbox.enqueuePost(CHANNEL, ME, "recent", { now: start + outbox.MAX_AGE_MS });

    await outbox.enforceBounds(CHANNEL, start + outbox.MAX_AGE_MS + 1);

    const failed = await db.outbox.where("state").equals("failed").toArray();
    expect(failed.map((e) => e.payload.body)).toEqual(["ancient"]);
    expect(failed[0]?.failure).toMatch(/seven days/i);
    expect((await db.outbox.get({ state: "pending" }))?.payload.body).toBe("recent");
  });

  it("counts the bound per channel, not globally", async () => {
    for (let i = 0; i < 150; i += 1) {
      await outbox.enqueuePost(CHANNEL, ME, `a${i}`, { now: 1_000 + i });
      await outbox.enqueuePost(OTHER, ME, `b${i}`, { now: 1_000 + i });
    }
    // 300 entries in total, but 150 in each channel, so nothing is over the bound.
    expect(await db.outbox.where("state").equals("failed").count()).toBe(0);
  });
});

describe("surviving a restart", () => {
  it("keeps pending writes and shows them as pending, not as sent", async () => {
    // Phase 9's done-criterion: "a hard quit with pending writes loses nothing". Closing and
    // reopening the database is what a reload does.
    await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    await outbox.enqueuePost(CHANNEL, ME, "two", { now: 2_000 });
    db.close();
    await db.open();

    const entries = await db.outbox.where("state").equals("pending").toArray();
    expect(entries.map((e) => e.payload.body)).toEqual(["one", "two"]);
    const posts = await db.posts.where("state").equals("pending").toArray();
    expect(posts).toHaveLength(2);
    // And the order survives, so the replay is still in the order they were typed.
    expect((await outbox.nextForChannel(CHANNEL))?.payload.body).toBe("one");
  });
});
