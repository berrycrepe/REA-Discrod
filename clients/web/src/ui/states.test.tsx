import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { STATE_COPY, type DegradedState } from "../gate/states";
import { StateBanner } from "./StateBanner";

const ALL = Object.keys(STATE_COPY) as Exclude<DegradedState, "connected">[];

/**
 * Phase 9's done-criterion: "every state in §13.5 is reachable in a demo script". Rendering
 * each one and asserting its invariants is stronger than a demo script, and it keeps holding
 * once nobody is running the demo.
 */
describe("every degraded state", () => {
  it("covers §13.5's table plus the superseded state the ladder needs", () => {
    // Nine, not eight: §13.2 names three terminal closes and §13.5's table supplies copy for
    // only two of them. See the note in `gate/states.ts`.
    expect(ALL).toHaveLength(9);
    expect(ALL).toContain("superseded");
  });

  it.each(ALL)("%s renders words rather than nothing", (state) => {
    const { container } = render(<StateBanner state={state} />);
    // "Never a blank pane."
    expect(container.textContent?.trim().length ?? 0).toBeGreaterThan(0);
    expect(screen.getByText(STATE_COPY[state].title)).toBeDefined();
  });

  it.each(ALL)("%s never shows a raw error or close code", (state) => {
    const { container } = render(<StateBanner state={state} />);
    const text = container.textContent ?? "";
    // "Never a raw error code." 4400-4503, HTTP statuses, and snake_case machine strings.
    expect(text).not.toMatch(/\b4[0-9]{3}\b/);
    expect(text).not.toMatch(/\b(4|5)[0-9]{2}\b/);
    expect(text).not.toMatch(/[a-z]+_[a-z]+/);
    expect(text.toLowerCase()).not.toContain("error");
    expect(text.toLowerCase()).not.toContain("exception");
  });

  it.each(ALL)("%s is announced to a screen reader", (state) => {
    // §14: screen-reader labels on every control, and a state change the user cannot see
    // must still be heard.
    const { container } = render(<StateBanner state={state} />);
    const region = container.querySelector("[role=status], [role=alert]");
    expect(region, `${state} has no live region`).not.toBeNull();
    expect(region?.getAttribute("aria-live")).toMatch(/polite|assertive/);
  });

  it.each(ALL)("%s does not rely on colour alone", (state) => {
    // §14 forbids meaning carried by colour alone, so each state carries a glyph as well as
    // its own distinct words.
    const { container } = render(<StateBanner state={state} />);
    const glyph = container.querySelector(".h-state__glyph");
    expect(glyph?.textContent?.length ?? 0).toBeGreaterThan(0);
    expect(glyph?.getAttribute("aria-hidden")).toBe("true");
  });

  it("gives every state its own copy, with no two reading alike", () => {
    // A state quietly reusing another's words would pass every test above while telling the
    // user something untrue — `superseded` reading as `access_lost` was exactly that risk.
    const titles = ALL.map((s) => STATE_COPY[s].title);
    expect(new Set(titles).size).toBe(titles.length);
  });
});

describe("the states that promise the composer stays usable", () => {
  it("offline and throttled keep it enabled, per §13.5", () => {
    expect(STATE_COPY.offline.composerEnabled).toBe(true);
    expect(STATE_COPY.throttled.composerEnabled).toBe(true);
  });

  it("the terminal states do not", () => {
    for (const state of ["access_lost", "superseded", "update_required"] as const) {
      expect(STATE_COPY[state].composerEnabled, state).toBe(false);
    }
  });
});

describe("the attempt count", () => {
  it("stays hidden for the first two tries and appears on the third", () => {
    // §13.5: "attempt count after 3 tries". Showing it immediately would make an ordinary
    // reconnect look like a fault.
    expect(render(<StateBanner state="connecting" attempt={2} />).container.textContent).not.toMatch(
      /attempt/i,
    );
    expect(render(<StateBanner state="connecting" attempt={3} />).container.textContent).toMatch(
      /Attempt 3/,
    );
  });
});
