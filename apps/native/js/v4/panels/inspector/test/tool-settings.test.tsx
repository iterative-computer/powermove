import { expect, test } from "bun:test";
import { InspectorPanel } from "../view";
import { fixture, numberRow, snapshot } from "./fixture";
import { Probe } from "./probe";
import { read } from "../../../test/reader";
import {
  createToolClient,
  DEFAULT_TOOL_STATE as BEFORE_THE_HOST,
  normalizeInspectorSectionSlot,
  type ToolState,
} from "../../../src/builtin";
import { useToolState } from "../../../src/hooks";
import {
  HostClient,
  createRoot,
  type Json,
  type Transport,
} from "../../../src";

/** As the host gives it: new text's font is the Mac's to say. */
const DEFAULT_TOOL_STATE: ToolState = {
  ...BEFORE_THE_HOST,
  defaults: {
    ...BEFORE_THE_HOST.defaults,
    text: { ...BEFORE_THE_HOST.defaults.text, font: "Helvetica" },
  },
};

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
      commands.push({
        command: request.operation.command,
        args: request.operation.args,
      });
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

type Press = [id: string, value: Json, patch: Json];
test.each<[ToolState["tool"], "text" | "shape" | "pen", string[], Press[]]>([
  [
    "toolText",
    "text",
    [
      'DisclosureTriangle "Text Tool" open',
      'Button "Font"',
      '"Helvetica"',
      'ComboBox "Weight" = "Semi Bold": Thin | Extra Light | Light | Regular | Medium | Semi Bold | Bold | Extra Bold | Black',
      'NumberInput "Size" = "128 pixels"',
      'NumberInput "Leading" = "1.1"',
      'NumberInput "Tracking" = "-2 pixels"',
      'RadioGroup "Alignment"',
      'RadioButton "Align Left" on',
      'RadioButton "Align Center" off',
      'RadioButton "Align Right" off',
      'CheckBox "Italic" off',
      'DisclosureTriangle "Fill" open',
      'ColorWell "Color" = "#F2F2F2"',
      'TextInput "Color Hex" = "#F2F2F2"',
      'NumberInput "Color Opacity" = "100 percent"',
    ],
    [
      ["weight", 400, { weight: 400 }],
      ["size", 96, { size: 96 }],
      ["color", "#FF0000", { color: "#FF0000" }],
      ["italic", true, { italic: true }],
      ["tracking", 4, { tracking: 4 }],
      ["leading", 1.5, { leading: 1.5 }],
    ],
  ],
  [
    "shape",
    "shape",
    [
      'DisclosureTriangle "Shape Tool" open',
      'ComboBox "Variant" = "Rectangle": Rectangle | Rounded Rectangle | Ellipse | Polygon | Star',
      'NumberInput "Corner Radius" = "12 pixels"',
      'NumberInput "Sides" = "5"',
      'DisclosureTriangle "Fill" open',
      'ColorWell "Fill" = "#4F8EF7"',
      'TextInput "Fill Hex" = "#4F8EF7"',
      'NumberInput "Fill Opacity" = "100 percent"',
      'DisclosureTriangle "Stroke" open',
      'ColorWell "Stroke" = "#FFFFFF"',
      'TextInput "Stroke Hex" = "#FFFFFF"',
      'NumberInput "Stroke Opacity" = "100 percent"',
      'NumberInput "Stroke Width" = "0 pixels"',
    ],
    [
      ["variant", "star", { variant: "star" }],
      ["fill", "#FF0000", { fill: "#FF0000" }],
      ["stroke", "#00FF00", { stroke: "#00FF00" }],
      ["strokeWidth", 3, { strokeWidth: 3 }],
      ["cornerRadius", 20, { cornerRadius: 20 }],
      ["sides", 7, { sides: 7 }],
    ],
  ],
  [
    "toolPen",
    "pen",
    [
      'DisclosureTriangle "Pen Tool" open',
      'CheckBox "Closed" off',
      'DisclosureTriangle "Fill" open',
      'ColorWell "Fill" = "none"',
      'TextInput "Fill Hex" = "none"',
      'DisclosureTriangle "Stroke" open',
      'ColorWell "Stroke" = "#F2F2F2"',
      'TextInput "Stroke Hex" = "#F2F2F2"',
      'NumberInput "Stroke Opacity" = "100 percent"',
      'NumberInput "Stroke Width" = "4 pixels"',
    ],
    [
      ["stroke", "#FF0000", { stroke: "#FF0000" }],
      ["strokeWidth", 8, { strokeWidth: 8 }],
      ["fill", "#00FF00", { fill: "#00FF00" }],
      ["closed", true, { closed: true }],
    ],
  ],
])(
  "%s: its settings before anything is drawn, and what each one changes",
  async (tool, name, settings, presses) => {
    const f = toolFixture({ ...DEFAULT_TOOL_STATE, tool });
    const p = new Probe();
    await f.session.start();
    await f.session.startToolSubscription();
    try {
      await p.render(<InspectorPanel session={f.session} />);
      const { lines } = read(p.commits);
      const at = lines.indexOf(settings[0]!);
      expect(lines.slice(at, at + settings.length)).toEqual(settings);
      expect(lines[at + settings.length]).toContain('"Composition"');
      for (const [id, value] of presses) {
        await p.drive(`value:tool.${name}.${id}`, "change", { value });
        await f.session.settled();
        await p.flush();
      }
      expect(f.commands).toEqual(
        presses.map(([, , patch]) => ({
          command: "tool.setDefaults",
          args: { tool: name, patch },
        })),
      );
    } finally {
      await p.dispose();
      await f.session.dispose();
    }
  },
);

test("the Text Tool's alignment and font buttons", async () => {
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
    await p.drive(p.named("Align Center").id, "click");
    await settle();
    await p.drive("value:tool.text.font", "click");
    await settle();

    expect(f.commands).toContainEqual({
      command: "tool.setDefaults",
      args: { tool: "text", patch: { align: "center" } },
    });
    expect(f.native[0]).toMatchObject({
      type: "font-menu",
      row: "tool.text.font",
      current: "Helvetica",
    });
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("picking another tool shows its settings, and selecting a layer hides them", async () => {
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
    expect(p.node("section:tool-defaults").props.label).toBe("Shape Tool");
    f.setTool({ ...f.getTool(), tool: "toolPen" });
    await settle();
    expect(p.node("section:tool-defaults").props.label).toBe("Pen Tool");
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
  const updated = await sdk.setDefaults("pen", {
    strokeWidth: 10,
    closed: true,
  });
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
