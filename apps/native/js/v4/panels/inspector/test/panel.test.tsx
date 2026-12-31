import { expect, test } from "bun:test";
import type { InspectorSnapshot, Row } from "../contracts";
import { InspectorPanel, rowMenu } from "../view";
import { fixture, snapshot, binding, numberRow } from "./fixture";
import { Probe } from "./probe";
import type { Json } from "../../../src";
import { changes, read } from "../../../test/reader";

async function show(
  change: (value: InspectorSnapshot, row: Row) => void = () => {},
  act: (p: Probe) => Promise<void> | void = () => {},
) {
  const value = snapshot();
  change(value, value.sections[0].rows[0]);
  const f = fixture(value);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    await act(p);
    const { nodes } = p.root.inspect();
    // Every control is one of the kit's, so it looks and answers like the rest.
    for (const { type, props } of nodes)
      if (/^(button|input|textarea|canvas|webview)$/.test(type))
        expect(props).toHaveProperty("data-pm-component");
    const props = (id: string) => nodes.find((n) => n.props.id === id)?.props;
    return { ...read(p.commits), props, requests: f.native };
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
}
const usual = await show();
const ALIGN = [
  "Left",
  "Horizontal Centres",
  "Right",
  "Vertical Centres",
  "Top",
  "Vertical Centres",
  "Bottom",
];
const align = (to: string, state = "") =>
  ALIGN.map(
    (edge) =>
      `Button "Align ${edge}"${state} (Align ${edge}\nAnchor points · To ${to})`,
  );
const alignDown = (to: string) => [
  'Group "Align Down"',
  ...align(to).slice(4),
];
const aligns = (to: string) => [
  'Group "Align"',
  ...align(to).slice(0, 4),
  'Button "Reset Transform"',
  ...alignDown(to),
];
const distribute = (state = "") =>
  ["Horizontally", "Vertically"].map(
    (way) =>
      `Button "Distribute ${way}"${state} (Distribute ${way}\nEvenly space anchor points)`,
  );
const changed = (lines: string[]) => lines.map((line) => `~ ${line}`);

test("one text layer: who it is, how to align it, then its values", () => {
  expect(usual.lines).toEqual([
    'Group "Properties"',
    'Button "Add Effect"',
    'Heading "Headline, text layer"',
    '"Headline"',
    'DisclosureTriangle "Position" open',
    ...aligns("composition"),
    'DisclosureTriangle "Appearance" open',
    'NumberInput "Opacity" = "100 percent"',
    'Button "Keyframe, Opacity" = "not animated"',
  ]);
  expect(usual.tabStops).toEqual([
    "Add Effect",
    "Position",
    "Align Left",
    "Reset Transform",
    "Align Top",
    "Appearance",
    "Opacity",
    "Keyframe, Opacity",
  ]);
});

test("text properties put Character and Text Animators above secondary transform tools", async () => {
  const panel = await show(value => {
    value.sections[0].rows.unshift(numberRow("scale", "Scale"));
    value.sections.push(
      {
        id: "content",
        title: "Content",
        collapsed: true,
        rows: [{
          id: "content.font",
          label: "Font",
          control: { kind: "font", options: ["Inter"], value: "Inter", binding: binding("font") },
        }],
      },
      { id: "animators", title: "Text Animators", rows: [], collapsed: false, action: "animator", animators: [] },
      { id: "layer", title: "Layer", collapsed: false, rows: [numberRow("layer.blend", "Blend")] },
    );
  });
  // Opacity twice: its slider, then its number, on one binding.
  const order = ["Transform", "Opacity", "Opacity", "Character", "Add Text Animator", "Appearance", "Align Top"];
  expect(panel.tabStops.filter(name => order.includes(name))).toEqual(order);
  expect(panel.props("slide:opacity")).toMatchObject({ min: 0, max: 100, value: 100 });
  expect(panel.props("slide:opacity")!.binding).toBe(panel.props("value:opacity:0")!.binding);
  expect(panel.tabStops).not.toContain("Font");
});

