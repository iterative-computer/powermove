import { expect, test } from "bun:test";
import { fileURLToPath } from "node:url";
import {
  HostClient,
  type HostAck,
  type HostRequest,
  type Json,
  type Commit,
} from "../../../src";
import { EffectsController } from "../controller";
import { mountEffectControls } from "../extension";
import { selected } from "./fixtures";
import { platform, fixture, wire } from "./helpers";
import type { Intent } from "../contract";

function transport(value = selected()) {
  const requests: HostRequest[] = [];
  const client = new HostClient(
    { realm: "effects", generation: 1, project: "P" },
    async (r) => {
      requests.push(r);
      return {
        ...r,
        accepted: true,
        revision: value.revision,
        value: value as unknown as Json,
      };
    },
  );
  return { requests, client };
}
test("parameter bindings are acknowledged before publishing the first editable view and retired on disposal", async () => {
  const f = await fixture(selected());
  expect(f.requests).toEqual([
    {
      type: "subscribe",
      subscription: "effects",
      query: "evaluated",
      channels: ["panel:layer-effects"],
    },
    {
      type: "binding.register",
      handle: "radius",
      channels: ['{"layer":"a","path":"f1.radius"}'],
    },
  ]);
  await f.controller.dispose();
  expect(f.requests.slice(-2)).toEqual([
    { type: "unsubscribe", subscription: "effects" },
    { type: "binding.dispose", handle: "radius" },
  ]);
  await expect(f.controller.drive({ type: "clear" })).rejects.toThrow(
    "disposed",
  );
  await f.root.dispose();
});
test("registration failure never publishes an editable field with an unregistered binding", async () => {
  const p = selected(),
    kit = platform();
  const host = new HostClient(
    { realm: "effects", generation: 1, project: "P" },
    async (r) => ({
      ...r,
      revision: 0,
      accepted: r.operation.type !== "binding.register",
      error: "binding refused",
      value: p as unknown as Json,
    }),
  );
  const c = new EffectsController(host, kit.api, "effects");
  await c.start();
  expect(c.snapshot().target).toBe("NoProject");
  expect(kit.errors).toHaveLength(1);
  await c.dispose();
});
test("missing model ack projection is an error and cannot erase the accepted panel", async () => {
  const p = selected(),
    kit = platform();
  const host = new HostClient(
    { realm: "effects", generation: 1, project: "P" },
    async (r) => ({
      ...r,
      revision: 0,
      accepted: true,
      ...(r.operation.type !== "command"
        ? { value: p as unknown as Json }
        : {}),
    }),
  );
  const c = new EffectsController(host, kit.api, "effects");
  await c.start();
  await expect(c.drive({ type: "remove", id: "f1" })).rejects.toThrow(
    "Missing acknowledged model projection",
  );
  expect(c.snapshot()).toEqual(p);
  expect(kit.announcements).toEqual([]);
  await c.dispose();
});
test("queued intent is copied at submission and is fenced on a target change", async () => {
  const p = selected(),
    kit = platform();
  const operations: any[] = [];
  let finish!: (ack: HostAck) => void;
  let pending!: HostRequest;
  const host = new HostClient(
    { realm: "effects", generation: 1, project: "P" },
    async (r) => {
      operations.push(r.operation);
      if (r.operation.type === "command") {
        pending = r;
        return new Promise<HostAck>((resolve) => {
          finish = resolve;
        });
      }
      return { ...r, accepted: true, revision: 0, value: p as unknown as Json };
    },
  );
  const c = new EffectsController(host, kit.api, "effects");
  await c.start();
  const intent: Intent = { type: "remove", id: "f1" };
  const job = c.drive(intent);
  intent.id = "f2";
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
  expect(operations.at(-1)).toMatchObject({
    args: { documentId: p.documentId, intent: { type: "remove", id: "f1" } },
  });
  finish({
    ...pending,
    accepted: true,
    revision: 0,
    value: p as unknown as Json,
  });
  await job;
  await c.dispose();
});
test("menu results never retarget after a layer change", async () => {
  const p = selected(),
    { client } = transport(p),
    kit = platform();
  let choose!: (definition: string) => void;
  kit.api.effectMenu = () =>
    new Promise((resolve) => {
      choose = resolve;
    });
  const c = new EffectsController(client, kit.api, "effects");
  await c.start();
  const opening = c.add();
  const changed = { ...p, layer: "b", documentId: 2 };
  client.publish({
    ...client.identity,
    version: 1,
    subscription: "effects",
    revision: 0,
    sequence: 1,
    value: changed as unknown as Json,
  });
  await c.settled();
  choose("glow");
  await opening;
  expect(c.snapshot().layer).toBe("b");
  expect(kit.announcements).toEqual([]);
  await c.dispose();
});
test("v4 extension mounts and disposes an acknowledged surface with the standard lifecycle", async () => {
  const { client, requests } = transport(),
    kit = platform();
  const commits: Commit[] = [];
  const panel = await mountEffectControls({
    host: client,
    platform: kit.api,
    subscriptionId: "mount-1",
    rowHeight: 24,
    transport: async (commit) => {
      commits.push(commit);
      return { accepted: true, revision: commit.baseRevision + 1 };
    },
  });
  expect(
    panel.root.inspect().nodes.some((n) => n.props.id === "layer-effects"),
  ).toBe(true);
  expect(wire(commits).diagnostics).toEqual([]);
  await panel.dispose();
  expect(requests.some((r) => r.operation.type === "unsubscribe")).toBe(true);
});
test("production panel browser bundle carries no Node or DOM runtime imports", async () => {
  const result = await Bun.build({
    entrypoints: [fileURLToPath(new URL("../index.ts", import.meta.url))],
    target: "browser",
    minify: true,
  });
  expect(result.success).toBe(true);
  const source = await result.outputs[0].text();
  for (const symbol of [
    "node:",
    'require("fs")',
    "window.",
    "document.",
    "process.env",
    "Buffer.from",
  ])
    expect(source).not.toContain(symbol);
});

