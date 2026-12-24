import { expect, test } from "bun:test";
import { keepingOpacity, split, withOpacity } from "../colour";

test("a colour and its opacity change apart", () => {
  expect(split("#ff6b1a80")).toEqual({ hex: "#FF6B1A", opacity: 50 });
  expect(withOpacity("#FF6B1A", 50)).toBe("#FF6B1A80");
  expect(withOpacity("#FF6B1A80", 100)).toBe("#FF6B1A");
  expect(keepingOpacity("34C759", "#FF6B1A80")).toBe("#34C75980");
  expect(keepingOpacity("#34C759FF", "#FF6B1A80")).toBe("#34C759FF");
  for (let percent = 0; percent <= 100; percent++)
    expect(split(withOpacity("#000000", percent))?.opacity).toBe(percent);
});

test("what is no colour keeps what it says", () => {
  expect(split("none")).toBeUndefined();
  expect(withOpacity("none", 50)).toBe("none");
  expect(keepingOpacity("none", "#FF6B1A80")).toBe("none");
  expect(keepingOpacity("#FF6B1A", "none")).toBe("#FF6B1A");
});
