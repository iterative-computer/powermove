import { expect, test } from "bun:test";
import { TimelinePanel } from "../panel";
import { checkFrame } from "../model";
import type { Intent, PropertyRow, TimelineFrame } from "../model";
import { states, frame, layer } from "./fixtures";
import { replay } from "../../../eval/native-wire";
import { changes, read } from "../../../test/reader";
import { recorder } from "./helpers";
import type { SurfaceRoot } from "../../../src/renderer";
import type { Commit } from "../../../src/protocol";

function byId(root: SurfaceRoot, id: string) {
  return [...root.host.nodes.values()].find((n) => n.props.id === id)!;
}
function hoverOnly(node: ReturnType<typeof byId>) {
  const metadata = node.props.metadata;
  return metadata && typeof metadata === "object" && !Array.isArray(metadata)
    ? metadata.hoverOnly
    : undefined;
}

test("Agent Group badges distinguish collapsed elements from ordinary groups", async () => {
  const { root } = recorder();
  for (const smartGroup of [false, true]) {
    const row = { ...layer(), layerKind: "group", smartGroup };
    await root.render(
      <TimelinePanel
        frame={frame({ window: { total: 1, first: 0, rows: [row] } })}
        send={() => {}}
      />,
    );
    const symbol = smartGroup ? "square.stack.3d.up" : "square.stack";
    expect(
      [...root.host.nodes.values()].map((n) => n.props.attr),
    ).toContainEqual({ symbol });
  }
  await root.dispose();
});

function focusIds(root: SurfaceRoot, focus: number[]) {
  return focus.map(
    (id) =>
      root.host.nodes.get(id)!.props.id ?? root.host.nodes.get(id)!.props.label,
  );
}
async function drive(
  root: SurfaceRoot,
  id: string,
  type = "click",
  detail = {},
) {
  await root.drive(byId(root, id).id, type, detail);
}

async function show(value: TimelineFrame) {
  const { root, commits } = recorder();
  const shown = checkFrame(value, { first: 0, visible: 10 });
  await root.render(<TimelinePanel frame={shown} send={() => {}} />);
  const reading = read(commits);
  const { nodes } = root.inspect();
  const props = (id: string) => nodes.find((n) => n.props.id === id)!.props;
  await root.dispose();
  return { reading, props, nodes };
}
const usual = (await show(frame())).reading;
const LEADING = [
  'Button "Toggle Visibility"',
  'Button "Toggle Solo" off',
  'Button "Toggle Lock"',
];
const HEADLINE = [
  '"Headline"',
  'Button "Toggle Motion Blur" off',
  'Button "Toggle 3D Layer" off',
  'Button "Parent: None · Drag to a layer" off',
];
const NO_HEADLINE = [
  '- TreeItem "Headline, text layer, 0:00 to 0:10"',
  '- Button "Toggle Visibility"',
  '- Button "Toggle Solo"',
  '- Button "Toggle Lock"',
  '- Button "Expand Headline"',
  '- "Headline"',
  '- Button "Toggle Motion Blur"',
  '- Button "Toggle 3D Layer"',
  '- Button "Parent: None · Drag to a layer"',
];

test("a composition with one layer", () => {
  expect(usual.lines).toEqual([
    'Group "Timeline"',
    'GenericContainer "Timeline tracks"',
    'Button "Play" (Play / Pause (Space))',
    'Button "Current time" = "0 hours 0 minutes 4 seconds 15 frames" (Current time (30 fps))',
    'RadioGroup "Timeline mode"',
    'RadioButton "Layers" on',
    'RadioButton "Tracks" off',
    'Button "Snapping" on',
    'Button "Timeline Options"',
    'Tree "Layers"',
    'TreeItem "Headline, text layer, 0:00 to 0:10" closed',
    ...LEADING,
    'Button "Expand Headline"',
    ...HEADLINE,
    '"Rendered 0:00 to 0:12, rendering 0:12 to 0:14"',
  ]);
});

test("without a project, only the way to open one", async () => {
  const { reading } = await show(states["empty-no-project"]());
  expect(reading.lines).toEqual([
    'Group "Timeline"',
    'Group "No Composition"',
    '"Open a project to start editing."',
    'Button "Open…"',
  ]);
});

