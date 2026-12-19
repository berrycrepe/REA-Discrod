import { beforeEach, describe, expect, it } from "vitest";

import type { PostResponse } from "../api/types";
import { db } from "../store/db";
import * as outbox from "../store/outbox";
import { drainAll, drainChannel, type SendFn, type SendResult } from "./drain";

const CHANNEL = "11111111-1111-7111-8111-111111111111";
const OTHER = "22222222-2222-7222-8222-222222222222";
const ME = "33333333-3333-7333-8333-333333333333";

beforeEach(async () => {
  await db.delete();
  await db.open();
});

/** A server double that records what it was asked to send, in the order it was asked. */
function recorder(behave: (body: string, n: number) => SendResult = () => ({ kind: "x" }) as never) {
  const seen: string[] = [];
  const keys: string[] = [];
  let n = 0;
  const send: SendFn = async (entry) => {
    n += 1;
    seen.push(entry.payload.body);
    keys.push(entry.idem_key);
    return behave(entry.payload.body, n);
  };
  return { send, seen, keys };
}

function applied(body: string, seq: number, id = `srv-${body}`): SendResult {
  const post: PostResponse = {
    id,
    channel_id: CHANNEL,
    seq,
    author_id: ME,
    kind: "text",
    body,
    reply_to_id: null,
    reply_pings: false,
    created_at: new Date(1_700_000_000_000 + seq).toISOString(),
    edited_at: null,
    deleted_at: null,
  };
  return { kind: "applied", post };
}

describe("Phase 9's done-criterion: compose offline, reconnect, arrive once in order", () => {
  it("sends three offline posts in the order typed, exactly once each", async () => {
    // Composed with no network: nothing is sent, and all three are on screen as pending.
    await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    await outbox.enqueuePost(CHANNEL, ME, "two", { now: 2_000 });
    await outbox.enqueuePost(CHANNEL, ME, "three", { now: 3_000 });
    expect(await db.posts.where("state").equals("pending").count()).toBe(3);

    // Reconnect.
    let seq = 0;
    const rec = recorder((body) => applied(body, (seq += 1)));
    const report = await drainChannel(CHANNEL, rec.send);

    expect(rec.seen).toEqual(["one", "two", "three"]);
    expect(report).toEqual({ sent: 3, refused: 0, stalled: false });

    // Exactly once: each was offered to the server a single time...
    expect(new Set(rec.keys).size).toBe(3);
    // ...and exactly three posts exist, all confirmed, none left pending or duplicated.
    expect(await db.posts.count()).toBe(3);
    expect(await db.posts.where("state").equals("confirmed").count()).toBe(3);
    expect(await db.outbox.count()).toBe(0);
    const bodies = (await db.posts.orderBy("[channel_id+seq]").toArray()).map((p) => p.body);
    expect(bodies).toEqual(["one", "two", "three"]);
  });

  it("survives a hard quit mid-drain and still delivers the rest in order, once", async () => {
    // The harder half of the criterion: the process dies after the first send succeeded.
    await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    await outbox.enqueuePost(CHANNEL, ME, "two", { now: 2_000 });
    await outbox.enqueuePost(CHANNEL, ME, "three", { now: 3_000 });

    let seq = 0;
    const first = recorder((body, n) => (n === 1 ? applied(body, (seq += 1)) : { kind: "unavailable" }));
    await drainChannel(CHANNEL, first.send);

    // Hard quit: close the database without draining the rest.
    db.close();
    await db.open();

    const second = recorder((body) => applied(body, (seq += 1)));
    await drainChannel(CHANNEL, second.send);

    // "one" succeeded, so it is never offered again. "two" was offered, lost to the network,
    // and offered again — which is correct and is what the idempotency key exists for. The
    // "exactly once" property is about what the server *applies*, not about what it is
    // offered, so asserting on the offers would be asserting the wrong thing.
    expect(first.seen).toEqual(["one", "two"]);
    expect(second.seen).toEqual(["two", "three"]);
    expect(second.seen).not.toContain("one");

    // Re-offered under its original key, so the server can recognise the repeat.
    expect(second.keys[0]).toBe(first.keys[1]);

    // Applied exactly once each: three posts, no duplicates, nothing left queued.
    expect(await db.posts.where("state").equals("confirmed").count()).toBe(3);
    expect(await db.outbox.count()).toBe(0);
    const delivered = (await db.posts.orderBy("[channel_id+seq]").toArray()).map((p) => p.body);
    expect(delivered).toEqual(["one", "two", "three"]);
  });

  it("re-offers a post with the same idempotency key, so a retry cannot duplicate it", async () => {
    // The server's protection is the key; the client's job is to not change it between tries.
    await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });

    const failing = recorder(() => ({ kind: "unavailable" }));
    await drainChannel(CHANNEL, failing.send);
    const succeeding = recorder((body) => applied(body, 1));
    await drainChannel(CHANNEL, succeeding.send);

    expect(failing.keys).toEqual(succeeding.keys);
    expect(await db.posts.where("state").equals("confirmed").count()).toBe(1);
  });

  it("adopts the server's post when it answers 'already applied'", async () => {
    // §13.3's 409 branch. The reply carries the original post, so the client takes it rather
    // than reporting an error for something that in fact succeeded.
    await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    const rec = recorder((body) => applied(body, 7, "the-original"));
    const report = await drainChannel(CHANNEL, rec.send);

    expect(report.sent).toBe(1);
    expect((await db.posts.get("the-original"))?.seq).toBe(7);
    expect(await db.posts.count()).toBe(1);
  });
});

