/**
 * UUIDv7 for idempotency keys.
 *
 * v7 rather than v4 so keys sort by creation time, which is what lets the outbox drain in
 * the order writes were typed (§13.3) without a separate counter. The server's ids are v7 for
 * the same reason (§8.3).
 *
 * `crypto.getRandomValues` is required; there is no `Math.random` fallback. A predictable
 * idempotency key is a correctness problem, not a cosmetic one — two clients could collide and
 * one post would silently adopt the other's response.
 */
export function uuidv7(nowMs: number = Date.now()): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);

  // 48-bit big-endian millisecond timestamp.
  const ts = BigInt(nowMs);
  for (let i = 0; i < 6; i += 1) {
    bytes[i] = Number((ts >> BigInt(8 * (5 - i))) & 0xffn);
  }
  // Version 7 in the high nibble of byte 6, variant 0b10 in the high bits of byte 8.
  bytes[6] = ((bytes[6] ?? 0) & 0x0f) | 0x70;
  bytes[8] = ((bytes[8] ?? 0) & 0x3f) | 0x80;

  const hex = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
  return [
    hex.slice(0, 8),
    hex.slice(8, 12),
    hex.slice(12, 16),
    hex.slice(16, 20),
    hex.slice(20),
  ].join("-");
}