test.each<[keyof typeof states, string[]]>([
  [
    "empty-composition",
    [
      ...NO_HEADLINE,
      '+ "This composition is empty"',
      '+ Button "Text" (Text (⌘T))',
      '+ Button "Shape" (Shape (⇧⌘Y))',
      '+ Button "Solid" (Solid (⌘Y))',
      '+ Button "Null" (Null (⌥⇧⌘Y))',
      '+ Button "Import…" (Import (⌘I))',
      '+ "or drop media here"',
    ],
  ],
  [
    "selected",
    ['~ TreeItem "Headline, text layer, 0:00 to 0:10" selected closed'],
  ],
  [
    "disabled",
    [
      '~ Button "Toggle Solo" off disabled',
      '~ Button "Toggle Motion Blur" off disabled',
      '~ Button "Toggle 3D Layer" off disabled',
      '+ TreeItem "Opacity, 100 percent"',
      '+ Button "Previous Keyframe" disabled',
      '+ Button "Remove Keyframe" disabled',
      '+ Button "Next Keyframe"',
      '+ Button "Disable Animation" disabled',
      '+ "Opacity"',
      '+ NumberInput "Opacity" = "100 percent" disabled',
    ],
  ],
  ["error", ['+ Status "That time is outside the composition"']],
  [
    "multi-select",
    [
      '~ TreeItem "Headline, text layer, 0:00 to 0:10" selected closed',
      '+ TreeItem "Headline, text layer, 0:00 to 0:10" selected closed',
      ...LEADING.map((line) => `+ ${line}`),
      '+ Button "Expand Headline"',
      ...HEADLINE.map((line) => `+ ${line}`),
      '+ Status "2 layers selected"',
    ],
  ],
  [
    "playing",
    [
      '- Button "Play"',
      '+ Button "Pause" (Play / Pause (Space))',
      '~ Button "Current time" = "0 hours 0 minutes 4 seconds 16 frames" (Current time (30 fps))',
    ],
  ],
  ["graph-empty", ['+ Button "Graph Options"']],
  ["graph-selected", ['+ Button "Graph Options"']],
  [
    "tracks",
    [
      '~ RadioButton "Layers" off',
      '~ RadioButton "Tracks" on',
      '- Tree "Layers"',
      ...NO_HEADLINE,
      '+ Tree "Tracks"',
      '+ TreeItem "A1"',
      '+ Button "Solo Track" off',
      '+ Button "Mute Track" off',
      '+ Button "Lock Track" off',
    ],
  ],
  [
    "time-edit",
    ['- Button "Current time"', '+ TextInput "Current time" = "4.5s"'],
  ],
  [
    "rename-and-tabs",
    [
      '- "Headline"',
      '+ TextInput "Headline" = "Headline"',
    ],
  ],
  [
    "scale-compound",
    [
      ...NO_HEADLINE,
      '+ TreeItem "Scale, 100 by 100 percent, animated, keyframe at playhead"',
      '+ Button "Previous Keyframe"',
      '+ Button "Remove Keyframe"',
      '+ Button "Next Keyframe"',
      '+ Button "Disable Animation"',
      '+ "Scale"',
      '+ "Scale x, 100"',
      '+ "100"',
      '+ "Scale y, 100"',
      '+ "100"',
      '+ Button "Unlock Aspect Ratio"',
    ],
  ],
])("%s changes only what it must", async (state, expected) => {
  expect(changes(usual, (await show(states[state]())).reading)).toEqual(
    expected,
  );
});

test("the graph controls come before the menu; a track's name after its chevron's place", async () => {
  const graph = (await show(states["graph-empty"]())).reading.lines;
  const after = graph.indexOf('Button "Graph Options"') + 1;
  expect(graph.slice(after, after + 2)).toEqual([
    'Button "Snapping" on',
    'Button "Timeline Options"',
  ]);
  const { nodes } = await show(states.tracks());
  const around = (id: number) => nodes.find((n) => n.children.includes(id))!;
  const name = around(nodes.find((n) => n.text === "A1")!.id);
  const [place, next] = around(name.id).children;
  expect(next).toBe(name.id);
  expect(nodes.find((n) => n.id === place)!.props.style).toMatchObject({
    width: { token: "metrics.hit" },
  });
});

// These read the same; the difference is what the native side draws from.
test.each<[keyof typeof states, string, object]>([
  [
    "loading",
    "timeline:row:layer:headline",
    { metadata: { media: "loading" } },
  ],
  ["error", "timeline:row:layer:headline", { metadata: { media: "offline" } }],
  [
    "error",
    "timeline",
    { metadata: { feedback: { failedEdit: "outsideComposition" } } },
  ],
  [
    "hover",
    "timeline:row:layer:headline",
    {
      state: { hovered: true },
      style: { background: { token: "colors.hover" } },
    },
  ],
  ["focus", "timeline:row:layer:headline", { state: { focused: true } }],
  [
    "drag-drop",
    "timeline",
    {
      metadata: {
        feedback: {
          drop: { row: "layer:headline", frame: 12, asFolder: true },
        },
      },
    },
  ],
  [
    "graph-selected",
    "timeline",
    {
      metadata: {
        feedback: {
          graph: {
            focusedCurve: ["headline", "opacity"],
            selectedKeys: ["key-original"],
          },
        },
      },
    },
  ],
])(
  "%s is told to the native timeline through %s",
  async (state, id, expected) => {
    const { reading, props } = await show(states[state]());
    if (!["error", "graph-selected"].includes(state))
      expect(changes(usual, reading)).toEqual([]);
    expect(props(id)).toMatchObject(expected);
  },
);

test("60,000 layers draw only the visible window without an index column", async () => {
  const { reading, nodes } = await show(states["60k-rows"]());
  const rows = nodes.filter(n => n.props["data-pm-component"] === "tree-item");
  expect(rows.map(n => n.props.metadata.nativeRow)).toEqual(
    Array.from({ length: 30 }, (_, i) => `layer:row-${29_990 + i}`),
  );
  expect(reading.lines.filter(line => /^"\d+"$/.test(line))).toEqual([]);
});

test("Scale uses the Properties row with two labelled wells and a trailing link", async () => {
  const { root, commits } = recorder();
  const f = states["scale-compound"]();
  const row = f.window.rows[0] as PropertyRow;
  row.axes = [100, 200].map((value, i) => ({
    path: i === 0 ? "scale.x" : "scale.y",
    readout: `${value} %`,
    numeric: { value, unit: "%", precision: 1, step: 1, binding: `scale:${i}` },
  }));
  await root.render(<TimelinePanel frame={f} send={() => {}} />);
  const x = byId(root, "timeline:value:property:scale:scale.x");
  const y = byId(root, "timeline:value:property:scale:scale.y");
  const link = byId(root, "timeline:scale-link:property:scale");
  expect(x.props).toMatchObject({ value: 100, unit: "%", precision: 1 });
  expect(y.props).toMatchObject({ value: 200, unit: "%", precision: 1 });
  expect(x.props.metadata?.prefix).toEqual({ text: "X" });
  expect(y.props.metadata?.prefix).toEqual({ text: "Y" });
  expect(x.parent).not.toBe(y.parent);
  for (const field of [x, y]) {
    expect(field.parent!.props["data-pm-slot"]).toBe("cell");
    expect(field.parent!.props.metadata?.plain).toBeUndefined();
  }
  expect(link.parent!.props["data-pm-slot"]).toBe("trailing");
  expect(link.parent!.parent!.props["data-pm-component"]).toBe("inspector-row");
  const accepted = replay(commits).at(-1);
  expect(accepted.accepted).toBe(true);
  expect(accepted.diagnostics).toEqual([]);
  await root.dispose();
});