describe("ordering under failure", () => {
  it("stops at the first unsendable entry rather than skipping past it", async () => {
    // Skipping would deliver later posts before earlier ones — the exact thing §13.3's
    // per-channel ordering exists to prevent.
    await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    await outbox.enqueuePost(CHANNEL, ME, "two", { now: 2_000 });
    await outbox.enqueuePost(CHANNEL, ME, "three", { now: 3_000 });

    const rec = recorder((body) => (body === "one" ? { kind: "unavailable" } : applied(body, 1)));
    const report = await drainChannel(CHANNEL, rec.send);

    expect(rec.seen).toEqual(["one"]);
    expect(report).toEqual({ sent: 0, refused: 0, stalled: true });
    expect(await db.posts.where("state").equals("pending").count()).toBe(3);
  });

  it("moves past a refused entry, because it will never succeed", async () => {
    await outbox.enqueuePost(CHANNEL, ME, "bad", { now: 1_000 });
    await outbox.enqueuePost(CHANNEL, ME, "good", { now: 2_000 });

    const rec = recorder((body) =>
      body === "bad" ? { kind: "refused", reason: "You can't post here." } : applied(body, 1),
    );
    const report = await drainChannel(CHANNEL, rec.send);

    expect(rec.seen).toEqual(["bad", "good"]);
    expect(report).toEqual({ sent: 1, refused: 1, stalled: false });
    // The refusal is on the post, with its reason, awaiting a human decision.
    const failed = await db.posts.where("state").equals("failed").first();
    expect(failed?.body).toBe("bad");
    expect(failed?.failure).toBe("You can't post here.");
  });

  it("counts an attempt when the network is unavailable, so a stuck entry is visible", async () => {
    const { entry } = await outbox.enqueuePost(CHANNEL, ME, "one", { now: 1_000 });
    const rec = recorder(() => ({ kind: "unavailable" }));
    await drainChannel(CHANNEL, rec.send);
    await drainChannel(CHANNEL, rec.send);
    expect((await db.outbox.get(entry.idem_key))?.attempts).toBe(2);
  });
});

describe("channels drain independently", () => {
  it("one unreachable channel does not hold up another", async () => {
    await outbox.enqueuePost(CHANNEL, ME, "stuck", { now: 1_000 });
    await outbox.enqueuePost(OTHER, ME, "fine", { now: 2_000 });

    const rec = recorder((body) =>
      body === "stuck" ? { kind: "unavailable" } : applied(body, 1),
    );
    const report = await drainAll(rec.send);

    expect(report.sent).toBe(1);
    expect(report.stalled).toBe(true);
    expect(rec.seen.sort()).toEqual(["fine", "stuck"]);
  });

  it("reports nothing to do when the queue is empty", async () => {
    const rec = recorder();
    expect(await drainAll(rec.send)).toEqual({ sent: 0, refused: 0, stalled: false });
    expect(rec.seen).toHaveLength(0);
  });
});
