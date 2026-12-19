import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * WCAG 2.2 AA contrast, computed over the real stylesheet.
 *
 * §14 makes accessibility "a gate, not a polish pass", verified per phase. A comment claiming
 * the palette is accessible is not verification; computing the ratios from the file the
 * browser actually loads is. The pairs below are every foreground/background combination the
 * components use.
 */
const CSS = readFileSync(resolve(process.cwd(), "src/ui/tokens.css"), "utf8");

function block(selector: string): Record<string, string> {
  const start = CSS.indexOf(selector);
  expect(start, `${selector} missing from tokens.css`).toBeGreaterThan(-1);
  const body = CSS.slice(CSS.indexOf("{", start) + 1, CSS.indexOf("}", start));
  const out: Record<string, string> = {};
  for (const m of body.matchAll(/(--[a-z-]+)\s*:\s*(#[0-9a-f]{6})/gi)) {
    if (m[1] !== undefined && m[2] !== undefined) out[m[1]] = m[2];
  }
  return out;
}

/** Relative luminance, per WCAG 2.x. */
function luminance(hex: string): number {
  const channel = (i: number): number => {
    const v = parseInt(hex.slice(1 + i * 2, 3 + i * 2), 16) / 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(0) + 0.7152 * channel(1) + 0.0722 * channel(2);
}

function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}

/** The pairs the components actually render, as [foreground, background, label]. */
const PAIRS: readonly (readonly [string, string, string])[] = [
  ["--h-text", "--h-bg", "body text"],
  ["--h-text", "--h-surface", "text on a surface"],
  ["--h-text", "--h-surface-sunken", "text on a sunken surface"],
  ["--h-text-muted", "--h-bg", "muted text"],
  ["--h-text-muted", "--h-surface", "muted text on a surface"],
  ["--h-text-muted", "--h-surface-sunken", "muted text on a sunken surface"],
  ["--h-accent", "--h-bg", "accent text and links"],
  ["--h-accent", "--h-surface", "accent on a surface"],
  ["--h-accent-text", "--h-accent", "text on an accent button"],
  ["--h-warn", "--h-bg", "the throttled and history-gap states"],
  ["--h-danger", "--h-bg", "the send-failed state"],
  ["--h-ok", "--h-bg", "the connected state"],
  ["--h-warn", "--h-surface", "warning on a surface"],
  ["--h-danger", "--h-surface", "failure on a surface"],
];

describe.each([
  ["light", ":root"],
  ["dark", '[data-theme="dark"]'],
])("%s theme", (_theme, selector) => {
  const tokens = block(selector);

  it("defines every token the components use", () => {
    for (const [fg, bg] of PAIRS) {
      expect(tokens[fg], `${fg} missing`).toBeDefined();
      expect(tokens[bg], `${bg} missing`).toBeDefined();
    }
  });

  it.each(PAIRS)("%s on %s (%s) meets AA 4.5:1", (fg, bg, label) => {
    const value = ratio(tokens[fg] as string, tokens[bg] as string);
    expect(
      value,
      `${label}: ${tokens[fg]} on ${tokens[bg]} is ${value.toFixed(2)}:1, below AA 4.5:1`,
    ).toBeGreaterThanOrEqual(4.5);
  });

  it("keeps a visible focus ring distinguishable from the background", () => {
    // §14 requires visible focus. A 3:1 ratio is the AA threshold for a non-text indicator.
    expect(ratio(tokens["--h-focus"] as string, tokens["--h-bg"] as string)).toBeGreaterThanOrEqual(3);
  });
});

describe("the computation itself", () => {
  it("agrees with WCAG's reference values", () => {
    // Guards the guard: a broken luminance function would pass everything silently.
    expect(ratio("#000000", "#ffffff")).toBeCloseTo(21, 1);
    expect(ratio("#ffffff", "#ffffff")).toBeCloseTo(1, 5);
    // A known-failing mid grey, so the threshold is shown to bite.
    expect(ratio("#777777", "#ffffff")).toBeLessThan(4.5);
  });
});