test("one track-area focus stop, non-focusable rows, conditional graph menu and tabs", async () => {
  const { root, commits } = recorder();
  await root.render(<TimelinePanel frame={frame()} send={() => {}} />);
  expect(byId(root, "timeline:header")).toBeUndefined();
  expect(focusIds(root, replay(commits).at(-1).focusOrder)).toEqual([
    "timeline:play",
    "timeline:time",
    "P0-0:Layers",
    "timeline:snap",
    "timeline:options",
    "timeline:tracks",
  ]);
  await root.render(
    <TimelinePanel frame={states["graph-empty"]()} send={() => {}} />,
  );
  expect(focusIds(root, replay(commits).at(-1).focusOrder)).toContain(
    "timeline:graph-options",
  );
  expect(byId(root, "timeline:tab-close:launch")).toBeUndefined();
  expect(byId(root, "timeline:tracks").props.label).toBe("Layers");
  expect(byId(root, "timeline:row:layer:headline").props["aria-selected"]).toBe(
    false,
  );
  await root.dispose();
});

test("header actions dispatch playback and time editing", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  await root.render(
    <TimelinePanel
      frame={states["rename-and-tabs"]()}
      send={(a) => actions.push(a)}
    />,
  );
  for (const id of [
    "timeline:play",
    "timeline:time",
  ])
    await drive(root, id);
  expect(actions).toEqual([
    { type: "play" },
    { type: "timeEdit" },
  ]);
  await root.dispose();
});

test("the outline follows the mode the switch shows", async () => {
  const { root } = recorder();
  for (const mode of ["Layers", "Tracks", "Layers"] as const) {
    await root.render(<TimelinePanel frame={{ ...frame(), mode }} send={() => {}} />);
    expect(byId(root, "timeline:tracks").props.label).toBe(mode);
    expect(byId(root, "timeline:mode")).toBeDefined();
  }
  await root.dispose();
});

test("the header only shows graph options while the full editor is open", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  for (const view of ["DopeSheet", "Graph", "Combined"] as const) {
    await root.render(
      <TimelinePanel frame={{ ...frame(), view }} send={(a) => actions.push(a)} />,
    );
    expect(byId(root, "timeline:graph")).toBeUndefined();
    if (view === "DopeSheet") {
      expect(byId(root, "timeline:graph-options")).toBeUndefined();
    } else {
      await drive(root, "timeline:graph-options");
    }
  }
  expect(actions).toEqual([{ type: "graphOptions" }, { type: "graphOptions" }]);
  await root.dispose();
});

test("the single ruler row opens its options in a system menu at the button", async () => {
  const { root, commits } = recorder();
  const actions: Intent[] = [];
  await root.render(<TimelinePanel frame={frame()} send={a => actions.push(a)} />);
  await drive(root, "timeline:snap");
  expect(actions.splice(0)).toEqual([{ type: "snap" }]);
  expect(byId(root, "timeline:tabs")).toBeUndefined();
  expect(byId(root, "timeline:search")).toBeUndefined();
  expect(byId(root, "timeline:column-headers")).toBeUndefined();
  await drive(root, "timeline:options");
  const options = byId(root, "timeline:options");
  expect(options.props["aria-haspopup"]).toBe("menu");
  expect(actions).toEqual([
    {type:"optionsMenu", anchor:options.id,
      columns:["visibility","solo","lock","effects","motionBlur","threeD","parent"]},
  ]);
  for (const result of replay(commits)) {
    expect(result.diagnostics).toEqual([]);
    expect(result.accepted).toBe(true);
  }
  await root.dispose();
});

test("a layer's switches keep fixed columns on both sides of its name; the name gives way", async () => {
  const { root } = recorder();
  await root.render(<TimelinePanel frame={frame()} send={() => {}} />);
  const row = byId(root, "timeline:row:layer:headline");
  const [leading, name, switches] = row.children;
  // The name side shrinks (and clips) first; the switches never shrink.
  expect(name.props.style).toMatchObject({
    flexShrink: 1,
    overflow: "hidden",
  });
  for (const side of [leading, switches])
    expect(side.props.style).toMatchObject({ flexShrink: 0 });
  // The whole header is a source; interactive children keep their own pointer handlers.
  // The row is the hover group, with its hovered fill.
  expect(row.props.metadata).toMatchObject({
    nativeRow: "layer:headline",
    hoverGroup: true,
    hoverStyle: { background: { token: "colors.hover" } },
  });
  expect(
    byId(root, "timeline:name:layer:headline").props.metadata,
  ).toMatchObject({
    timelineLayerDrag: { layer: "headline" },
  });
  // The switches before the name always show. One after it that is off keeps
  // its space: the host draws its blank until the pointer is over the row,
  // then the switch in that column (`hoverOnly` / `hoverHide`, no publication).
  for (const name of ["visibility", "solo", "lock"])
    expect(
      hoverOnly(byId(root, `timeline:${name}:layer:headline`)),
    ).toBeUndefined();
  for (const name of ["motionBlur", "threeD", "parent"]) {
    const button = byId(root, `timeline:${name}:layer:headline`);
    expect(button.props.metadata).toMatchObject({ hoverOnly: true });
    expect(
      switches.children[switches.children.indexOf(button) + 1].props.metadata,
    ).toEqual({ hoverHide: true });
  }
  // Only a layer with effects has their switch; its column stays.
  expect(byId(root, "timeline:effects:layer:headline")).toBeUndefined();
  // Every column holds a switch's width (a hit target), drawn or not.
  for (const slot of [...leading.children, ...switches.children])
    expect(slot.props.style).toMatchObject({
      minWidth: { token: "metrics.hit" },
    });
  // On, a switch shows without the pointer.
  await root.render(
    <TimelinePanel
      frame={frame({
        window: {
          total: 1,
          first: 0,
          rows: [{ ...layer(), motionBlur: true, threeD: true }],
        },
      })}
      send={() => {}}
    />,
  );
  for (const name of ["motionBlur", "threeD"])
    expect(
      hoverOnly(byId(root, `timeline:${name}:layer:headline`)),
    ).toBeUndefined();
  await root.dispose();
});

