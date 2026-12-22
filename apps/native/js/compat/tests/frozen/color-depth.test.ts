// Frozen v1.2.0 core/color-depth.test.ts; test-runner and module paths adapted.
import { describe, expect, it } from "bun:test";
import { normalizeColorDepth } from "../../src/legacy/color-depth";

describe("working color depth", () => {
  it("keeps legacy projects at 16-bit and normalizes malformed saved values", () => {
    for (const value of [undefined, null, "32", 12, NaN])
      expect(normalizeColorDepth(value)).toBe(16);
  });
});
