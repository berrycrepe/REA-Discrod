/**
 * The degraded states. RECON_SPEC.md §13.5.
 *
 * Each is a defined state with its own copy, not an exception trace. The invariants §13.5
 * states: **never a blank pane, never a raw error code, never a silent stall**, and
 * `history_gap` is always visible rather than quietly showing an incomplete timeline.
 *
 * ## A ninth state, and why
 *
 * §13.5's table has eight rows. §13.2's ladder names **three** terminal close codes — 4403
 * forbidden, 4409 superseded, 4426 unsupported version — and says each must "show a specific
 * user-visible state". The table supplies copy for 4403 (`access_lost`) and 4426
 * (`update_required`) but **none for 4409**, so one of the three documented terminal closes has
 * no state to land in.
 *
 * It is not folded into `access_lost`. That row means "kicked, banned, or room deleted", and
 * telling someone they have lost access when they have merely opened the app on another device
 * would be false. The remedy is different too: `access_lost` is final, while a superseded
 * session is reclaimed by carrying on here. Added as `superseded` and recorded in §15 rather
 * than silently reusing a row that says something else.
 */
export type DegradedState =
  | "connected"
  | "connecting"
  | "offline"
  | "resyncing"
  | "history_gap"
  | "throttled"
  | "send_failed"
  | "access_lost"
  | "superseded"
  | "update_required";

/** How a state is presented, from §13.5's "shown as" column. */
export type Presentation =
  /** A subtle bar that does not take the pane. */
  | "subtle_bar"
  /** A bar that stays until it resolves. */
  | "persistent_bar"
  /** Scoped to one channel, not the whole app. */
  | "channel_indicator"
  /** A divider inside the timeline, with its own action. */
  | "timeline_divider"
  /** On the send control itself. */
  | "send_control"
  /** Inline on the post it belongs to. */
  | "inline_on_post"
  /** Takes the pane — but renders content, never a blank screen. */
  | "replaces_pane"
  /** Blocks the app until acted on. */
  | "blocking";

export interface StateCopy {
  presentation: Presentation;
  /** What the user is told. Never a code, never an exception. */
  title: string;
  /** The longer line, where there is one. */
  detail?: string;
  /** The action offered, where there is one. */
  action?: string;
  /** Whether the composer stays usable. §13.5 is explicit for `offline` and `throttled`. */
  composerEnabled: boolean;
}

/**
 * The copy for each state.
 *
 * Written here rather than in the components so that the §13.5 invariants can be asserted over
 * the whole table at once — a component-by-component check would pass while a tenth state added
 * later quietly renders nothing.
 */
export const STATE_COPY: Record<Exclude<DegradedState, "connected">, StateCopy> = {
  connecting: {
    presentation: "subtle_bar",
    title: "Connecting…",
    composerEnabled: true,
  },
  offline: {
    presentation: "persistent_bar",
    // Says what will happen to what they type, which is the question someone offline has.
    title: "You're offline",
    detail: "Messages you write will be sent when you reconnect.",
    composerEnabled: true,
  },
  resyncing: {
    presentation: "channel_indicator",
    title: "Catching up…",
    composerEnabled: true,
  },
  history_gap: {
    presentation: "timeline_divider",
    title: "Some messages weren't loaded",
    detail: "You were away long enough that part of this conversation is missing here.",
    action: "Load the rest",
    composerEnabled: true,
  },
  throttled: {
    presentation: "send_control",
    title: "Slow mode",
    detail: "You can keep writing; this will send when the timer ends.",
    composerEnabled: true,
  },
  send_failed: {
    presentation: "inline_on_post",
    title: "Not sent",
    action: "Retry or discard",
    composerEnabled: true,
  },
  access_lost: {
    presentation: "replaces_pane",
    title: "You no longer have access here",
    detail: "This may be because your access changed or the channel was removed.",
    composerEnabled: false,
  },
  superseded: {
    presentation: "replaces_pane",
    // Deliberately not phrased as a loss of access: nothing was taken away.
    title: "You opened Hearth somewhere else",
    detail: "This window stopped receiving updates. You can pick up again here.",
    action: "Use Hearth here",
    composerEnabled: false,
  },
  update_required: {
    presentation: "blocking",
    title: "Hearth needs updating",
    detail: "This version can no longer talk to the server.",
    action: "Reload",
    composerEnabled: false,
  },
};