test("selected rows take the accent only while the timeline holds the keyboard (PM-367)", async () => {
  const { root } = recorder();
  const selected = { ...layer(), selected: true };
  const style = () => byId(root, "timeline:row:layer:headline").props.style;
  await root.render(
    <TimelinePanel
      frame={frame({ window: { total: 1, first: 0, rows: [selected] } })}
      send={() => {}}
    />,
  );
  expect(style()).toMatchObject({
    background: { token: "colors.timeline_selected" },
    color: { token: "colors.accent_text" },
  });
  await root.render(
    <TimelinePanel
      frame={frame({
        focused: false,
        window: { total: 1, first: 0, rows: [selected] },
      })}
      send={() => {}}
    />,
  );
  expect(style()).toMatchObject({
    background: { token: "colors.selected_fill" },
  });
  expect(style()).not.toMatchObject({ color: { token: "colors.accent_text" } });
  expect(byId(root, "timeline:name:layer:headline").props.style).toMatchObject({
    color: { token: "colors.text" },
  });
  await root.dispose();
});

test("an empty composition: the layer area holds a centred, inset invitation; the tab uses its dedicated pill height", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  await root.render(
    <TimelinePanel
      frame={frame({ window: { total: 0, first: 0, rows: [] } })}
      send={(a) => actions.push(a)}
    />,
  );
  const empty = byId(root, "timeline:empty");
  // Fills the layer area under the head, never the head or the tracks.
  expect(empty.props.style).toMatchObject({
    position: "absolute",
    inset: "fill",
    alignItems: "center",
    justifyContent: "center",
    gap: { token: "metrics.inset" },
    padding: { token: "metrics.inset" },
  });
  // v1's empty composition: a heading, what to add first, then the drop.
  const [sentence, buttons, drop] = empty.children;
  expect(sentence.props.style).toMatchObject({
    textAlign: "center",
    whiteSpace: "normal",
  });
  expect(drop.props.style).toMatchObject({ textAlign: "center" });
  // Each is a push button (a control's hit target and hover), not text,
  // in v1's order: Text, Shape, Solid, Null, Import….
  expect(buttons.children.map((b) => b.props.label)).toEqual([
    "Text",
    "Shape",
    "Solid",
    "Null",
    "Import…",
  ]);
  expect(
    buttons.children.every(
      (b) => b.props["data-pm-component"] === "push-button",
    ),
  ).toBe(true);
  expect(buttons.children[1].props.title).toBe("Shape (⇧⌘Y)");
  await drive(root, "timeline:empty:newText");
  await drive(root, "timeline:empty:import");
  expect(actions).toEqual([
    { type: "run", command: "newText" },
    { type: "run", command: "import" },
  ]);
  // The empty block is not a row of the outline.
  expect(byId(root, "timeline:tracks").children.length).toBe(0);
  expect(byId(root, "timeline:tabs")).toBeUndefined();
  await root.dispose();
});

test("modifiers reach native selection, child switches never also select the row", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  await root.render(
    <TimelinePanel frame={states.hover()} send={(a) => actions.push(a)} />,
  );
  await drive(root, "timeline:row:layer:headline", "click", {
    shiftKey: true,
    metaKey: true,
  });
  await drive(root, "timeline:lock:layer:headline");
  await drive(root, "timeline:threeD:layer:headline");
  expect(actions).toEqual([
    {
      type: "selectRow",
      id: "layer:headline",
      modifiers: {
        shiftKey: true,
        metaKey: true,
        altKey: false,
        ctrlKey: false,
      },
    },
    { type: "switch", id: "layer:headline", name: "lock" },
    { type: "switch", id: "layer:headline", name: "threeD" },
  ]);
  await root.dispose();
});

test("every switch column sends its own switch; a locked layer keeps only visibility, parent and lock", async () => {
  const sent = {
    label: "labelColor",
    visibility: "visibility",
    audio: "mute",
    solo: "solo",
    lock: "lock",
    shy: "shy",
    motionBlur: "motionBlur",
    threeD: "threeD",
    parent: "parent",
    blendMode: "blendMode",
  };
  const press = async (locked: boolean) => {
    const { root } = recorder();
    const actions: Intent[] = [];
    const row = { ...layer(), hasAudio: true, hovered: true, locked };
    await root.render(
      <TimelinePanel
        frame={frame({
          columns: Object.keys(sent),
          window: { total: 1, first: 0, rows: [row] },
        })}
        send={(a) => actions.push(a)}
      />,
    );
    for (const column of Object.keys(sent))
      await drive(root, `timeline:${column}:layer:headline`);
    await root.dispose();
    // A click a locked control does not take selects the layer instead.
    return actions.filter((a) => a.type === "switch");
  };
  const as = (names: string[]) =>
    names.map((name) => ({ type: "switch", id: "layer:headline", name }));
  expect((await press(false)) as object[]).toEqual(as(Object.values(sent)));
  expect((await press(true)) as object[]).toEqual(
    as(["visibility", "lock", "parent"]),
  );
});

