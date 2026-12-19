import { beforeEach, describe, expect, it, vi } from "vitest";

import { Connection, type SocketLike } from "./connection";
import { CLOSE, OP } from "./protocol";
import type { DegradedState } from "./states";

/** A socket double. Nothing here touches the network. */
class FakeSocket implements SocketLike {
  onopen: (() => void) | null = null;
  onclose: ((ev: { code: number; wasClean: boolean }) => void) | null = null;
  onmessage: ((ev: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  readonly sent: string[] = [];
  closedWith: number | undefined;

  send(data: string): void {
    this.sent.push(data);
  }
  close(code?: number): void {
    this.closedWith = code;
  }

  /** Drives the server side. */
  serverSays(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
  serverCloses(code: number | undefined): void {
    this.onclose?.({ code: code ?? 1006, wasClean: code !== undefined });
  }
  get frames(): { op: number; d?: unknown }[] {
    return this.sent.map((s) => JSON.parse(s) as { op: number; d?: unknown });
  }
}

function harness(opts: { refresh?: () => Promise<string | null> } = {}) {
  const sockets: FakeSocket[] = [];
  const states: DegradedState[] = [];
  const events: { kind: string; payload: unknown }[] = [];
  const resyncs: string[][] = [];
  const terminals: string[] = [];
  let connected = 0;

  const conn = new Connection(
    { url: "/v1/gate?v=1&encoding=json", accessToken: "tok" },
    {
      connect: () => {
        const s = new FakeSocket();
        sockets.push(s);
        return s;
      },
      // No real delay: the ladder's timing is covered by `ladder.test.ts`.
      sleep: async () => {},
      refresh: opts.refresh ?? (async () => "fresh-token"),
      onState: (s) => states.push(s),
      onEvent: (kind, payload) => events.push({ kind, payload }),
      onResync: (streams) => resyncs.push(streams),
      onConnected: () => {
        connected += 1;
      },
      onTerminal: (s) => terminals.push(s),
    },
  );

  return {
    conn,
    sockets,
    states,
    events,
    resyncs,
    terminals,
    connectedCount: () => connected,
    last: () => sockets[sockets.length - 1] as FakeSocket,
  };
}

beforeEach(() => vi.useRealTimers());

describe("the handshake", () => {
  it("authenticates on a first connection and reports connected on READY", () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();

    expect(h.last().frames[0]).toEqual({ op: OP.AUTH, d: { token: "tok" } });

    h.last().serverSays({ op: OP.READY, d: { session_id: "sess-1" } });
    expect(h.states).toEqual(["connecting", "connected"]);
    expect(h.connectedCount()).toBe(1);
    expect(h.conn.sessionId).toBe("sess-1");
  });

  it("resumes with the stored session and acks once one is known", async () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.READY, d: { session_id: "sess-1" } });
    h.last().serverSays({
      op: OP.EVENT,
      d: { kind: "post.created", stream: "channel:abc", seq: 7, payload: { id: "p1" } },
    });

    // A network drop: no close code at all.
    h.last().serverCloses(undefined);
    await vi.waitFor(() => expect(h.sockets).toHaveLength(2));
    h.last().onopen?.();

    expect(h.last().frames[0]).toEqual({
      op: OP.RESUME,
      d: { session_id: "sess-1", acks: { "channel:abc": 7 } },
    });
  });

  it("answers a heartbeat", () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.BEAT });
    expect(h.last().frames.at(-1)).toEqual({ op: OP.BEAT_ACK });
  });
});

describe("acks", () => {
  it("never walks backwards when a resume replays a lower seq", async () => {
    // Replay is expected on resume (§13.2), so a lower seq arriving later is normal. Taking
    // it would re-request events the client already has, every time, forever.
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.READY, d: { session_id: "s" } });
    for (const seq of [5, 9, 3]) {
      h.last().serverSays({
        op: OP.EVENT,
        d: { kind: "post.created", stream: "channel:abc", seq, payload: {} },
      });
    }
    expect(h.conn.acks).toEqual({ "channel:abc": 9 });
  });

  it("tracks streams separately", () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.EVENT, d: { kind: "k", stream: "a", seq: 2, payload: {} } });
    h.last().serverSays({ op: OP.EVENT, d: { kind: "k", stream: "b", seq: 5, payload: {} } });
    expect(h.conn.acks).toEqual({ a: 2, b: 5 });
  });
});

