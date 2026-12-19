/**
 * The gateway connection. RECON_SPEC.md §10.3 and §13.2.
 *
 * Wires the ladder to a socket. The socket factory and the timer are injected so the whole
 * ladder can be driven in a test without a server and without waiting out a real backoff —
 * §13.2's branches are mostly the ones that are hard to reproduce deliberately.
 */
import { backoffMs, decide, type TerminalState } from "./ladder";
import { CLOSE, OP, type Frame } from "./protocol";
import type { DegradedState } from "./states";

/** The subset of WebSocket this client uses, so a test can supply a double. */
export interface SocketLike {
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: (() => void) | null;
  onclose: ((ev: { code: number; wasClean: boolean }) => void) | null;
  onmessage: ((ev: { data: string }) => void) | null;
  onerror: (() => void) | null;
}

export interface ConnectionHooks {
  /** Builds a socket for a URL. Injected so tests need no network. */
  connect: (url: string) => SocketLike;
  /** Resolves after `ms`. Injected so tests need no real delay. */
  sleep: (ms: number) => Promise<void>;
  /** Refreshes the access token. Resolves to null when the refresh itself failed. */
  refresh: () => Promise<string | null>;
  /** Reports the user-visible state. Every transition goes through here. */
  onState: (state: DegradedState, info?: { attempt?: number }) => void;
  /** An `EVENT` frame's payload, for the store to apply. */
  onEvent: (kind: string, payload: unknown) => void;
  /** A `RESYNC`: the named streams must be refetched over REST. */
  onResync: (streams: string[]) => void;
  /** A successful handshake, so the outbox can drain. */
  onConnected: () => void;
  /** Terminal: the ladder has stopped and will not retry. */
  onTerminal: (state: TerminalState) => void;
}

export interface ConnectionConfig {
  url: string;
  accessToken: string;
  /** Gateway session to resume into, when one is known. */
  sessionId?: string | null;
  /** Highest acknowledged `seq` per stream, for `RESUME`. */
  acks?: Record<string, number>;
}

/**
 * Drives one gateway connection and its reconnects.
 *
 * Deliberately not a React hook: the ladder outlives any component, and a reconnect that
 * restarted because a pane re-rendered would be its own bug.
 */
export class Connection {
  private socket: SocketLike | null = null;
  private attempt = 0;
  private stopped = false;
  private closingCleanly = false;

  constructor(
    private config: ConnectionConfig,
    private readonly hooks: ConnectionHooks,
  ) {}

  /** The acks as last updated, for persisting across a reload. */
  get acks(): Record<string, number> {
    return { ...(this.config.acks ?? {}) };
  }

  get sessionId(): string | null {
    return this.config.sessionId ?? null;
  }

  start(): void {
    this.stopped = false;
    this.open();
  }

  /**
   * Leaves deliberately.
   *
   * 1000 destroys the session server-side, which §13.2 makes the encoding of intent: a client
   * that wants to come back must close abnormally instead.
   */
  stop(): void {
    this.stopped = true;
    this.closingCleanly = true;
    this.socket?.close(1000, "client leaving");
    this.socket = null;
  }

  private open(): void {
    if (this.stopped) return;
    this.hooks.onState("connecting", this.attempt >= 3 ? { attempt: this.attempt } : undefined);

    const socket = this.hooks.connect(this.config.url);
    this.socket = socket;

    socket.onopen = () => {
      // §10.3 has the server speak first with HELLO; the client answers AUTH or RESUME.
      const resuming = this.config.sessionId !== null && this.config.sessionId !== undefined;
      socket.send(
        JSON.stringify(
          resuming
            ? {
                op: OP.RESUME,
                d: { session_id: this.config.sessionId, acks: this.config.acks ?? {} },
              }
            : { op: OP.AUTH, d: { token: this.config.accessToken } },
        ),
      );
    };

    socket.onmessage = (ev) => this.onFrame(ev.data);
    socket.onerror = () => {
      // An error is always followed by a close; the close carries the code, so the decision
      // is made there. Acting here as well would run the ladder twice for one disconnect.
    };
    socket.onclose = (ev) => {
      this.socket = null;
      void this.onClose(ev.wasClean ? ev.code : undefined);
    };
  }

  private onFrame(raw: string): void {
    let frame: Frame;
    try {
      frame = JSON.parse(raw) as Frame;
    } catch {
      // A frame we cannot parse is the server's problem, not a reason to tear the app down.
      // §13.5's invariant is "never a raw error code" — and certainly never a blank pane.
      return;
    }

    switch (frame.op) {
      case OP.HELLO:
        // Carries the heartbeat interval and gate_url targets. The handshake is already sent
        // from `onopen`, so nothing more is required here.
        break;
      case OP.READY:
      case OP.RESUMED: {
        this.attempt = 0;
        const d = frame.d as { session_id?: string } | undefined;
        if (d?.session_id !== undefined) this.config = { ...this.config, sessionId: d.session_id };
        this.hooks.onState("connected");
        this.hooks.onConnected();
        break;
      }
      case OP.RESYNC: {
        // Keep the session; refetch the named streams over REST (§13.2).
        const d = frame.d as { streams?: string[] } | undefined;
        this.hooks.onState("resyncing");
        this.hooks.onResync(d?.streams ?? []);
        break;
      }
      case OP.EVENT: {
        const d = frame.d as
          | { kind?: string; stream?: string; seq?: number; payload?: unknown }
          | undefined;
        if (d?.kind === undefined) break;
        if (d.stream !== undefined && typeof d.seq === "number") {
          // Acks are a running maximum: frames can be replayed on resume, and a lower seq
          // arriving later must not walk the watermark backwards.
          const acks = { ...(this.config.acks ?? {}) };
          acks[d.stream] = Math.max(acks[d.stream] ?? 0, d.seq);
          this.config = { ...this.config, acks };
        }
        this.hooks.onEvent(d.kind, d.payload);
        break;
      }
      case OP.BEAT:
        this.socket?.send(JSON.stringify({ op: OP.BEAT_ACK }));
        break;
      case OP.FAULT:
        // Carries gate_url targets before a drain. The close that follows decides what to do.
        break;
      default:
        break;
    }
  }

  private async onClose(code: number | undefined): Promise<void> {
    if (this.stopped) return;

    const action = decide(code, this.closingCleanly);
    this.closingCleanly = false;

    if (action.kind === "stop") {
      this.stopped = true;
      this.hooks.onState(action.state);
      this.hooks.onTerminal(action.state);
      return;
    }

    if (action.kind === "refresh") {
      const token = await this.hooks.refresh();
      if (token === null) {
        // §13.2: refresh failed means sign out, which is the app's decision, not the
        // connection's. `access_lost` is the state; the shell shows sign-in.
        this.stopped = true;
        this.hooks.onState("access_lost");
        this.hooks.onTerminal("access_lost");
        return;
      }
      // A fresh token means a fresh session: the old session_id no longer applies, and
      // resuming into it would be refused with 4401 in a loop.
      this.config = { ...this.config, accessToken: token, sessionId: null };
      this.attempt = 0;
      this.open();
      return;
    }

    if (action.immediate) {
      // The server asked us to move. No backoff.
      this.open();
      return;
    }

    this.hooks.onState("offline");
    const delay = backoffMs(this.attempt);
    this.attempt += 1;
    await this.hooks.sleep(delay);
    this.open();
  }

  /** Exposed for the ladder test: what close code 4401 does depends on the refresh. */
  static readonly AUTH_FAILED = CLOSE.AUTH_FAILED;
}