test("a double-click renames a layer, and opens a precomp or a group", async () => {
  for (const [layerKind, type] of [
    ["text", "rename"],
    ["precomp", "openLayer"],
    ["group", "openLayer"],
  ] as const) {
    const { root } = recorder();
    const actions: Intent[] = [];
    await root.render(
      <TimelinePanel
        frame={frame({
          window: { total: 1, first: 0, rows: [{ ...layer(), layerKind }] },
        })}
        send={(a) => actions.push(a)}
      />,
    );
    await drive(root, "timeline:name:layer:headline", "doubleclick");
    expect(actions).toEqual([{ type, id: "layer:headline" } as Intent]);
    await root.dispose();
  }
});

test("locked key/value controls are disabled, layer selection remains available", async () => {
  const { root, commits } = recorder();
  const actions: Intent[] = [];
  await root.render(
    <TimelinePanel frame={states.disabled()} send={(a) => actions.push(a)} />,
  );
  const diamond = byId(root, "timeline:diamond:property:opacity");
  const value = byId(root, "timeline:value:property:opacity");
  expect(diamond.props.disabled).toBe(true);
  expect(value.props.disabled).toBe(true);
  await root.drive(diamond.id, "click");
  expect(actions).toEqual([]);
  await drive(root, "timeline:row:layer:headline");
  expect(actions[0].type).toBe("selectRow");
  expect(replay(commits).at(-1).focusOrder).not.toContain(diamond.id);
  await root.dispose();
});

test("the Properties stopwatch and linked scale keep their native actions", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  await root.render(
    <TimelinePanel
      frame={states["scale-compound"]()}
      send={(a) => actions.push(a)}
    />,
  );
  expect(byId(root, "timeline:diamond:property:scale").props.metadata)
    .toMatchObject({ requiredSymbol: "stopwatch.fill" });
  for (const name of ["diamond", "key", "scale-link"])
    await drive(root, `timeline:${name}:property:scale`);
  expect(actions).toEqual([
    { type: "stopwatch", layer: "headline", path: "scale" },
    { type: "keyToggle", layer: "headline", path: "scale" },
    { type: "scaleLink", layer: "headline" },
  ]);
  await root.dispose();
});

test("native key admission owns shortcuts; panel forwards modifiers/repeat, adding no chords", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  await root.render(
    <TimelinePanel frame={frame()} send={(a) => actions.push(a)} />,
  );
  const keys = [
    " ",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "j",
    "k",
    "i",
    "o",
    "[",
    "]",
    "b",
    "n",
    "p",
    "s",
    "r",
    "t",
    "a",
    "u",
    "m",
    "f",
    "e",
    "l",
    "`",
    "F3",
    "F9",
    "ArrowUp",
    "ArrowDown",
    "Enter",
    "Escape",
    "Shift",
    "Tab",
  ];
  for (const key of keys)
    await drive(root, "timeline:tracks", "keydown", {
      key,
      shiftKey: true,
      metaKey: true,
      repeat: true,
    });
  expect(actions).toEqual(
    keys.map((key) => ({
      type: "keyDown",
      event: { key, shiftKey: true, metaKey: true, repeat: true },
    })),
  );
  await root.dispose();
});

test("60k projection mounts only the bounded native window and exposes full count as pending AX metadata", async () => {
  const { root, commits } = recorder();
  await root.render(
    <TimelinePanel frame={states["60k-rows"]()} send={() => {}} />,
  );
  expect(
    [...root.host.nodes.values()].filter(
      (n) => n.props["data-pm-component"] === "tree-item",
    ),
  ).toHaveLength(30);
  expect(byId(root, "timeline:tracks").props.metadata).toMatchObject({
    totalRows: 60000,
    firstRow: 29990,
    indexDigits: 5,
  });
  // Bounded by the visible window, not the 60k rows (each row now holds
  // its seven switch columns, drawn or held open).
  expect(root.host.nodes.size).toBeLessThan(750);
  expect(replay(commits).at(-1).accessibility).toHaveLength(root.host.nodes.size);
  await root.dispose();
});

test("playback changes time/transport only, without row operations or new row nodes", async () => {
  const { root, commits } = recorder();
  const send = () => {};
  await root.render(<TimelinePanel frame={frame()} send={send} />);
  const row = byId(root, "timeline:row:layer:headline");
  const descendants = new Set<number>();
  const visit = (node: typeof row) => {
    descendants.add(node.id);
    node.children.forEach(visit);
  };
  visit(row);
  const prior = commits.length;
  await root.render(<TimelinePanel frame={states.playing()} send={send} />);
  expect(byId(root, "timeline:row:layer:headline").id).toBe(row.id);
  expect(
    commits
      .slice(prior)
      .flatMap((c) => c.ops)
      .filter((op) => "id" in op && descendants.has(op.id)),
  ).toEqual([]);
  await root.dispose();
});

