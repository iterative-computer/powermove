import { expect, test } from "bun:test";
import { InspectorPanel } from "../view";
import { fixture, numberRow, snapshot } from "./fixture";
import { Probe } from "./probe";
import {
  createToolClient,
  DEFAULT_TOOL_STATE,
  normalizeInspectorSectionSlot,
  type ToolState,
} from "../../../src/builtin";
import { useToolState } from "../../../src/hooks";
import { HostClient, createRoot, type Json, type Transport } from "../../../src";

function compositionSnapshot() {
  const s = snapshot();
  s.target = { kind: "composition", key: "C" };
  s.sections = [
    {
      id: "composition",
      title: "Composition",
      collapsed: false,
      rows: [numberRow("width", "Width")],
    },
  ];
  return s;
}

function toolFixture(initial: ToolState) {
  let current = structuredClone(initial);
  const commands: { command: string; args: Json }[] = [];
  const f = fixture(compositionSnapshot(), async (request) => {
    if (
      request.operation.type === "subscribe" &&
      request.operation.channels?.[0] === "tool"
    ) {
      return {
        ...request,
        revision: request.expectedRevision,
        accepted: true,
        value: structuredClone(current) as unknown as Json,
      };
    }
    if (
      request.operation.type === "query" &&
      request.operation.channels?.[0] === "tool"
    ) {
      return {
        ...request,
        revision: request.expectedRevision,
        accepted: true,
        value: structuredClone(current) as unknown as Json,
      };
    }
    if (
      request.operation.type === "command" &&
      request.operation.command === "tool.setDefaults"
    ) {
      const args = request.operation.args as {
        tool: keyof ToolState["defaults"];
        patch: Record<string, unknown>;
      };
      commands.push({ command: request.operation.command, args: request.operation.args });
      current = {
        ...current,
        ...(args.tool === "shape" && typeof args.patch.variant === "string"
          ? { toolShape: args.patch.variant }
          : {}),
        defaults: {
          ...current.defaults,
          [args.tool]: {
            ...current.defaults[args.tool],
            ...args.patch,
          },
        },
      };
      return {
        ...request,
        revision: request.expectedRevision,
        accepted: true,
        value: structuredClone(current) as unknown as Json,
      };
    }
    return {
      ...request,
      revision: request.expectedRevision,
      accepted: true,
      value: null,
    };
  });
  return {
    ...f,
    commands,
    getTool: () => current,
    setTool: (next: ToolState) => {
      current = structuredClone(next);
      f.session.setToolState(current);
    },
  };
}

