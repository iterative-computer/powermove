import { expect, test } from "bun:test";
import type { Row } from "../contracts";
import { InspectorPanel } from "../view";
import { binding, fixture, snapshot } from "./fixture";
import { Probe } from "./probe";
import { read } from "../../../test/reader";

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

test("each axis of Point Position has a diamond, and either drives the Path key action", async () => {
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
    expect(read(p.commits).lines.slice(-5)).toEqual([
      'NumberInput "Position X" = "22 pixels"',
      'Button "Keyframe, Position" = "not animated"',
      'Group "Position" (Position Y)',
      'NumberInput "Position Y" = "40 pixels"',
      'Button "Keyframe, Position" = "not animated"',
    ]);
    const mark = p.node("key:vector-point.position");
    const slot = p.result.nodes[String(mark.parent)];
    expect(slot?.props["data-pm-slot"]).toBe("cell");
    // Out of the way until the pointer is on its well.
    expect(mark.props.metadata).toMatchObject({
      symbol: "stopwatch",
      hoverOnly: true,
    });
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

test("Mirroring and Matching use the native popup with typed choices", async () => {
  const state = snapshot();
  const rows: Row[] = [
    {
      id: "vector-control.point.mirroring",
      label: "Mirroring",
      control: {
        kind: "choice",
        binding: binding("mirroring"),
        value: "angleAndLength",
        options: [
          { v: "none", label: "None" },
          { v: "angle", label: "Angle" },
          { v: "angleAndLength", label: "Angle and length" },
        ],
      },
    },
    {
      id: "vector-control.morph.matching",
      label: "Matching",
      control: {
        kind: "choice",
        binding: binding("matching"),
        value: "auto",
        options: [
          { v: "auto", label: "Auto (6 points added)" },
          { v: "manual", label: "Manual" },
        ],
      },
    },
  ];
  state.sections = [
    {
      id: "vector-morph",
      title: "Morph",
      collapsed: false,
      rows,
      morph: {
        from: { name: "Circle", points: 4, contours: [] },
        to: { name: "Star", points: 10, contours: [] },
      },
    },
  ];
  const f = fixture(state);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(read(p.commits).lines.slice(-7)).toEqual([
      'DisclosureTriangle "Morph" open',
      '"Circle"',
      '"4 points"',
      '"Star"',
      '"10 points"',
      'ComboBox "Mirroring" = "Angle and length": None | Angle | Angle and length',
      'ComboBox "Matching" = "Auto (6 points added)" (Auto (6 points added)): Auto (6 points added) | Manual',
    ]);
    const matching = p.node(`value:${rows[1].id}`);
    expect(matching.props).toMatchObject({
      options: [
        { v: "auto", label: "Auto (6 points added)" },
        { v: "manual", label: "Manual" },
      ],
      title: "Auto (6 points added)",
    });
    const results = p.native(
      { control: { type: "select", id: `value:${rows[0].id}`, index: 1 } },
      { control: { type: "select", id: `value:${rows[1].id}`, index: 1 } },
    );
    expect(
      results.flatMap((result) => result.edits).filter((edit) => edit.type === "write"),
    ).toEqual([
      { type: "write", binding: "mirroring", value: "angle" },
      { type: "write", binding: "matching", value: "manual" },
    ]);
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