test("actual AccessKit tree exposes panel/outline labels, selection, disabled values and spoken time", async () => {
  const { root, commits } = recorder();
  const f = states.disabled();
  f.window.rows[0].selected = true;
  await root.render(<TimelinePanel frame={f} send={() => {}} />);
  const tree = replay(commits).at(-1).accessibility;
  const ax = (id: string) =>
    tree.find((node: { id: number }) => node.id === byId(root, id).id);
  expect(ax("timeline")).toMatchObject({ role: "Group", label: "Timeline" });
  expect(ax("timeline:tracks")).toMatchObject({
    role: "Tree",
    label: "Layers",
  });
  expect(ax("timeline:row:layer:headline")).toMatchObject({
    role: "TreeItem",
    selected: true,
    label: "Headline, text layer, 0:00 to 0:10",
  });
  expect(ax("timeline:value:property:opacity")).toMatchObject({
    role: "NumberInput",
    disabled: true,
    value: "100 percent",
  });
  expect(ax("timeline:time")).toMatchObject({
    label: "Current time",
    value: "0 hours 0 minutes 4 seconds 15 frames",
  });
  expect(ax("timeline:render-bar")).toMatchObject({
    role: "Label",
    label: "Rendered 0:00 to 0:12, rendering 0:12 to 0:14",
  });
  await root.dispose();
});

test("all sixteen scheme/accessibility token combinations accept the panel without literal visuals", async () => {
  const { root, commits } = recorder();
  await root.render(<TimelinePanel frame={states.hover()} send={() => {}} />);
  for (let mask = 0; mask < 16; mask++) {
    const appearance = {
      light: !!(mask & 1),
      contrast: !!(mask & 2),
      transparency: !!(mask & 4),
      motion: !!(mask & 8),
    };
    const lines = commits.map((commit) => ({ commit, appearance }));
    for (const result of replay(lines)) {
      expect(result.accepted).toBe(true);
      expect(result.diagnostics).toEqual([]);
    }
  }
  await root.dispose();
});

test("joined property values expose separate native axis scrub targets", async () => {
  const { root, commits } = recorder();
  const f = states["scale-compound"]();
  const row = f.window.rows.find(
    (r) => r.kind === "property" && r.path === "scale",
  )!;
  if (row.kind !== "property") throw new Error("missing scale row");
  row.axes = [
    { path: "scale.x", readout: "100" },
    { path: "scale.y", readout: "125" },
  ];
  await root.render(<TimelinePanel frame={f} send={() => {}} />);
  for (const path of ["scale.x", "scale.y"]) {
    const value = byId(root, `timeline:value:${row.id}:${path}`);
    expect(value.props.metadata).toEqual({
      timelineScrub: { layer: row.layer, path },
    });
  }
  const native = replay(commits).at(-1);
  expect(native.accepted).toBe(true);
  expect(native.diagnostics).toEqual([]);
  await root.dispose();
});

test("group children shift right at depths 0/1/2", async () => {
  const { root } = recorder();
  for (const depth of [0, 1, 2]) {
    const row = { ...layer(), depth };
    await root.render(
      <TimelinePanel
        frame={{ ...frame(), window: { total: 1, first: 0, rows: [row] } }}
        send={() => {}}
      />,
    );
    const indents = [...root.host.nodes.values()].filter(
      (n) =>
        (n.props.metadata as Record<string, unknown> | undefined)
          ?.timelineIndent !== undefined,
    );
    expect(indents.length).toBe(1);
    const spacers = indents[0].children.filter(
      (n) =>
        (n.props.style as Record<string, { token?: string }> | undefined)?.width
          ?.token === "metrics.timeline_indent",
    );
    expect(spacers.length).toBe(depth);
    expect(spacers.length * 12).toBe([0, 12, 24][depth]);
    expect(root.inspect().nodes.some((n) => n.text === "01")).toBe(false);
  }
  await root.dispose();
});

test("a row shows its number only where the workspace asks for one", async () => {
  const { root } = recorder();
  for (const index of [1, null]) {
    await root.render(
      <TimelinePanel
        frame={{ ...frame(), window: { total: 1, first: 0, rows: [{ ...layer(), index }] } }}
        send={() => {}}
      />,
    );
    expect(root.inspect().nodes.some((n) => n.text === "01")).toBe(index === 1);
  }
  await root.dispose();
});

test("Text and Animate target their own layer independently of Transform", async () => {
  const { root, commits } = recorder();
  const actions: Intent[] = [];
  const heading = { ...layer(), kind: "heading" as const, id: "type", label: "Text", textOpen: false, depth: 1 };
  await root.render(
    <TimelinePanel frame={frame({ window: { total: 2, first: 0, rows: [layer(), heading] } })}
      send={(intent) => actions.push(intent)} />,
  );
  expect(byId(root, "timeline:text:type").props["aria-expanded"]).toBe(false);
  await drive(root, "timeline:text:type");
  await drive(root, "timeline:animate:type");
  expect(actions).toEqual([
    { type: "textDisclosure", layer: "headline", open: true },
    { type: "textAnimatorMenu", layer: "headline" },
  ]);
  for (const result of replay(commits)) expect(result.diagnostics).toEqual([]);
  await root.dispose();
});

test("Transform's chevron is its own button, nested under the layer", async () => {
  const { root, commits } = recorder();
  const actions: Intent[] = [];
  for (const open of [false, true]) {
    const heading = {
      ...layer(), id: "transform", layer: "headline", kind: "heading" as const,
      label: "Transform", transformOpen: open, depth: 1,
    };
    await root.render(
      <TimelinePanel
        frame={frame({ window: { total: 2, first: 0, rows: [layer(), heading] } })}
        send={(intent) => actions.push(intent)}
      />,
    );
    const button = byId(root, "timeline:transform:transform");
    expect(button.props["aria-expanded"]).toBe(open);
    expect(button.children.length).toBe(1);
    await drive(root, "timeline:transform:transform");
    expect(actions.at(-1)).toEqual({ type: "transformDisclosure", layer: "headline", open: !open });
    await drive(root, "timeline:reset:transform");
    expect(actions.at(-1)).toEqual({ type: "resetTransform", layer: "headline" });
  }
  for (const result of replay(commits)) {
    expect(result.accepted).toBe(true);
    expect(result.diagnostics).toEqual([]);
  }
  await root.dispose();
});

