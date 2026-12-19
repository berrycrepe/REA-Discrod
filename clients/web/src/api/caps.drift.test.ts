import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { CAPS } from "./caps";

/**
 * Guards the one hand-maintained copy of a Rust source of truth in this client.
 *
 * §16 Q6 chose TypeScript knowing that the capability bitset would have to be mirrored. This
 * is what makes that affordable: the mirror cannot drift silently in either direction. A
 * capability added on the server and not here would disable a control that should work; one
 * removed and not here would enable a control that does not.
 */
describe("the capability mirror", () => {
  // Resolved from the vitest root (`clients/web`) rather than from `import.meta.url`, which
  // vitest rewrites to a non-file scheme.
  const capsRs = resolve(process.cwd(), "../../crates/hearth-domain/src/caps.rs");
  const source = readFileSync(capsRs, "utf8");

  // Matches the enum body's `NAME = n,` lines and nothing else: the file also contains
  // composite constants like BASE_DEFAULT, which are unions rather than bit positions.
  const rustBits = new Map<string, bigint>();
  for (const line of source.split("\n")) {
    const m = /^\s{4}([A-Z][A-Z_0-9]*)\s*=\s*(\d+),\s*$/.exec(line);
    if (m?.[1] !== undefined && m[2] !== undefined) rustBits.set(m[1], BigInt(m[2]));
  }

  it("found the Rust enum at all", () => {
    // Guards the guard. A moved file or a changed format would otherwise make every
    // assertion below vacuously true.
    expect(rustBits.size).toBeGreaterThan(20);
    expect(rustBits.get("SPACE_ADMIN")).toBe(0n);
    expect(rustBits.get("CH_VIEW")).toBe(16n);
  });

  it("assigns every capability the same bit as the server", () => {
    expect(Object.fromEntries([...rustBits].map(([k, v]) => [k, v.toString()]))).toEqual(
      Object.fromEntries(Object.entries(CAPS).map(([k, v]) => [k, v.toString()])),
    );
  });

  it("reserves nothing above bit 47", () => {
    // §8.5 caps the set at 48 bits, with 48-62 reserved and 63 never used.
    for (const [name, bit] of Object.entries(CAPS)) {
      expect(bit, `${name} is outside the 48-bit set`).toBeLessThan(48n);
    }
  });
});
