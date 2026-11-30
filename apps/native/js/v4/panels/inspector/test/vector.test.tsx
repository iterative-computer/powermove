import { expect, test } from "bun:test";
import type { Row } from "../contracts";
import { InspectorPanel } from "../view";
import { binding, fixture, snapshot } from "./fixture";
import { Probe } from "./probe";

const position: Row = {
  id: "vector-point.position",
  label: "Position",
  pointPosition: true,
  keyTrailing: true,
  animation: "static",
  control: {
    kind: "number",
    axes: [
      {
        axis: "X",
        binding: binding("point-x"),
        value: 22,
        unit: "px",
        step: 1,
        mixed: true,
      },
      {
        axis: "Y",
        binding: binding("point-y"),
        value: 40,
        unit: "px",
        step: 1,
      },
    ],
  },
};
const fields = {
  fade: {
    id: "sa.r.fade",
    label: "Fade",
    animation: "static",
    control: {
      kind: "number",
      axes: [
        { binding: binding("fade-start"), value: 100, unit: "%", step: 1 },
        { binding: binding("fade-end"), value: 15, unit: "%", step: 1 },
      ],
    },
  },
  delay: {
    id: "sa.r.delayFrames",
    label: "Delay",
    animation: "static",
    control: {
      kind: "number",
      axes: [{ binding: binding("delay"), value: 2, unit: "fr", step: 1 }],
    },
  },
} satisfies Record<string, Row>;

test("Point Position's one trailing diamond drives the Path key action", async () => {
  const state = snapshot();
  state.sections = [
    {
      id: "vector-point",
      title: "2 points selected",
      collapsed: false,
      rows: [position],
    },
  ];
  const f = fixture(state);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const mark = p.node("key:vector-point.position");
    const slot = p.result.nodes[String(mark.parent)];
    expect(slot?.props["data-pm-slot"]).toBe("trailing");
    expect(mark.props.metadata).toEqual({ symbol: "diamond" });
    expect(p.node("value:vector-point.position:X").props.mixed).toBe(true);
    await p.drive(mark.id, "click");
    expect(f.model.intents).toEqual([
      { type: "key", row: "vector-point.position", removeAnimation: false },
    ]);
    expect(p.result.wireDiagnostics).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("long vector segment labels use the full row and keep their choices", async () => {
  const state = snapshot();
  const rows: Row[] = [
    {
      id: "vector-control.point.mirroring",
      label: "Mirroring",
      control: {
        kind: "segmented",
        binding: binding("mirroring"),
        value: "angleAndLength",
        options: [
          { id: "none", label: "None" },
          { id: "angle", label: "Angle" },
          { id: "angleAndLength", label: "Angle & length" },
        ],
      },
    },
    {
      id: "vector-control.morph.matching",
      label: "Matching",
      control: {
        kind: "segmented",
        binding: binding("matching"),
        value: "auto",
        options: [
          { id: "auto", label: "Auto · added 6 points" },
          { id: "manual", label: "Manual" },
        ],
      },
    },
  ];
  state.sections = [
    { id: "vector-morph", title: "Morph", collapsed: false, rows },
  ];
  const f = fixture(state);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    for (const row of rows) {
      const container = p.node(`row:${row.id}`);
      const group = p.node(`value:${row.id}`);
      expect(group.parent).toBe(container.id);
      const options = Object.values(p.result.nodes).filter(
        (node) => node.parent === group.id && node.props.role === "radio",
      );
      expect(options.length).toBe(row.id.endsWith("matching") ? 2 : 3);
      for (const option of options) {
        expect(option.props.style).toMatchObject({ flexShrink: 0 });
      }
    }
    expect(p.result.wireDiagnostics).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("Repeater Fade uses two scrub fields and a UI arrow in the same row as Delay", async () => {
  const state = snapshot();
  state.sections = [
    {
      id: "vector-animators",
      title: "Animators",
      collapsed: false,
      rows: [],
      vectorAnimators: [
        {
          id: "r",
          name: "Repeater",
          repeater: true,
          rows: [fields.fade, fields.delay],
        },
        { id: "w", name: "Wiggle path", live: true, rows: [] },
      ],
    },
  ];
  const f = fixture(state);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const row = p.node("repeater-timing:sa.r.fade");
    expect(row.props.style).toMatchObject({
      flexDirection: "row",
      flexWrap: "nowrap",
    });
    const arrow = p.node("repeater-fade-arrow:sa.r.fade");
    expect(arrow.parent).toBe(row.id);
    expect(arrow.props.style).toMatchObject({ whiteSpace: "nowrap" });
    expect(arrow.props.style).not.toHaveProperty("fontVariantNumeric");
    for (const [id, handle, value] of [
      ["value:sa.r.fade:Fade start", "fade-start", 100],
      ["value:sa.r.fade:Fade end", "fade-end", 15],
      ["value:sa.r.delayFrames:Delay", "delay", 2],
    ] as const) {
      const node = p.node(id);
      expect(node.parent).toBe(row.id);
      expect(node.props.binding).toBe(handle);
      expect(node.props.value).toBe(value);
    }
    await p.drive("vector-reorder:r", "dragstart");
    await p.drive("vector-animator:w", "drop", { y: 0.8 });
    expect(f.model.intents.at(-1)).toEqual({
      type: "vector-action",
      action: "reorder-animator",
      value: { id: "r", to: 1 },
    });
    await p.drive("remove-vector-animator:w", "click");
    expect(f.model.intents.at(-1)).toEqual({
      type: "vector-action",
      action: "remove-animator",
      value: "w",
    });
    expect(p.result.wireDiagnostics).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});