test("a queued action cannot follow an acknowledgement onto a different target", async () => {
  const p = selected(),
    kit = platform();
  const requests: HostRequest[] = [];
  let finish!: (ack: HostAck) => void;
  let pending!: HostRequest;
  const host = new HostClient(
    { realm: "effects", generation: 1, project: "P" },
    async (r) => {
      requests.push(r);
      if (r.operation.type === "command") {
        pending = r;
        return new Promise<HostAck>((resolve) => {
          finish = resolve;
        });
      }
      return { ...r, accepted: true, revision: 0, value: p as unknown as Json };
    },
  );
  const c = new EffectsController(host, kit.api, "effects");
  await c.start();
  const first = c.drive({ type: "clear" });
  const second = c.drive({ type: "remove", id: "f1" });
  // Attach rejection handling before releasing the first acknowledgement.
  const refused = second.then(
    () => undefined,
    (error) => error,
  );
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
  finish({
    ...pending,
    accepted: true,
    revision: 0,
    value: { ...p, layer: "b" } as unknown as Json,
  });
  await first;
  expect((await refused)?.message).toBe("Effect target changed");
  expect(requests.filter((r) => r.operation.type === "command")).toHaveLength(
    1,
  );
  await c.dispose();
});

test("parity Duplicate Effect menu dispatches the selected effect", async () => {
  const f = await fixture(selected());
  f.kit.api.contextMenu = async (items) => {
    expect(items.find((item) => item.id === "duplicate")?.label).toBe(
      "Duplicate Effect",
    );
    return "duplicate";
  };
  await f.controller.menu("f1");
  expect(f.requests).toContainEqual(
    expect.objectContaining({
      command: "panel.effect-controls",
      args: expect.objectContaining({
        intent: { type: "duplicate", id: "f1" },
      }),
    }),
  );
  await f.controller.dispose();
});
test("a point's pad writes X and Y as one binding, and a gradient's bar its midpoint", async () => {
  const param = (key: string, value: number | string, extra = {}) => ({
    id: `{"layer":"a","path":"f1.${key}"}`,
    effect: "f1",
    key,
    label: key,
    binding: key,
    value,
    control:
      typeof value === "number" ? ("number" as const) : ("color" as const),
    animated: false,
    keyAtPlayhead: false,
    mixed: false,
    readonly: false,
    ...extra,
  });
  const p = selected();
  p.count = 4;
  p.range = [0, 4];
  p.rows = [
    p.rows[0],
    {
      kind: "point",
      id: "point:f1:centerX",
      effect: "f1",
      group: "point",
      label: "Center",
      parameters: [
        param("centerX", 10, { min: -100, max: 100 }),
        param("centerY", -20, { min: -100, max: 100 }),
      ],
      effectLabel: "Glow",
      enabled: true,
    },
    {
      kind: "ramp",
      id: "ramp:f1",
      effect: "f1",
      group: "ramp",
      label: "Gradient",
      parameters: [
        param("startColor", "#000000"),
        param("endColor", "#ffffff"),
        param("midpoint", 40, { min: 1, max: 99 }),
      ],
      effectLabel: "Glow",
      enabled: true,
    },
    p.rows[2],
  ];
  const f = await fixture(p);
  const registered = (
    f.requests as { type: string; handle?: string; channels?: string[] }[]
  )
    .filter((r) => r.type === "binding.register")
    .map((r) => [r.handle, r.channels?.length]);
  expect(registered).toContainEqual(["centerX+centerY", 2]);
  expect(registered).toContainEqual(["midpoint", 1]);
  const { EffectControls } = await import("../panel");
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const all = [...f.root.host.nodes.values()].map((n) => n.props);
  const pad = all.find((n) => n["data-pm-component"] === "point-pad")!;
  expect(pad.binding).toBe("centerX+centerY");
  expect(pad.value).toEqual([10, -20]);
  const bar = all.find((n) => n["data-pm-component"] === "gradient-bar")!;
  expect(bar.binding).toBe("midpoint");
  expect(bar.value).toBe(40);
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} embedded />,
  );
  const pointRow = [...f.root.host.nodes.values()].find(
    (n) =>
      n.props["data-pm-component"] === "inspector-row" &&
      n.props.label === "Center",
  );
  expect(pointRow?.props.style).toMatchObject({ height: null, flexShrink: 0 });
  for (const axis of ["centerX", "centerY"]) {
    const field = [...f.root.host.nodes.values()].find(
      (n) =>
        n.props["data-pm-component"] === "number-field" && n.props.label === axis,
    );
    // Each axis is a well that fills its half of the row, named by its letter.
    expect(field?.props.metadata).toMatchObject({
      prefix: { text: axis.slice(-1) },
    });
  }
  await f.root.dispose();
  await f.controller.dispose();
});
test("a ramp's stops are edited one by one, and as a whole", async () => {
  const param = (key: string, value: Json, extra = {}) => ({
    id: `{"layer":"a","path":"f1.${key}"}`,
    effect: "f1",
    key,
    label: key,
    binding: key,
    value,
    control: "opaque" as const,
    animated: false,
    keyAtPlayhead: false,
    mixed: false,
    readonly: false,
    ...extra,
  });
  const stops = [
    { position: 0.5, color: [1, 0, 0, 1] },
    { position: 0, color: [0, 0, 0, 0.5] },
    { position: 1, color: [1, 1, 1, 1] },
  ];
  const p = selected();
  p.rows = [
    p.rows[0],
    {
      kind: "stops",
      id: "stops:f1:stops",
      effect: "f1",
      group: "stops",
      label: "Colors",
      parameters: [param("stops", stops), param("blend", 3)],
      presets: ["Sunset"],
      effectLabel: "Gradient Ramp",
      enabled: true,
    },
    p.rows[2],
  ];
  const f = await fixture(p);
  const registered = (f.requests as { type: string; handle?: string }[])
    .filter((r) => r.type === "binding.register")
    .map((r) => r.handle);
  for (const handle of ["stops", "stops#stop:0:color", "stops#stop:2:position"])
    expect(registered).toContain(handle);
  const { EffectControls } = await import("../panel");
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const nodes = () => [...f.root.host.nodes.values()].map((n) => n.props);
  const editor = nodes().find((n) => n["data-pm-component"] === "ramp-editor")!;
  expect(editor.binding).toBe("stops");
  expect(editor.value).toEqual(stops);
  expect(editor.metadata.pmKit).toMatchObject({ blend: 3, picked: 0 });
  // The first stop made stands second along the ramp.
  expect(nodes().some((n) => n.label === "Color 2 of 3")).toBe(true);
  const well = nodes().find((n) => n["data-pm-component"] === "colour-well")!;
  expect([well.binding, well.value]).toEqual(["stops#stop:0:color", "#FF0000"]);
  await f.controller.drive({
    type: "stops",
    id: param("stops", null).id,
    action: "remove",
    index: 0,
  });
  // A ramp of one stop is no ramp: the panel keeps what it had.
  const { projection } = await import("../contract");
  const broken = structuredClone(p) as any;
  broken.rows[1].parameters[0].value = stops.slice(0, 1);
  expect(() => projection(broken)).toThrow("Invalid summary row");
  await f.root.dispose();
});