describe("the reconnect ladder, driven", () => {
  it("backs off and resumes after a network drop", async () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.READY, d: { session_id: "s" } });
    h.last().serverCloses(undefined);

    await vi.waitFor(() => expect(h.sockets).toHaveLength(2));
    // The user was told, rather than left looking at a silent stall.
    expect(h.states).toContain("offline");
  });

  it("reconnects at once when the server is draining, without going offline first", async () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.READY, d: { session_id: "s" } });
    h.states.length = 0;
    h.last().serverCloses(CLOSE.DRAINING);

    await vi.waitFor(() => expect(h.sockets).toHaveLength(2));
    // §13.2: the server asked us to move. Showing "offline" during a deploy would be a lie.
    expect(h.states).not.toContain("offline");
    expect(h.states).toEqual(["connecting"]);
  });

  it("refreshes the token on 4401 and starts a fresh session, not a resume", async () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.READY, d: { session_id: "sess-1" } });
    h.last().serverCloses(CLOSE.AUTH_FAILED);

    await vi.waitFor(() => expect(h.sockets).toHaveLength(2));
    h.last().onopen?.();

    // Resuming into a session the old token owned would be refused 4401 again, in a loop.
    expect(h.last().frames[0]).toEqual({ op: OP.AUTH, d: { token: "fresh-token" } });
  });

  it("gives up when the refresh itself fails", async () => {
    const h = harness({ refresh: async () => null });
    h.conn.start();
    h.last().onopen?.();
    h.last().serverCloses(CLOSE.AUTH_FAILED);

    await vi.waitFor(() => expect(h.terminals).toEqual(["access_lost"]));
    expect(h.sockets).toHaveLength(1);
  });

  it("stops on each terminal close, with its own state and no retry", async () => {
    for (const [code, expected] of [
      [CLOSE.FORBIDDEN, "access_lost"],
      [CLOSE.SESSION_SUPERSEDED, "superseded"],
      [CLOSE.UNSUPPORTED_VERSION, "update_required"],
    ] as const) {
      const h = harness();
      h.conn.start();
      h.last().onopen?.();
      h.last().serverCloses(code);

      await vi.waitFor(() => expect(h.terminals).toEqual([expected]));
      // No reconnection attempt whatsoever.
      expect(h.sockets, `close ${code} retried`).toHaveLength(1);
    }
  });

  it("does not reconnect after the client closes cleanly", async () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.READY, d: { session_id: "s" } });
    const socket = h.last();
    h.conn.stop();

    // §13.2 encodes intent in the close code: 1000 destroys the session deliberately.
    expect(socket.closedWith).toBe(1000);
    socket.serverCloses(1000);
    await new Promise((r) => setTimeout(r, 5));
    expect(h.sockets).toHaveLength(1);
  });
});

describe("RESYNC and events", () => {
  it("reports the affected streams and shows the channel-scoped indicator", () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.RESYNC, d: { streams: ["channel:abc"] } });

    expect(h.resyncs).toEqual([["channel:abc"]]);
    expect(h.states).toContain("resyncing");
  });

  it("passes events through with their kind", () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    h.last().serverSays({ op: OP.EVENT, d: { kind: "post.created", payload: { id: "p1" } } });
    expect(h.events).toEqual([{ kind: "post.created", payload: { id: "p1" } }]);
  });

  it("ignores a frame it cannot parse rather than tearing the app down", () => {
    // §13.5's invariant: never a blank pane. A malformed frame is the server's problem.
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    expect(() => h.last().onmessage?.({ data: "{not json" })).not.toThrow();
    expect(h.terminals).toHaveLength(0);
  });

  it("ignores an unknown op, so a newer server does not break an older client", () => {
    const h = harness();
    h.conn.start();
    h.last().onopen?.();
    expect(() => h.last().serverSays({ op: 99, d: {} })).not.toThrow();
  });
});
