import { expect, test } from "bun:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

test("panel browser bundle mounts with no Node, DOM or Chromium globals", async () => {
  const build = await Bun.build({
    entrypoints: [
      fileURLToPath(new URL("./nodefree-fixture.tsx", import.meta.url)),
    ],
    target: "browser",
    format: "iife",
  });
  expect(build.success).toBe(true);
  const context = vm.createContext({
    structuredClone,
    TextEncoder,
    TextDecoder,
    setTimeout,
    clearTimeout,
    queueMicrotask,
  });
  vm.runInContext(await build.outputs[0].text(), context);
  expect(await context.inspectorResult).toEqual({
    title: "Properties",
    value: 100,
    controls: 1,
  });
  expect(
    vm
      .runInContext(
        "[typeof process, typeof Buffer, typeof window, typeof document]",
        context,
      )
      .join(","),
  ).toBe("undefined,undefined,undefined,undefined");
});