test("Text Tool pre-placement settings render and mutate defaults when no layer is selected", async () => {
  const f = toolFixture({ ...DEFAULT_TOOL_STATE, tool: "toolText" });
  const p = new Probe();
  const settle = async () => {
    await f.session.settled();
    await new Promise((r) => setTimeout(r, 0));
    await p.flush();
  };
  await f.session.start();
  await f.session.startToolSubscription();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.accepted).toBe(true);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
    expect(p.node("section:tool-defaults").props.label).toBe("Text Tool");
    expect(p.node("value:tool.text.font")).toBeDefined();
    expect(p.node("value:tool.text.weight").props.value).toBe(600);
    expect(p.node("value:tool.text.size").props.value).toBe(128);
    expect(p.node("value:tool.text.color").props.value).toBe("#F2F2F2");
    expect(p.node("value:tool.text.italic").props.value).toBe(false);
    expect(p.node("value:tool.text.tracking").props.value).toBe(-2);
    expect(p.node("value:tool.text.leading").props.value).toBe(1.1);

    await p.drive("value:tool.text.size", "change", { value: 96 });
    await settle();
    await p.drive("value:tool.text.italic", "change", { value: true });
    await settle();
    await p.drive(p.named("Align Center").id, "click");
    await settle();
    await p.drive("value:tool.text.font", "click");
    await settle();

    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "text", patch: { size: 96 } },
    });
    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "text", patch: { italic: true } },
    });
    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "text", patch: { align: "center" } },
    });
    expect(f.native[0]).toMatchObject({
      type: "font-menu",
      row: "tool.text.font",
      current: "SF Pro Display",
    });
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("Shape Tool and Pen Tool pre-placement settings render and mutate defaults, hidden when layer selected", async () => {
  const f = toolFixture({ ...DEFAULT_TOOL_STATE, tool: "shape" });
  const p = new Probe();
  const settle = async () => {
    await f.session.settled();
    await new Promise((r) => setTimeout(r, 0));
    await p.flush();
  };
  await f.session.start();
  await f.session.startToolSubscription();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
    expect(p.node("section:tool-defaults").props.label).toBe("Shape Tool");
    await p.drive("value:tool.shape.variant", "change", { value: "star" });
    await settle();
    await p.drive("value:tool.shape.sides", "change", { value: 7 });
    await settle();
    await p.drive("value:tool.shape.strokeWidth", "change", { value: 3 });
    await settle();

    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "shape", patch: { variant: "star" } },
    });
    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "shape", patch: { sides: 7 } },
    });

    f.setTool({ ...f.getTool(), tool: "toolPen" });
    await settle();
    expect(p.node("section:tool-defaults").props.label).toBe("Pen Tool");
    await p.drive("value:tool.pen.closed", "change", { value: true });
    await settle();
    await p.drive("value:tool.pen.strokeWidth", "change", { value: 8 });
    await settle();
    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "pen", patch: { closed: true } },
    });
    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "pen", patch: { strokeWidth: 8 } },
    });

    // When a layer is selected, pre-placement tool defaults hide.
    f.model.value = snapshot();
    f.publish();
    await f.session.settled();
    await p.flush();
    expect(() => p.node("section:tool-defaults")).toThrow();
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("inline inspector.section:* slots render cleanly inside Properties content", async () => {
  const s = compositionSnapshot();
  s.sectionSlots = [
    {
      slot: "inspector.section:top",
      id: "top-ext",
      owner: "ext.top",
      title: "Top Extension",
      text: "Top note",
    },
    {
      slot: "inspector.section:composition",
      id: "comp-ext",
      title: "Comp Addon",
      text: "After composition",
    },
    {
      slot: "inspector.section:custom-ai",
      id: "ai-ext",
      title: "AI Presets",
      text: "Custom bottom slot",
    },
  ];
  const f = fixture(s);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.accepted).toBe(true);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
    const content = p.node("inspector:content");
    const slotIds = content.children
      .map((id) => p.result.nodes[id]?.props.id)
      .filter(Boolean);
    expect(slotIds).toEqual([
      "slot:inspector.section:top:top-ext",
      "section:composition",
      "slot:inspector.section:composition:comp-ext",
      "slot:inspector.section:custom-ai:ai-ext",
    ]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("v4 SDK tools.getState, tools.setDefaults, slots.inspectorSection, and useToolState work", async () => {
  expect(normalizeInspectorSectionSlot("top")).toBe("inspector.section:top");
  expect(normalizeInspectorSectionSlot("inspector.section:custom")).toBe(
    "inspector.section:custom",
  );

  let state: ToolState = structuredClone(DEFAULT_TOOL_STATE);
  const host = new HostClient(
    { realm: "sdk-test", generation: 1, project: "synthetic" },
    async (request) => {
      if (
        (request.operation.type === "query" ||
          request.operation.type === "subscribe") &&
        request.operation.channels?.[0] === "tool"
      ) {
        return {
          ...request,
          revision: request.expectedRevision,
          accepted: true,
          value: structuredClone(state) as unknown as Json,
        };
      }
      if (
        request.operation.type === "command" &&
        request.operation.command === "tool.setDefaults"
      ) {
        const args = request.operation.args as {
          tool: "text" | "shape" | "pen";
          patch: Record<string, unknown>;
        };
        state = {
          ...state,
          defaults: {
            ...state.defaults,
            [args.tool]: { ...state.defaults[args.tool], ...args.patch },
          },
        };
        return {
          ...request,
          revision: request.expectedRevision,
          accepted: true,
          value: structuredClone(state) as unknown as Json,
        };
      }
      return {
        ...request,
        revision: request.expectedRevision,
        accepted: true,
        value: null,
      };
    },
  );

  const sdk = createToolClient(host);
  const initial = await sdk.getState();
  expect(initial.tool).toBe("select");
  const updated = await sdk.setDefaults("pen", { strokeWidth: 10, closed: true });
  expect(updated.defaults.pen.strokeWidth).toBe(10);
  expect(updated.defaults.pen.closed).toBe(true);

  let observed: ReturnType<typeof useToolState> | undefined;
  const transport: Transport = async (c) => ({
    accepted: true,
    revision: c.baseRevision + 1,
  });
  const root = createRoot(transport);
  function ProbeHook() {
    observed = useToolState(host);
    return <text>{observed.defaults.pen.stroke}</text>;
  }
  await root.render(<ProbeHook />);
  await new Promise((r) => setTimeout(r, 25));
  await root.flush();
  expect(observed?.defaults.pen.strokeWidth).toBe(10);
  await observed?.setDefaults("text", { size: 72 });
  await root.flush();
  expect(observed?.defaults.text.size).toBe(72);
  await root.dispose();
  host.retire();
});
