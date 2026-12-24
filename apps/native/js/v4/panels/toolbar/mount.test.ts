import { describe, expect, test } from "bun:test";
import type { BuiltinEnv } from "../../src/builtin";
import { mount, toolbar } from "./mount";

describe("the shipped native toolbar declaration", () => {
  test("preserves every existing slot, spacer and the Tools-only centering", () => {
    expect(toolbar.map(({ kind }) => kind)).toEqual([
      "builtin:title", "flexibleSpace", "builtin:tools", "builtin:add",
      "flexibleSpace", "builtin:tasks", "space", "builtin:sync", "space", "builtin:agent", "builtin:export",
      "space", "builtin:panelLibrary", "builtin:settings",
    ]);
    expect(toolbar.filter((item) => item.centered ?? item.placement === "center").map(({ id }) => id)).toEqual(["tools"]);
  });

  test("publishes ordered data without rendering a second toolbar", async () => {
    const calls: unknown[][] = [];
    let disposed = false;
    const env = {
      native: (...args: unknown[]) => calls.push(args),
      root: () => ({ dispose: () => { disposed = true; } }),
    } as unknown as BuiltinEnv;
    const mounted = await mount(env);
    expect(calls).toEqual([["toolbar.declare", toolbar]]);
    mounted.dispose();
    expect(disposed).toBe(true);
  });
});