test("a row shows its number only where the workspace asks for one", async () => {
  const { root } = recorder();
  for (const index of [1, null]) {
    await root.render(
      <TimelinePanel
        frame={frame({ window: { total: 1, first: 0, rows: [{ ...layer(), index }] } })}
        send={() => {}}
      />,
    );
    expect(root.inspect().nodes.some((n) => n.text === "01")).toBe(index === 1);
  }
  await root.dispose();
});

test("a layer's groups open from their own headings, each with what it does to the whole group", async () => {
  const { root, commits } = recorder();
  const actions: Intent[] = [];
  const heading = { ...layer(), kind: "heading" as const, depth: 1 };
  const rows = [
    { ...heading, id: "text", label: "Text", textOpen: false },
    { ...heading, id: "rise", label: "Rise", animator: "a1", animatorOpen: true, duration: 0.5 },
    { ...heading, id: "transform", label: "Transform", transformOpen: true },
    { ...heading, id: "masks", label: "Masks", section: "masks", sectionOpen: false },
  ];
  await root.render(
    <TimelinePanel
      frame={frame({ window: { total: 5, first: 0, rows: [layer(), ...rows] } })}
      send={(intent) => actions.push(intent)}
    />,
  );
  for (const [kind, id, open] of [
    ["text", "text", false],
    ["animator", "rise", true],
    ["transform", "transform", true],
    ["section", "masks", false],
  ] as const) {
    // The button is the chevron alone; the name beside it selects.
    const button = byId(root, `timeline:${kind}:${id}`);
    expect(button.props["aria-expanded"]).toBe(open);
    expect(button.children.length).toBe(1);
    await drive(root, `timeline:${kind}:${id}`);
  }
  await drive(root, "timeline:animate:text");
  await drive(root, "timeline:reset:transform");
  expect(actions).toEqual([
    { type: "textDisclosure", layer: "headline", open: true },
    { type: "animatorDisclosure", layer: "headline", animator: "a1", open: false },
    { type: "transformDisclosure", layer: "headline", open: false },
    { type: "sectionDisclosure", layer: "headline", section: "masks", open: true },
    { type: "textAnimatorMenu", layer: "headline" },
    { type: "resetTransform", layer: "headline" },
  ]);
  for (const result of replay(commits)) {
    expect(result.accepted).toBe(true);
    expect(result.diagnostics).toEqual([]);
  }
  await root.dispose();
});

test("a group's name selects it, lit as a selected layer is", async () => {
  const { root, commits } = recorder();
  const actions: Intent[] = [];
  const mask = {
    ...layer(), kind: "heading" as const, id: "mask", label: "Reveal", depth: 2,
    section: "mask:m1", sectionOpen: false,
  };
  const show = (selected: boolean, focused: boolean) =>
    root.render(
      <TimelinePanel
        frame={frame({ focused, window: { total: 2, first: 0, rows: [layer(), { ...mask, selected }] } })}
        send={(intent) => actions.push(intent)}
      />,
    );
  await show(false, true);
  const heading = () => byId(root, "timeline:heading:mask");
  expect(heading().props["aria-selected"]).toBe(false);
  await drive(root, "timeline:heading:mask", "click", { metaKey: true });
  expect(actions).toEqual([
    {
      type: "selectRow",
      id: "mask",
      modifiers: { shiftKey: false, altKey: false, metaKey: true, ctrlKey: false },
    },
  ]);
  await show(true, true);
  expect(heading().props["aria-selected"]).toBe(true);
  const lit = heading().props.style.background;
  await show(true, false);
  expect(heading().props.style.background).not.toEqual(lit);
  for (const result of replay(commits)) {
    expect(result.accepted).toBe(true);
    expect(result.diagnostics).toEqual([]);
  }
  await root.dispose();
});

test("effect headings validate without editable controls and static layers hide disclosure", async () => {
  const { root, commits } = recorder();
  const staticLayer = { ...layer(), canOpen: false };
  const heading = {
    id: '["effect","headline","blur"]',
    kind: "heading" as const,
    layer: "headline",
    label: "Blur",
    accessibilityLabel: "Blur",
    depth: 1,
    selected: false,
    focused: false,
    hovered: false,
    locked: false,
  };
  const f = frame({
    window: { total: 2, first: 0, rows: [staticLayer, heading] },
  });
  checkFrame(f, { first: 0, visible: 10 });
  await root.render(<TimelinePanel frame={f} send={() => {}} />);
  expect(byId(root, `timeline:disclosure:${staticLayer.id}`)).toBeUndefined();
  expect(byId(root, `timeline:heading:${heading.id}`).props.label).toBe("Blur");
  for (const result of replay(commits)) expect(result.accepted).toBe(true);
  await root.dispose();
});

