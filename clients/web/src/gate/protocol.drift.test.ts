import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { CLOSE, OP } from "./protocol";

/**
 * The second hand-maintained mirror in this client, guarded the same way as the capability
 * bitset. A wrong op number is worse than a missing one: §10.3 puts the op on the wire as a
 * bare integer, so a mismatch misroutes frames instead of failing.
 */
describe("the gateway protocol mirror", () => {
  const source = readFileSync(
    resolve(process.cwd(), "../../crates/hearth-proto/src/gate.rs"),
    "utf8",
  );

  const parse = (re: RegExp): Map<string, number> => {
    const out = new Map<string, number>();
    for (const line of source.split("\n")) {
      const m = re.exec(line);
      if (m?.[1] !== undefined && m[2] !== undefined) out.set(m[1], Number(m[2]));
    }
    return out;
  };

  // `Hello = 0,` → HELLO. Rust uses PascalCase for variants and this file uses SCREAMING_CASE.
  const pascalToScreaming = (name: string): string =>
    name.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toUpperCase();

  it("found both Rust enums, so the assertions below are not vacuous", () => {
    expect(parse(/^\s{4}([A-Z][A-Za-z]*)\s*=\s*(\d{1,2}),\s*$/).size).toBeGreaterThan(10);
    expect(parse(/^\s{4}([A-Z][A-Za-z]*)\s*=\s*(4\d{3}),\s*$/).size).toBeGreaterThan(5);
  });

  it("numbers every op exactly as the server does", () => {
    const rust = new Map(
      [...parse(/^\s{4}([A-Z][A-Za-z]*)\s*=\s*(\d{1,2}),\s*$/)].map(([k, v]) => [
        pascalToScreaming(k),
        v,
      ]),
    );
    expect(Object.fromEntries(rust)).toEqual(OP);
  });

  it("numbers every close code exactly as the server does", () => {
    const rust = new Map(
      [...parse(/^\s{4}([A-Z][A-Za-z]*)\s*=\s*(4\d{3}),\s*$/)].map(([k, v]) => [
        pascalToScreaming(k),
        v,
      ]),
    );
    expect(Object.fromEntries(rust)).toEqual(CLOSE);
  });
});
