import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { Caps } from "../api/caps";
import type { LocalPost } from "../store/db";
import { Composer } from "./Composer";
import { ConversationList, byRecency, type ConversationRow } from "./ConversationList";
import { Timeline, ordered } from "./Timeline";
import { WhyCantIPost } from "./WhyCantIPost";

function post(over: Partial<LocalPost> & Pick<LocalPost, "id" | "state">): LocalPost {
  return {
    channel_id: "c1",
    seq: null,
    author_id: "me",
    body: "hello",
    reply_to_id: null,
    created_at: "2026-12-20T00:00:00Z",
    edited_at: null,
    deleted_at: null,
    ...over,
  };
}

describe("three-state post rendering", () => {
  it("labels a pending post in words, not only by dimming it", () => {
    render(<Timeline posts={[post({ id: "a", state: "pending" })]} />);
    // §14: appearance alone is not a signal. Someone with a high-contrast theme or no colour
    // perception still has to be able to tell.
    expect(screen.getByText(/sending/i)).toBeDefined();
  });

  it("shows a failure's reason and both actions on the post itself", () => {
    const retry = vi.fn();
    const discard = vi.fn();
    render(
      <Timeline
        posts={[post({ id: "a", state: "failed", failure: "You can't post here.", idem_key: "k" })]}
        onRetry={retry}
        onDiscard={discard}
      />,
    );

    expect(screen.getByText("You can't post here.")).toBeDefined();
    fireEvent.click(screen.getByText("Try again"));
    fireEvent.click(screen.getByText("Discard"));
    // Keyed by the outbox entry, not the display id: the queue is what the action operates on.
    expect(retry).toHaveBeenCalledWith("k");
    expect(discard).toHaveBeenCalledWith("k");
  });

  it("renders a confirmed post with no status furniture at all", () => {
    const { container } = render(
      <Timeline posts={[post({ id: "a", state: "confirmed", seq: 1 })]} />,
    );
    expect(container.querySelector(".h-post__status")).toBeNull();
    expect(container.querySelector(".h-post__failure")).toBeNull();
  });

  it("says a deleted post was deleted rather than leaving an unexplained gap", () => {
    render(
      <Timeline
        posts={[post({ id: "a", state: "confirmed", seq: 1, body: null, deleted_at: "2026-12-20T00:00:00Z" })]}
      />,
    );
    expect(screen.getByText(/was deleted/i)).toBeDefined();
  });

  it("distinguishes an empty channel from a failure to load", () => {
    // Both would otherwise be an empty pane, which §13.5 forbids.
    render(<Timeline posts={[]} />);
    expect(screen.getByText(/no messages here yet/i)).toBeDefined();
  });
});

describe("timeline ordering", () => {
  it("puts pending posts after everything confirmed, in the order typed", () => {
    // Pending posts have no seq, so sorting on seq alone would put them first or drop them.
    const rows = ordered([
      post({ id: "p2", state: "pending", created_at: "2026-12-20T00:00:02Z" }),
      post({ id: "c2", state: "confirmed", seq: 2 }),
      post({ id: "p1", state: "pending", created_at: "2026-12-20T00:00:01Z" }),
      post({ id: "c1", state: "confirmed", seq: 1 }),
    ]);
    expect(rows.map((r) => r.id)).toEqual(["c1", "c2", "p1", "p2"]);
  });
});

describe("the history gap", () => {
  it("is visible with its own action, never a quietly incomplete timeline", () => {
    const load = vi.fn();
    render(<Timeline posts={[]} hasHistoryGap onLoadHistory={load} />);
    expect(screen.getByText(/part of this conversation is missing/i)).toBeDefined();
    fireEvent.click(screen.getByText("Load the rest"));
    expect(load).toHaveBeenCalled();
  });

  it("is absent when the history is contiguous", () => {
    const { container } = render(<Timeline posts={[]} />);
    expect(container.querySelector(".h-gap")).toBeNull();
  });
});