test("track headers keep the disclosure column and toggle their lane", async () => {
  const { root } = recorder();
  const openTrack = {
    id: '["track","Video",0]',
    kind: "track" as const,
    track: "V1",
    label: "V1",
    accessibilityLabel: "V1",
    depth: 0,
    selected: false,
    focused: false,
    hovered: false,
    locked: false,
    audio: false,
    enabled: true,
    canOpen: true,
    expanded: true,
  };
  const bareTrack = {
    ...openTrack,
    id: '["track","Video",1]',
    track: "V2",
    label: "V2",
    accessibilityLabel: "V2",
    canOpen: false,
    expanded: false,
  };
  const actions: Intent[] = [];
  const chevron = `timeline:disclosure:${openTrack.id}`;
  const f = frame({
    mode: "Tracks",
    window: { total: 2, first: 0, rows: [openTrack, bareTrack] },
  });
  checkFrame(f, { first: 0, visible: 10 });
  await root.render(<TimelinePanel frame={f} send={(a) => actions.push(a)} />);
  expect(byId(root, `timeline:disclosure:${bareTrack.id}`)).toBeUndefined();
  expect(byId(root, chevron)?.props.metadata).toMatchObject({
    requiredSymbol: "chevron.down",
  });
  await drive(root, chevron, "click");
  expect(actions).toEqual([
    { type: "disclosure", id: openTrack.id, open: false, all: false },
  ]);
  await drive(root, chevron, "click", {
    altKey: true,
  });
  expect(actions[1]).toEqual({
    type: "disclosure",
    id: openTrack.id,
    open: false,
    all: true,
  });
  f.window.rows = [{ ...openTrack, expanded: false }, bareTrack];
  await root.render(
    <TimelinePanel frame={{ ...f }} send={(a) => actions.push(a)} />,
  );
  expect(byId(root, chevron).props.metadata).toMatchObject({
    requiredSymbol: "chevron.right",
  });
  await drive(root, chevron, "click");
  expect(actions[2]).toEqual({
    type: "disclosure",
    id: openTrack.id,
    open: true,
    all: false,
  });
  await root.dispose();
});

test("reorder sources belong to layer headers and pause during inline rename", async () => {
  const { root } = recorder();
  const header = layer();
  await root.render(
    <TimelinePanel
      frame={frame({ window: { total: 1, first: 0, rows: [header] } })}
      send={() => {}}
    />,
  );
  for (const id of ["disclosure", "parent", "visibility"])
    expect(
      (
        byId(root, `timeline:${id}:${header.id}`).props.metadata as Record<
          string,
          unknown
        >
      )?.timelineLayerDrag,
    ).toBeUndefined();
  await root.render(
    <TimelinePanel
      frame={frame({
        window: {
          total: 1,
          first: 0,
          rows: [
            {
              ...header,
              nameEditor: { value: header.label, binding: "rename" },
            },
          ],
        },
      })}
      send={() => {}}
    />,
  );
  expect(
    (
      byId(root, `timeline:row:${header.id}`).props.metadata as Record<
        string,
        unknown
      >
    ).timelineLayerDrag,
  ).toBeNull();
  expect(byId(root, `timeline:rename:${header.id}`)).toBeDefined();
  await root.dispose();
});

// PM-698 review: the lock is the same native button whether it shows on
// hover or because the layer is locked, so a click sent to the button the
// person saw lands after the lock toggled (a second click is not dropped).
test("a row's lock keeps its native button through a lock toggle", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  const send = (a: Intent) => actions.push(a);
  const row = (locked: boolean) =>
    frame({ window: { total: 1, first: 0, rows: [{ ...layer(), locked }] } });
  await root.render(<TimelinePanel frame={row(false)} send={send} />);
  const first = byId(root, "timeline:lock:layer:headline");
  expect(hoverOnly(first)).toBeUndefined();
  const id = first.id;
  await root.render(<TimelinePanel frame={row(true)} send={send} />);
  const locked = byId(root, "timeline:lock:layer:headline");
  expect(locked.id).toBe(id);
  await root.render(<TimelinePanel frame={row(false)} send={send} />);
  expect(byId(root, "timeline:lock:layer:headline").id).toBe(id);
  // A click on the button as first painted still reaches its layer.
  await root.drive(id, "click", {});
  expect(actions).toEqual([{ type: "switch", id: "layer:headline", name: "lock" }]);
  await root.dispose();
});

test("track headers expose solo, mute/visibility, lock, and V/A section divider", async () => {
  const { root } = recorder();
  const actions: Intent[] = [];
  const v1 = {
    id: '["track","Video",0]',
    kind: "track" as const,
    track: "V1",
    label: "V1",
    accessibilityLabel: "V1",
    depth: 0,
    selected: false,
    focused: false,
    hovered: false,
    locked: false,
    audio: false,
    enabled: true,
    solo: false,
    empty: false,
    sectionStart: false,
    canOpen: false,
    expanded: false,
  };
  const a1 = {
    ...v1,
    id: '["track","Audio",0]',
    track: "A1",
    label: "A1",
    accessibilityLabel: "A1",
    audio: true,
    enabled: false,
    solo: true,
    sectionStart: true,
  };
  await root.render(
    <TimelinePanel
      frame={frame({
        mode: "Tracks",
        window: { total: 2, first: 0, rows: [v1, a1] },
      })}
      send={(a) => actions.push(a)}
    />,
  );
  // A1 carries the V/A section divider top border.
  expect(byId(root, `timeline:row:${a1.id}`).props.style).toMatchObject({
    borderTopWidth: { token: "metrics.border" },
    borderColor: { token: "colors.separator" },
  });
  // Audio track header exposes Mute/Unmute, Solo/Unsolo, and Lock with exact intents.
  const mute = byId(root, `timeline:track-enable:${a1.id}`);
  const solo = byId(root, `timeline:track-solo:${a1.id}`);
  const lock = byId(root, `timeline:track-lock:${a1.id}`);
  expect(mute.props.label).toBe("Unmute Track");
  expect(solo.props.label).toBe("Unsolo Track");
  expect(lock.props.label).toBe("Lock Track");
  await drive(root, `timeline:track-enable:${a1.id}`);
  await drive(root, `timeline:track-solo:${a1.id}`);
  await drive(root, `timeline:track-lock:${a1.id}`);
  expect(actions).toEqual([
    { type: "switch", id: a1.id, name: "mute" },
    { type: "switch", id: a1.id, name: "solo" },
    { type: "switch", id: a1.id, name: "lock" },
  ]);
  await root.dispose();
});