test("an edit that settles a mixed opacity keeps the number being typed in", async () => {
  const value = snapshot();
  value.sections[0].rows.unshift(numberRow("scale", "Scale"));
  const opacity = value.sections[0].rows[1];
  if (opacity.control.kind !== "number") throw new Error("Opacity is a number");
  const axis = opacity.control.axes[0];
  const f = fixture(value),
    p = new Probe();
  const mixed = async (on: boolean) => {
    axis.mixed = on;
    f.publish();
    await f.session.settled();
    await p.flush();
  };
  const slides = () =>
    Object.values(p.result.nodes).some((n) => n.props.id === "slide:opacity");
  axis.mixed = true;
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const id = p.node("value:opacity:0").id;
    expect(slides()).toBe(false);
    await mixed(false);
    expect(slides()).toBe(true);
    expect(p.node("value:opacity:0").id).toBe(id);
    await mixed(true);
    expect(slides()).toBe(false);
    expect(p.node("value:opacity:0").id).toBe(id);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("without a project it says what to do", async () => {
  const empty = await show((value) => {
    value.target = { kind: "no-project" };
    value.sections = [];
  });
  expect(empty.lines).toEqual([
    'Group "Properties"',
    'Group "No Composition"',
    '"Open a project to start editing."',
  ]);
});

test("with no layer selected it shows the composition", async () => {
  const composition = await show((value) => {
    value.target = { kind: "composition", key: "C" };
    value.sections = [
      {
        id: "composition",
        title: "Composition",
        collapsed: false,
        rows: [
          numberRow("width", "Width"),
          numberRow("duration", "Duration"),
          numberRow("fps", "Frame Rate"),
          {
            id: "bg",
            label: "Background",
            control: {
              kind: "colour",
              binding: binding("bg"),
              value: "#F5F3EF",
            },
          },
        ],
      },
    ];
  });
  expect(composition.lines).toEqual([
    'Group "Properties"',
    'DisclosureTriangle "Composition" open',
    'NumberInput "Width" = "100 percent"',
    'Button "Keyframe, Width" = "not animated"',
    'NumberInput "Duration" = "100 percent"',
    'Button "Keyframe, Duration" = "not animated"',
    'NumberInput "Frame Rate" = "100 percent"',
    'Button "Keyframe, Frame Rate" = "not animated"',
    'DisclosureTriangle "Background" open',
    'ColorWell "Background" = "#F5F3EF"',
    '"Select a layer to edit its properties."',
  ]);
});

/** This many layers selected, of different kinds and opacities. */
const several = (count: number) => (value: InspectorSnapshot, row: Row) => {
  if (value.target.kind !== "layers") throw new Error("expected layers");
  value.target.count = count;
  value.target.sharedType = null;
  if (row.control.kind === "number") row.control.axes[0].mixed = true;
};
test("several layers say how many, align to each other and can be spread out", async () => {
  for (const count of [3, 60_000]) {
    const many = await show(several(count));
    expect(changes(usual, many)).toEqual([
      '- Heading "Headline, text layer"',
      '- "Headline"',
      `+ Heading "${count} layers selected"`,
      `+ "${count} Layers" (Headline)`,
      ...changed(align("selection")),
      '+ Group "Distribute"',
      ...distribute().map((line) => `+ ${line}`),
    ]);
    expect(many.props("value:opacity:0")).toMatchObject({ mixed: true });
  }
});

test("a locked layer shows its values and changes nothing", async () => {
  const locked = await show((value, row) => {
    row.locked = true;
    if (value.target.kind === "layers") value.target.first.locked = true;
  });
  expect(changes(usual, locked)).toEqual([
    '~ Button "Add Effect" disabled',
    "+ (Locked layers can’t be edited.)",
    ...changed(align("composition", " disabled").slice(0, 4)),
    '~ Button "Reset Transform" disabled',
    ...changed(align("composition", " disabled").slice(4)),
    '+ Group "Opacity" (Locked layers can’t be edited.)',
    '~ NumberInput "Opacity" = "100 percent" disabled',
    '~ Button "Keyframe, Opacity" = "not animated" disabled',
  ]);
  expect(locked.tabStops).toEqual(["Position", "Appearance"]);
});

test("an audio layer has nothing to align and takes no effects", async () => {
  const audio = await show((value) => {
    if (value.target.kind !== "layers") throw new Error("expected layers");
    Object.assign(value.target.first, {
      audio: true,
      acceptsEffects: false,
      type: "audio",
      typeLabel: "Audio",
    });
  });
  expect(audio.lines).toEqual([
    'Group "Properties"',
    'Heading "Headline, audio layer"',
    '"Headline"',
    'DisclosureTriangle "Appearance" open',
    'NumberInput "Opacity" = "100 percent"',
    'Button "Keyframe, Opacity" = "not animated"',
  ]);
});

test.each<[string, (value: InspectorSnapshot, row: Row) => void, string[]]>([
  [
    "an animated value",
    (_, row) => (row.animation = "animated"),
    ['~ Button "Keyframe, Opacity" = "animated"'],
  ],
  [
    "a keyframe under the playhead",
    (_, row) => (row.animation = "key-at-playhead"),
    ['~ Button "Keyframe, Opacity" = "keyframe at playhead"'],
  ],
  [
    "a value driven by an expression",
    (_, row) =>
      (row.expression = {
        binding: binding("expr"),
        source: "time * 2",
        error: null,
      }),
    ['+ TextInput "Expression for Opacity" = "time * 2"'],
  ],
  [
    "a value that cannot be edited now",
    (_, row) => (row.disabled = true),
    [
      '~ NumberInput "Opacity" = "100 percent" disabled',
      '~ Button "Keyframe, Opacity" = "not animated" disabled',
    ],
  ],
  [
    "a value that was not a number",
    (_, row) => (row.error = { kind: "number" }),
    ['+ Status "Enter a number."'],
  ],
  [
    "Position closed: what blends the layer has its own section",
    (value) => (value.sections[0].collapsed = true),
    [
      '~ DisclosureTriangle "Position" closed',
      ...alignDown("composition").map((line) => `- ${line.split(" (")[0]}`),
    ],
  ],
  ["playback leaves the fields as they are", (v) => (v.playing = true), []],
])("%s", async (_, change, expected) => {
  expect(changes(usual, await show(change))).toEqual(expected);
});

test("an expression stands under the value it drives", async () => {
  const { lines } = await show((_, row) => {
    row.expression = { binding: binding("expr"), source: "t", error: null };
  });
  expect(lines.slice(-3)).toEqual([
    'NumberInput "Opacity" = "100 percent"',
    'Button "Keyframe, Opacity" = "not animated"',
    'TextInput "Expression for Opacity" = "t"',
  ]);
});

test("pointing at a field, or focusing it, rewrites nothing: the system draws both", async () => {
  for (const type of ["pointermove", "focus"])
    expect(
      changes(
        usual,
        await show(undefined, (p) => p.drive("value:opacity:0", type)),
      ),
    ).toEqual([]);
});

test("an effect dragged over the panel lights it up", async () => {
  const over = await show(undefined, (p) =>
    p.drive("inspector:content", "dragover", {
      drag: {
        types: ["application/x-powermove-effect"],
        data: { type: "blur" },
        effect: "copy",
      },
    }),
  );
  expect(usual.props("inspector:content")?.state).toMatchObject({
    drop: false,
  });
  expect(over.props("inspector:content")).toMatchObject({
    state: { drop: true },
    style: { background: { token: "colors.accent_wash" } },
  });
});

test("the font button asks for the native font menu while fonts load", async () => {
  const font = await show(
    (value) => {
      value.sections[0].rows = [
        {
          id: "font",
          label: "Font",
          control: {
            kind: "font",
            options: [],
            value: "",
            binding: binding("font"),
          },
        },
      ];
    },
    (p) => p.drive("value:font", "click"),
  );
  expect(font.lines.at(-1)).toBe('Button "Font"');
  expect(font.requests).toEqual([
    { type: "font-menu", row: "font", anchor: expect.any(Number), current: "" },
  ]);
});

test("typing in a number writes nothing yet; scrubbing it writes at once", async () => {
  const id = "value:opacity:0";
  await show(undefined, (p) => {
    const edits = (...requests: Json[]) => p.native(...requests).at(-1)?.edits;
    expect(
      edits(
        { control: { type: "focus", id } },
        { control: { type: "input", id, text: "*2" } },
      ),
    ).toEqual([]);
    expect(
      edits(
        { scrub: { type: "begin", id, x: 0, y: 0 } },
        { scrub: { type: "sample", x: 20, y: 0 } },
      ),
    ).toEqual([
      { type: "begin", binding: "opacity" },
      { type: "write", binding: "opacity", value: 110 },
    ]);
  });
});

test("Camera headings show the layer type when it adds context", async () => {
  for (const name of ["Camera", "Main Cam"]) {
    const s = snapshot();
    if (s.target.kind !== "layers") throw new Error("Expected a layer");
    Object.assign(s.target.first, {
      name,
      type: "extension",
      typeLabel: "Camera",
      acceptsEffects: false,
      studio: true,
    });
    const f = fixture(s);
    const p = new Probe();
    await f.session.start();
    try {
      await p.render(<InspectorPanel session={f.session} />);
      const heading = Object.values(p.result.nodes).find(
        (node) => node.props.role === "heading",
      )!;
      const text = heading.children.flatMap((id) =>
        p.result.nodes[id].children.map((child) => p.result.nodes[child].text),
      );
      expect(text).toEqual([name]);
      expect(heading.children.some((id) =>
        p.result.nodes[id].props.title === "Camera",
      )).toBe(true);
      expect(heading.props.label).toBe(
        name === "Camera" ? "Camera layer" : "Main Cam, camera layer",
      );
    } finally {
      await p.dispose();
      await f.session.dispose();
    }
  }
});

test("selection identity, axes, order, unit actions and checkbox AX semantics", async () => {
  const s = snapshot();
  s.sections[0].rows = [
    {
      id: "position",
      label: "Position",
      animation: "static",
      control: {
        kind: "number",
        axes: [
          { axis: "X", binding: binding("x"), value: 960, step: 1, unit: "px" },
          { axis: "Y", binding: binding("y"), value: 540, step: 1, unit: "px" },
        ],
      },
    },
    { ...numberRow("scale", "Scale"), linked: true },
    {
      id: "visible",
      label: "Visible",
      control: {
        kind: "toggle",
        value: true,
        mixed: true,
        binding: binding("visible"),
      },
    },
    {
      id: "colour",
      label: "Color",
      control: {
        kind: "colour",
        value: "#F5F3EF",
        binding: binding("color"),
        hex: "#F5F3EF",
        hexBinding: binding("hex"),
      },
    },
  ];
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const ax = (id: string) =>
      p.result.accessibility.find((node) => node.id === p.node(id).id)!;
    expect(ax("value:position:X")).toMatchObject({
      role: "NumberInput",
      label: "Position X",
      value: "960 pixels",
      step: 1,
      increment: true,
      decrement: true,
    });
    expect(ax("value:visible")).toMatchObject({
      role: "CheckBox",
      label: "Visible",
      toggled: "Mixed",
    });
    expect(ax("value:colour").role).toBe("ColorWell");
    const focus = p.result.focusOrder.map(
      (id) => p.result.nodes[id].props.id ?? p.result.nodes[id].props.label,
    );
    expect(focus).toEqual([
      "inspector:add-effect",
      "Transform",
      "align:left",
      "section-action:transform:reset",
      "key:position",
      "value:position:X",
      "value:position:Y",
      "key:scale",
      "link:scale",
      "value:scale:0",
      "align:top",
      "flip:horizontal",
      "flip:vertical",
      "value:visible",
      "value:colour",
      "hex:colour",
    ]);
    await p.drive("key:position", "click", { altKey: true });
    await p.drive("key:scale", "keydown", { key: " " });
    await p.drive("link:scale", "click");
    await f.session.settled();
    expect(f.model.intents).toEqual([
      { type: "row-action", row: "position", action: "edit-expression" },
      { type: "key", row: "scale", removeAnimation: false },
      { type: "row-action", row: "scale", action: "link" },
    ]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("the pivot grid is anchored before the first click and only the current preset is filled", async () => {
  const s = snapshot();
  s.sections[0].rows = [{
    id: "anchor",
    label: "Anchor Point",
    control: {
      kind: "number",
      axes: ["X", "Y"].map((axis) => ({
        axis, binding: binding("anchor." + axis.toLowerCase()), value: 0, step: 1,
      })),
    },
  }];
  const f = fixture(s);
  let current: [number, number] | null = null;
  f.session.anchorPreset = () => current;
  const p = new Probe();
  const filled = () => Object.values(p.result.nodes)
    .filter((node) => String(node.props.id).startsWith("anchor-preset:"))
    .filter((node) => {
      const dot = p.result.nodes[node.children[0]];
      const style = dot.props.style as Record<string, Json>;
      expect(style.borderColor).toBeDefined();
      expect(!!style.background).toBe(node.props["aria-pressed"]);
      return !!style.background;
    }).map((node) => node.props.id);
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const trigger = p.node("anchor-presets:0");
    expect(trigger.props["aria-haspopup"]).toBe("dialog");
    for (current of [[0, 2], [1, 1], [2, 0], null] as ([number, number] | null)[]) {
      await p.drive("anchor-presets:0", "click");
      expect(p.node("anchor-grid").props.anchor).toBe(trigger.id);
      expect(filled()).toEqual(current ? [`anchor-preset:${current[0]}:${current[1]}`] : []);
      await p.drive("anchor-grid", "keydown", { key: "Escape" });
    }
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("the anchor grid cancels on Escape and places a 3D layer's pivot", async () => {
  const s = snapshot();
  s.sections[0].rows = [
    {
      id: "anchor",
      label: "Anchor Point",
      control: {
        kind: "number",
        axes: ["X", "Y", "Z"].map((axis) => ({
          axis,
          binding: binding(`anchor.${axis.toLowerCase()}`),
          value: 0,
          step: 1,
          precision: 2,
        })),
      },
    },
    numberRow("opacity", "Opacity"),
  ];
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    for (const id of ["anchor", "opacity"]) {
      const row = p.result.nodes[p.node(`row:${id}`).children[0]];
      expect(row.props.metadata).toMatchObject({ propertyFields: true });
      expect(row.children.map((child) => p.result.nodes[child].props["data-pm-slot"]))
        .toEqual(
          // The anchor's picker stands after its name, so every row's fields align.
          id === "anchor"
            ? ["leading", "label", "aside", "value"]
            : ["leading", "label", "value"],
        );
    }
    await p.drive("anchor-presets:0", "click");
    expect(p.node("anchor-grid").props.anchor).toBe(
      p.node("anchor-presets:0").id,
    );
    expect(
      p.result.focusOrder.filter((id) =>
        String(p.result.nodes[id].props.id).startsWith("anchor-preset:"),
      ),
    ).toHaveLength(9);
    await p.drive("anchor-grid", "keydown", { key: "Escape" });
    expect(f.model.intents).toEqual([]);
    await p.drive("anchor-presets:0", "keydown", { key: "Enter" });
    await p.drive("anchor-preset:2:2", "click");
    expect(f.model.intents).toEqual([
      { type: "anchor-preset", row: "anchor", x: 2, y: 2 },
    ]);
    expect(
      Object.values(p.result.nodes).some((n) => n.props.id === "anchor-grid"),
    ).toBe(false);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("Studio scale shares the transform row with a persistent stopwatch and its link", async () => {
  for (const linked of [true, false]) {
    const s = snapshot();
    if (s.target.kind !== "layers") throw new Error("Expected a layer");
    s.target.first.studio = true;
    s.sections[0].rows = [
      {
        id: "scale",
        label: "Scale %",
        linked,
        animation: "static",
        control: {
          kind: "number",
          axes: ["X", "Y", "Z"].map((axis) => ({
            axis,
            binding: binding(`scale.${axis.toLowerCase()}`),
            value: 100,
            step: 1,
            precision: 2,
          })),
        },
      },
    ];
    const f = fixture(s),
      p = new Probe();
    await f.session.start();
    try {
      await p.render(<InspectorPanel session={f.session} />);
      const controls = p.result.focusOrder.map(
        (id) => p.result.nodes[id].props.id,
      );
      expect(controls.filter((id) =>
        typeof id === "string" &&
        (id === "key:scale" || id.startsWith("value:scale:") || id === "link:scale"),
      )).toEqual([
        "key:scale",
        "link:scale",
        "value:scale:X",
        "value:scale:Y",
        "value:scale:Z",
      ]);
      expect(p.node("key:scale").props.metadata).toEqual({ symbol: "stopwatch" });
      expect(p.node("link:scale").props.value).toBe(
        linked ? "linked" : "not linked",
      );
      await p.drive("link:scale", "click");
      expect(f.model.intents).toEqual([
        { type: "row-action", row: "scale", action: "link" },
      ]);
    } finally {
      await p.dispose();
      await f.session.dispose();
    }
  }
});

test("focus target arms a viewport pick without changing the number", async () => {
  const s = snapshot();
  s.sections[0].rows = [numberRow("camera.focusDistance", "Focus Distance")];
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.node("pick-focus").props.label).toBe("Pick Focus Distance");
    await p.drive("pick-focus", "click");
    await f.session.settled();
    expect(f.model.intents).toEqual([
      { type: "row-action", row: "camera.focusDistance", action: "pick-focus" },
    ]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("camera Transform presents Position, Point of Interest and one editable Rotation", async () => {
  const s = snapshot();
  if (s.target.kind !== "layers") throw new Error("expected layer selection");
  s.target.first = {
    ...s.target.first,
    name: "Camera",
    type: "extension",
    typeLabel: "Camera",
  };
  const vector = (
    id: string,
    label: string,
    paths: string[],
    unit = "",
  ): Row => ({
    id,
    label,
    animation: "static",
    control: {
      kind: "number",
      axes: ["X", "Y", "Z"].map((axis, i) => ({
        axis,
        binding: binding(paths[i]),
        value: 0,
        step: 1,
        precision: 2,
        unit,
      })),
    },
  });
  s.sections[0].rows = [
    vector("position", "Position", ["position.x", "position.y", "position.z"]),
    vector("target", "Point of Interest", [
      "camera.targetX",
      "camera.targetY",
      "camera.targetZ",
    ]),
    vector(
      "rotation3d",
      "Rotation",
      ["rotation.x", "rotation.y", "rotation"],
      "°",
    ),
  ];
  s.sections.push({
    id: "3d.camera",
    title: "Camera",
    collapsed: false,
    rows: [numberRow("camera.fov", "Field of View")],
  });
  const f = fixture(s);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const numbers = p.result.accessibility
      .filter((node) => node.role === "NumberInput")
      .map((node) => node.label);
    expect(numbers).toEqual([
      "Position X",
      "Position Y",
      "Position Z",
      "Point of Interest X",
      "Point of Interest Y",
      "Point of Interest Z",
      "Rotation X",
      "Rotation Y",
      "Rotation Z",
      "Field of View",
    ]);
    for (const id of ["position", "target", "rotation3d"]) {
      expect(p.node(`key:${id}`).props.metadata).toEqual({ symbol: "stopwatch" });
      const row = p.result.nodes[p.node(`row:${id}`).children[0]];
      expect(row.props.metadata).toMatchObject({ propertyFields: true });
    }
    const labels = p.result.accessibility.map((node) => node.label);
    expect(labels).not.toContain("Auto-Orient");
    expect(labels).not.toContain("Shot");
    expect(labels).not.toContain("Render Quality");
    await p.drive("key:rotation3d", "click");
    await p.drive("key:rotation3d", "click", { altKey: true });
    await f.session.settled();
    expect(f.model.intents).toEqual([
      { type: "key", row: "rotation3d", removeAnimation: false },
      { type: "row-action", row: "rotation3d", action: "edit-expression" },
    ]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("3D Scene shows Sky and ignores the legacy Set Up Studio action", async () => {
  const s = snapshot();
  s.target = { kind: "composition", key: "c" };
  s.sections = [
    {
      id: "3d.scene",
      title: "3D Scene",
      collapsed: false,
      action: "set-up-studio",
      rows: [
        {
          id: "3d.scene.sky",
          label: "Sky",
          control: {
            kind: "choice",
            value: "none",
            binding: binding("3d.scene.sky"),
            options: [{ v: "none", label: "None" }],
          },
        },
      ],
    },
  ];
  const f = fixture(s);
  const p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.node("value:3d.scene.sky").props.label).toBe("Sky");
    const labels = p.result.accessibility.map((node) => node.label);
    for (const label of [
      "Set Up Studio",
      "Shot",
      "Add Shot…",
      "Render Quality",
    ]) {
      expect(labels).not.toContain(label);
    }
    expect(() => p.node("section-action:3d.scene")).toThrow();
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("header/menu anchors, alignment roving focus and exact effect destination", async () => {
  const f = fixture(),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(
      Object.values(p.result.nodes).some(
        (node) => node.props.id === "inspector:new-layer",
      ),
    ).toBe(false);
    await p.drive("inspector:add-effect", "click");
    await p.drive("align:left", "keydown", { key: "ArrowRight" });
    expect(
      Object.values(p.result.nodes).find(
        (node) => node.props.focusRequest === "align:hcenter",
      ),
    ).toBeDefined();
    expect(p.node("align:hcenter").props.tabIndex).toBe(0);
    await p.drive("align:hcenter", "keydown", { key: "Enter" });
    await p.drive("align:hcenter", "keydown", { key: "ArrowRight" });
    await p.drive("align:right", "keydown", { key: "ArrowRight" });
    expect(p.node("align:vcenter:header").props).toMatchObject({
      tabIndex: 0,
      metadata: { symbol: "align.vertical.center" },
    });
    expect(Object.values(p.result.nodes).some(
      (node) => node.props.focusRequest === "align:vcenter:header",
    )).toBe(true);
    expect(p.node("align:vcenter").props.tabIndex).toBe(-1);
    await p.drive("align:vcenter:header", "click");
    await p.drive("inspector:content", "drop", {
      drag: {
        types: ["application/x-powermove-effect"],
        data: { type: "blur" },
        effect: "copy",
      },
    });
    await f.session.settled();
    expect(f.native).toEqual([
      {
        type: "add-effect-menu",
        anchor: p.node("inspector:add-effect").id,
        target: "a",
      },
    ]);
    expect(f.model.intents).toEqual([
      { type: "align", alignment: "hcenter" },
      { type: "align", alignment: "vcenter" },
      { type: "drop-effect", target: "a", effect: { type: "blur" } },
    ]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("disabled callbacks, invalid drops, row context menu and disclosure remove descendants", async () => {
  const s = snapshot();
  Object.assign(s.sections[0], { id: "camera", title: "Camera" });
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    await p.drive("row:opacity", "pointerdown", { button: 2 });
    expect(f.native[0]).toMatchObject({
      type: "row-menu",
      row: "opacity",
      items: rowMenu(numberRow()),
    });
    await p.drive("inspector:content", "drop", {
      drag: { types: ["text/plain"], data: {}, effect: "copy" },
    });
    expect(f.model.intents).toEqual([]);
    await p.drive(p.named("Camera").id, "click");
    expect(f.model.intents.at(-1)).toEqual({
      type: "collapse",
      section: "camera",
      collapsed: true,
    });
    f.model.value.sections[0].collapsed = true;
    f.publish();
    await f.session.settled();
    await p.flush();
    expect(
      Object.values(p.result.nodes).some(
        (node) => node.props.id === "key:opacity",
      ),
    ).toBe(false);
    expect(f.session.ready("opacity")).toBe(false);
    expect(
      p.result.accessibility.some((node) => node.label === "Keyframe, Opacity"),
    ).toBe(false);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("all supported kit field variants, expression/range errors and section actions validate", async () => {
  const s = snapshot();
  const rows: Row[] = [
    {
      id: "text",
      label: "Text",
      control: {
        kind: "text",
        value: "日本🙂",
        binding: binding("text"),
        multiline: true,
      },
    },
    {
      id: "choice",
      label: "Blend Mode",
      control: {
        kind: "choice",
        value: false,
        binding: binding("choice"),
        options: [
          { v: false, label: "None" },
          { v: null, label: "None" },
        ],
      },
    },
    {
      id: "fill",
      label: "Fill",
      control: {
        kind: "fill",
        value: { type: "linear", stops: [] },
        description: "Linear Gradient",
        binding: binding("fill"),
      },
    },
    {
      id: "align",
      label: "Align",
      control: {
        kind: "segmented",
        value: "left",
        binding: binding("align"),
        options: [
          { id: "left", label: "Left" },
          { id: "right", label: "Right" },
        ],
      },
    },
    {
      ...numberRow("point", "Position"),
      control: {
        kind: "point",
        axes: [{ axis: "X", value: 5, step: 1, binding: binding("point") }],
      },
    },
    {
      ...numberRow(),
      error: { kind: "range", min: 0, max: 100 },
      expression: {
        binding: binding("expr"),
        source: "broken",
        error: "Enter a number.",
      },
    },
  ];
  s.sections[0].rows = rows;
  s.sections[0].action = "mask";
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
    await p.drive("value:fill", "click");
    await p.drive("pad:point", "click");
    await p.drive("section-action:transform", "click");
    await p.drive(p.named("Right").id, "click");
    expect(f.model.intents).toContainEqual({
      type: "set-value",
      row: "align",
      value: "right",
    });
    expect(f.native.map((request) => request.type)).toEqual([
      "fill-popover",
      "point-pad",
    ]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("60000 selection renders the same bounded rows and preserves stable IDs on playback", async () => {
  const f = fixture(),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const id = p.node("value:opacity:0").id;
    const select = async (layers: number) => {
      several(layers)(f.model.value, f.model.value.sections[0].rows[0]);
      f.publish();
      await f.session.settled();
      await p.flush();
    };
    await select(3);
    const count = Object.keys(p.result.nodes).length;
    await select(60_000);
    expect(Object.keys(p.result.nodes).length).toBe(count);
    expect(p.node("value:opacity:0").id).toBe(id);
    f.model.value.playing = true;
    if (f.model.value.sections[0].rows[0].control.kind === "number")
      f.model.value.sections[0].rows[0].control.axes[0].value = 55;
    f.publish("time");
    f.clock.frame();
    await f.session.settled();
    await p.flush();
    expect(p.node("value:opacity:0").id).toBe(id);
    expect(p.node("value:opacity:0").props.value).toBe(55);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("the Time section's three actions send their section actions", async () => {
  const s = snapshot();
  s.sections.push({
    id: "time",
    title: "Time",
    collapsed: false,
    rows: [],
    actions: ["time-remap", "freeze-frame", "reverse"],
  });
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.diagnostics).toEqual([]);
    for (const action of ["time-remap", "freeze-frame", "reverse"] as const) {
      await p.drive(`section-action:time:${action}`, "click");
      expect(f.model.intents).toContainEqual({
        type: "section-action",
        section: "time",
        action,
      });
    }
    expect(p.named("Freeze Frame").id).toBe(
      p.node("section-action:time:freeze-frame").id,
    );
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("Stagger edits the curve directly without displaying coordinate fields", async () => {
  const s = snapshot();
  const values = [0.25, 0.75, 0.68, 1];
  const coordinates = ["X1", "Y1", "X2", "Y2"].map((label, i) => {
    const row = numberRow("ta.a.bezier" + label, label);
    if (row.control.kind === "number") row.control.axes[0].value = values[i];
    return row;
  });
  s.sections = [
    {
      id: "animators",
      title: "Text Animators",
      collapsed: false,
      rows: [],
      animators: [
        {
          id: "a",
          name: "Stagger",
          rows: [
            {
              id: "animator.a.easing",
              label: "Ease",
              control: {
                kind: "choice",
                binding: binding("ease"),
                value: "customBezier",
                options: [{ v: "customBezier", label: "Custom Bézier" }],
              },
            },
            ...coordinates,
            numberRow("ta.a.amount", "Amount"),
            numberRow("ta.a.appear", "Appear"),
          ],
        },
      ],
    },
  ];
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const id = "animator-curve:a";
    expect(p.node(id).props.value).toEqual(values);
    expect(p.node("value:ta.a.appear:0")).toBeDefined();
    expect(() => p.named("Coordinates")).toThrow();
    for (const coordinate of coordinates)
      expect(() => p.node(`value:${coordinate.id}:0`)).toThrow();
    const next = [0.55, -0.1, 0.68, 1];
    await p.drive(id, "input", { value: next });
    expect(p.node(id).props.value).toEqual(next);
    expect(f.model.intents).toEqual([]);
    await p.drive(id, "change", { value: next });
    expect(f.model.intents).toEqual([
      {
        type: "stagger-curve",
        row: "animator.a.easing",
        handle: "ease",
        curve: next,
      },
    ]);
    await p.drive("reset-curve:a", "click");
    expect(f.model.intents.at(-1)).toMatchObject({
      type: "stagger-curve",
      curve: [0.33, 1, 0.68, 1],
    });
    await p.drive(p.named("Advanced").id, "click");
    expect(p.node("value:ta.a.amount:0")).toBeDefined();
    await p.drive(p.named("Stagger").id, "click");
    expect(() => p.node(id)).toThrow();
    expect(p.named("Remove Stagger")).toBeDefined();
    expect(f.errors).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("Custom Spring previews Bounce and Speed and edits the existing tracks only on commit", async () => {
  const s = snapshot();
  const settings = [
    ["springStiffness", 100],
    ["springDamping", 10],
    ["springMass", 1],
    ["duration", 0.6],
  ] as const;
  const rows = settings.map(([key, value]) => {
    const row = numberRow("ta.a." + key, key);
    if (row.control.kind === "number") row.control.axes[0].value = value;
    return row;
  });
  s.sections = [
    {
      id: "animators",
      title: "Text Animators",
      collapsed: false,
      rows: [],
      animators: [
        {
          id: "a",
          name: "Spring",
          rows: [
            {
              id: "animator.a.easing",
              label: "Ease",
              control: {
                kind: "choice",
                binding: binding("ease"),
                value: "customSpring",
                options: [{ v: "customSpring", label: "Custom Spring" }],
              },
            },
            ...rows,
          ],
        },
      ],
    },
  ];
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const graph = () =>
      p.node("spring-graph:ta.a.springDamping").props.metadata;
    const bounce = "spring-bounce:ta.a.springDamping";
    const speed = "spring-speed:ta.a.duration";
    expect(graph()).toEqual({ springGraph: [100, 10, 1, 0.6] });
    expect(p.node(speed).props.value).toBe(1);
    expect(() => p.node("animator-curve:a")).toThrow();
    for (const row of rows) expect(() => p.node(`value:${row.id}:0`)).toThrow();
    await p.drive(bounce, "input", { value: "0" });
    expect(graph()).toEqual({ springGraph: [100, 20, 1, 0.6] });
    await p.drive(bounce, "input", { value: "50.3" });
    expect(graph()).toEqual({ springGraph: [100, 10, 1, 0.6] });
    await p.drive(speed, "input", { value: "2" });
    expect(graph()).toEqual({ springGraph: [100, 10, 1, 0.3] });
    expect(f.model.intents).toEqual([]);
    await p.drive(speed, "change", { value: 2 });
    await p.drive(bounce, "change", { value: 0 });
    expect(f.model.intents).toEqual([
      { type: "set-value", row: "ta.a.duration", value: 0.3 },
      { type: "set-value", row: "ta.a.springDamping", value: 20 },
    ]);
    const plot = "spring-graph:ta.a.springDamping";
    const press = () =>
      p.drive(plot, "pointerdown", { button: 0, x: 150, y: 60 });
    await press();
    await p.drive(plot, "pointermove", { x: 145, y: 40 });
    expect(Number(p.node(bounce).props.value)).toBeCloseTo(70.25);
    expect(f.model.intents).toHaveLength(2);
    await p.drive(plot, "pointercancel");
    expect(graph()).toEqual({ springGraph: [100, 10, 1, 0.6] });
    await press();
    await p.drive(plot, "pointermove", { x: 140, y: 40 });
    await p.drive(plot, "pointerup", { x: 65, y: 40 });
    expect(f.model.intents).toHaveLength(3);
    expect(f.model.intents.at(-1)).toMatchObject({ row: "ta.a.springDamping" });
    await press();
    await p.drive(plot, "pointermove", { x: 60, y: 55 });
    expect(p.node(speed).props.value).toBe(2);
    await p.drive(plot, "pointerup", { x: 60, y: 55 });
    expect(f.model.intents).toHaveLength(4);
    expect(f.model.intents.at(-1)).toMatchObject({
      row: "ta.a.duration",
      value: 0.3,
    });
    await p.drive("spring-key:ta.a.springDamping", "click");
    expect(f.model.intents.at(-1)).toMatchObject({
      type: "key",
      row: "ta.a.springDamping",
    });
    await p.drive(p.named("Advanced").id, "click");
    for (const row of rows)
      expect(p.node(`value:${row.id}:0`).props.binding).toBe(row.id);
    expect(f.errors).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("a mask is headed as an effect is: its switch, its name, its removal", async () => {
  const { lines } = await show((value, row) => {
    row.hidden = true;
    value.sections[0].id = "masks";
    value.sections[0].masks = [
      {
        id: "m1",
        name: "Mask 1",
        rows: [
          {
            id: "m.m1.on",
            label: "Enabled",
            animation: "static",
            control: { kind: "toggle", value: true, binding: binding("on") },
          },
          numberRow("m.m1.w", "Width"),
          numberRow("m.m1.h", "Height"),
        ],
      },
    ];
  });
  expect(lines.slice(-8)).toEqual([
    'Group "Mask 1"',
    'Button "Keyframe, Enabled" = "not animated"',
    'Button "Hide Mask 1" = "on"',
    'Button "Remove Mask 1" (Remove Mask)',
    'NumberInput "Width" = "100 percent"',
    'Button "Keyframe, Width" = "not animated"',
    'NumberInput "Height" = "100 percent"',
    'Button "Keyframe, Height" = "not animated"',
  ]);
});

test("the corners button turns each corner's radius on", async () => {
  const s = snapshot();
  s.sections.push({
    ...s.sections[0],
    id: "content",
    title: "Shape",
    rows: [
      numberRow("content.radius", "Radius"),
      {
        ...numberRow("content.independentCorners", "Independent Corners"),
        control: { kind: "toggle", value: false, binding: binding("corners") },
      },
    ],
  });
  const f = fixture(s),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.diagnostics).toEqual([]);
    await p.drive(p.named("Independent Corners").id, "click");
    expect(f.model.intents).toContainEqual({
      type: "set-value",
      row: "content.independentCorners",
      value: true,
    });
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});