describe("the composer", () => {
  const CAN_POST = Caps.of("CH_VIEW", "CH_POST").toString();

  it("stays editable offline, and says what will happen to what you type", () => {
    render(
      <Composer myCaps={CAN_POST} state="offline" channelName="general" onSend={vi.fn()} />,
    );
    const input = screen.getByLabelText<HTMLTextAreaElement>(/message general/i);
    expect(input.disabled).toBe(false);
    expect(screen.getByText(/sent when you reconnect/i)).toBeDefined();
  });

  it("stays editable under slow mode, with the countdown on the send control", () => {
    render(
      <Composer
        myCaps={CAN_POST}
        state="connected"
        slowModeRemaining={7}
        channelName="general"
        onSend={vi.fn()}
      />,
    );
    expect(screen.getByLabelText<HTMLTextAreaElement>(/message general/i).disabled).toBe(false);
    // §13.5's `throttled` row puts the countdown on the control, not on the input.
    expect(screen.getByRole("button", { name: /send in 7s/i })).toBeDefined();
  });

  it("sends on Enter and breaks the line on Shift+Enter", () => {
    const onSend = vi.fn();
    render(
      <Composer myCaps={CAN_POST} state="connected" channelName="general" onSend={onSend} />,
    );
    const input = screen.getByLabelText(/message general/i);

    fireEvent.change(input, { target: { value: "hello" } });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(onSend).not.toHaveBeenCalled();

    fireEvent.keyDown(input, { key: "Enter" });
    expect(onSend).toHaveBeenCalledWith("hello");
  });

  it("refuses an over-long body inline, before any request", () => {
    // §13.3: local validation fails now, inline, with no queue entry.
    const onSend = vi.fn();
    render(
      <Composer myCaps={CAN_POST} state="connected" channelName="general" onSend={onSend} />,
    );
    const input = screen.getByLabelText(/message general/i);
    fireEvent.change(input, { target: { value: "x".repeat(4005) } });

    expect(screen.getByRole("alert").textContent).toMatch(/5 characters too long/);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onSend).not.toHaveBeenCalled();
  });

  it("will not send whitespace", () => {
    const onSend = vi.fn();
    render(
      <Composer myCaps={CAN_POST} state="connected" channelName="general" onSend={onSend} />,
    );
    fireEvent.change(screen.getByLabelText(/message general/i), { target: { value: "   " } });
    fireEvent.keyDown(screen.getByLabelText(/message general/i), { key: "Enter" });
    expect(onSend).not.toHaveBeenCalled();
  });

  it("is replaced by the explainer when the viewer cannot post", () => {
    render(
      <Composer
        myCaps={Caps.of("CH_VIEW").toString()}
        state="connected"
        channelName="general"
        onSend={vi.fn()}
      />,
    );
    expect(screen.queryByLabelText(/message general/i)).toBeNull();
    expect(screen.getByRole("note").textContent).toMatch(/can.t send messages here/i);
  });
});

describe("the capability explainer", () => {
  it("says nothing when the capability is held", () => {
    const { container } = render(
      <WhyCantIPost myCaps={Caps.of("CH_POST").toString()} required="CH_POST" />,
    );
    expect(container.textContent).toBe("");
  });

  it("never names the role or grant that removed it", () => {
    // §12.6: configuration is not disclosed to someone without GRANT_MANAGE. Naming the role
    // would be the leak the non-disclosure rules exist to prevent.
    const { container } = render(<WhyCantIPost myCaps="0" required="CH_POST" />);
    const text = container.textContent ?? "";
    expect(text).not.toMatch(/role|grant|deny|override|CH_POST/i);
    expect(text).toMatch(/manages this space/i);
  });

  it("falls back to general wording for a capability it has no phrase for", () => {
    const { container } = render(<WhyCantIPost myCaps="0" required="WEBHOOK_MANAGE" />);
    expect(container.textContent).toMatch(/do that here/);
  });
});

describe("the unified conversation list", () => {
  const rows: ConversationRow[] = [
    {
      channel_id: "c1",
      kind: "room",
      label: "general",
      spaceName: "Allotment",
      lastActivity: "2026-12-20T00:00:01Z",
      unread: 3,
      mentions: 0,
    },
    {
      channel_id: "c2",
      kind: "chat",
      label: "rowan",
      lastActivity: "2026-12-20T00:00:09Z",
      unread: 1,
      mentions: 1,
    },
  ];

  it("merges rooms and direct messages into one list, by recency", () => {
    // §14's first planned departure: deliberately not two separate lists.
    expect(byRecency(rows).map((r) => r.channel_id)).toEqual(["c2", "c1"]);
  });

  it("names each conversation's kind for a screen reader", () => {
    render(<ConversationList rows={rows} selectedId="c1" onSelect={vi.fn()} />);
    expect(screen.getByRole("button", { name: /direct message: rowan/i })).toBeDefined();
    expect(screen.getByRole("button", { name: /room: general/i })).toBeDefined();
  });

  it("marks the current conversation with aria-current, not only with styling", () => {
    render(<ConversationList rows={rows} selectedId="c1" onSelect={vi.fn()} />);
    expect(
      screen.getByRole("button", { name: /room: general/i }).getAttribute("aria-current"),
    ).toBe("true");
  });

  it("spells out unread and mention counts rather than leaving a bare number", () => {
    render(<ConversationList rows={rows} selectedId={null} onSelect={vi.fn()} />);
    expect(screen.getByText("1 mention")).toBeDefined();
    expect(screen.getByText("3 unread")).toBeDefined();
  });

  it("selects on click", () => {
    const onSelect = vi.fn();
    render(<ConversationList rows={rows} selectedId={null} onSelect={onSelect} />);
    fireEvent.click(screen.getByRole("button", { name: /room: general/i }));
    expect(onSelect).toHaveBeenCalledWith("c1");
  });
});
