import { beforeAll, test, expect } from "bun:test";
import { ViewerPanel, type ViewerActions } from "../panel";
import { snapshot, zoomTitle, resolutionTitle } from "../contract";
import type { ViewerSnapshot } from "../contract";
import { changes, read } from "../../../test/reader";
import { binaries, fixture, recorder, replay } from "./helpers";

// A cold Rust build is setup work, not part of a five-second UI assertion.
beforeAll(() => {
  binaries();
}, 120_000);

const actions: ViewerActions = { drive() {}, open() {}, command() {} };
async function show(change: (s: ViewerSnapshot) => void = () => {}) {
  const state = fixture();
  change(state);
  const { root, commits } = recorder();
  await root.render(<ViewerPanel state={snapshot(state)} actions={actions} />);
  const native = replay(commits).at(-1);
  expect(native.accepted).toBe(true);
  expect(native.wireDiagnostics).toEqual([]);
  for (const appearance of native.appearances)
    expect(appearance.diagnostics).toEqual([]);
  const reading = read(commits);
  const { nodes } = root.inspect();
  await root.dispose();
  const canvas = nodes.find((n) => n.props.id === "viewer.canvas")?.props;
  return { ...reading, canvas };
}
const usual = await show();
const STILL: NonNullable<ViewerSnapshot["host"]["source"]> = {
  id: "a",
  name: "Still.png",
  kind: "image",
  time: 0,
  duration: null,
  playing: false,
  epoch: "1",
};
const ZOOMS =
  "5% | 12.5% | 25% | 50% | 100% | 200% | 400% | 800% | Zoom In | Zoom Out | Actual Size | Fit Composition";
const POPUPS = [
  'ComboBox "Channels, RGB" = "RGB" (Channels): RGB | Red | Green | Blue | Alpha | Alpha Overlay',
  `ComboBox "Zoom, Fit, 54 percent" = "Fit (54%)" (Zoom): Fit (54%) | ${ZOOMS}`,
  'ComboBox "Preview resolution, Auto, currently Half" = "Auto" (Preview Resolution): Auto | Full | Half | Quarter',
  '"Auto (Half)"',
];
const canvas = (selected = "2 layers") => [
  `Group "Viewer" = "Launch Film, 54 percent, Half resolution, ${selected} selected"`,
  'GenericContainer "Extension overlays"',
  'GenericContainer "Transform gizmos"',
  'GenericContainer "Comments"',
];

test("a docked composition: time, transport, the three pop-ups, then the picture", () => {
  expect(usual.lines).toEqual([
    '"Current time"',
    '"00:00:02:22"',
    '"00:00:20:00"',
    'Group "Transport"',
    'Button "Go to Start" (Go to Start (Home))',
    'Button "Previous Frame" (Previous Frame (←))',
    'Button "Play" (Play (Space))',
    'Button "Next Frame" (Next Frame (→))',
    'Button "Go to End" (Go to End (End))',
    'Button "Loop Playback" off',
    ...POPUPS,
    ...canvas(),
  ]);
});

test("without a project, only the way to open one", async () => {
  const none = await show((s) => {
    s.model = null;
    s.host.frame.resource = null;
  });
  expect(none.lines).toEqual([
    'Group "Viewer"',
    'Group "No Composition"',
    '"Open a project to start editing."',
    'Button "Open…"',
  ]);
  expect(none.tabStops).toEqual(["Open…"]);
});

test("the picture says how many layers are selected", async () => {
  for (const [count, says] of [
    [0, "0 layers"],
    [1, "1 layer"],
    [60_000, "60000 layers"],
  ] as const)
    expect(
      changes(usual, await show((s) => void (s.model!.selectionCount = count))),
    ).toEqual([`~ ${canvas(says)[0]}`]);
});

test.each<[string, (s: ViewerSnapshot) => void, string[]]>([
  [
    "playing in a loop: the native clock takes over the running time",
    (s) => {
      s.host.transport!.playing = true;
      s.host.transport!.looping = true;
    },
    [
      '- "00:00:02:22"',
      '- Button "Play"',
      '+ Button "Pause" (Pause (Space))',
      '~ Button "Loop Playback" on',
    ],
  ],
  [
    "Auto resolution back at full",
    (s) => {
      s.model!.effectiveQuality = 1;
    },
    [
      '- ComboBox "Preview resolution, Auto, currently Half"',
      '- "Auto (Half)"',
      '+ ComboBox "Preview resolution, Auto, currently Full" = "Auto" (Preview Resolution): Auto | Full | Half | Quarter',
      '~ Group "Viewer" = "Launch Film, 54 percent, Full resolution, 2 layers selected"',
    ],
  ],
  [
    "a zoom between the menu's steps",
    (s) => {
      s.model!.fit = false;
      s.model!.shownZoom = 0.54321;
    },
    [
      '- ComboBox "Zoom, Fit, 54 percent"',
      `+ ComboBox "Zoom, 54 percent" = "0.543" (Zoom): Fit | ${ZOOMS}`,
      '+ "54%"',
    ],
  ],
  [
    "a picture dragged out of sight can be brought back",
    (s) => {
      s.model!.canvasLost = true;
    },
    ['+ Button "Return to Composition"'],
  ],
])("%s", async (_, change, expected) => {
  expect(changes(usual, await show(change))).toEqual(expected);
});

test.each(["Focus", "FullScreen"] as const)(
  "%s keeps the picture and the pop-ups, without the transport",
  async (presentation) => {
    const { lines } = await show((s) => {
      s.host.presentation = presentation;
    });
    expect(lines).toEqual([...canvas(), 'Group "Viewer controls"', ...POPUPS]);
  },
);

test("a source clip shows its name and the way back, not the composition's transport", async () => {
  for (const [name, kind] of [
    ["Still.png", "image"],
    ["Take.mov", "video"],
    ["VO_take03.wav", "audio"],
  ] as const) {
    const source = await show((s) => {
      s.host.source = {
        ...STILL,
        name,
        kind,
        time: 0.125,
        duration: kind === "image" ? null : 3,
        playing: kind === "audio",
      };
    });
    expect(source.lines).toEqual([
      '"Source:"',
      `"${name}"`,
      'Button "Back to Composition"',
      ...POPUPS,
      ...canvas(),
    ]);
    expect(source.canvas!.metadata).toMatchObject({ source: { name, kind } });
  }
});

// These read the same; the native picture draws the difference.
test.each<[string, (s: ViewerSnapshot) => void, object]>([
  [
    "the first frame still loading",
    (s) => {
      s.host.frame.resource = null;
      s.host.frame.loading = true;
    },
    { metadata: { frame: { resource: null, loading: true } } },
  ],
  [
    "a new frame loading keeps the last good one",
    (s) => {
      s.host.frame.loading = true;
    },
    { metadata: { frame: { resource: "synthetic:last-good", loading: true } } },
  ],
  [
    "a failed frame keeps the last good one",
    (s) => {
      s.host.frame.failed = true;
    },
    { metadata: { frame: { resource: "synthetic:last-good", failed: true } } },
  ],
  [
    "an empty composition",
    (s) => {
      s.model!.empty = true;
    },
    { metadata: { empty: true } },
  ],
  [
    "hidden layer controls",
    (s) => {
      s.model!.showControls = false;
    },
    { metadata: { showControls: false } },
  ],
  ...(["hover", "focus", "media-drop", "effect-drop"] as const).map(
    (interaction) =>
      [
        interaction,
        (s: ViewerSnapshot) => {
          s.host.interaction = interaction;
        },
        { state: { interaction } },
      ] as [string, (s: ViewerSnapshot) => void, object],
  ),
])("the picture is told of %s", async (_, change, expected) => {
  const now = await show(change);
  expect(changes(usual, now)).toEqual([]);
  expect(now.canvas).toMatchObject(expected);
});

for (const [name, change] of [
  ["a composition", () => {}],
  ["no project", (s) => (s.model = null)],
  ["a source clip", (s) => (s.host.source = STILL)],
  ["a lost picture", (s) => (s.model!.canvasLost = true)],
  ["full screen", (s) => (s.host.presentation = "FullScreen")],
] as [string, (s: ViewerSnapshot) => void][]) {
  test(`Tab goes through the bar, then the picture: ${name}`, async () => {
    const state = fixture();
    change(state);
    const { root, commits } = recorder();
    await root.render(
      <ViewerPanel state={snapshot(state)} actions={actions} />,
    );
    const result = replay(commits).at(-1);
    const nodes = Object.values(result.nodes) as any[];
    const focus = result.focusOrder.map(
      (id: number) => result.nodes[id].props.id,
    );
    const lost =
      state.model && !state.host.source && state.model.canvasLost
        ? ["viewer.canvas.return"]
        : [];
    expect(focus).toEqual(
      !state.model
        ? ["viewer.open"]
        : state.host.presentation !== "Docked"
          ? [
              "viewer.canvas",
              ...lost,
              "viewer.channels",
              "viewer.zoom",
              "viewer.quality",
            ]
          : [
              ...(state.host.source
                ? ["viewer.source.close"]
                : [
                    // Camera | Viewport leads the bar (its checked segment takes focus).
                    ...(state.model?.studio ? [nodes.find(
                      (n) => n.props.role === "radio" && n.props.label === "Camera",
                    )?.props.id] : []),
                    ...[
                    "gotoStart",
                    "prevFrame",
                    "play",
                    "nextFrame",
                    "gotoEnd",
                    "loop",
                  ].map((id) => `viewer.transport.${id}`),
                  ]),
              "viewer.channels",
              "viewer.zoom",
              "viewer.quality",
              "viewer.canvas",
              ...lost,
            ],
    );
    await root.dispose();
  });
}
test("popup copy is exact; custom zoom has no invented menu item", async () => {
  const state = fixture();
  state.model!.fit = false;
  state.model!.shownZoom = 0.54321;
  const { root } = recorder();
  await root.render(<ViewerPanel state={state} actions={actions} />);
  const zoom = root.inspect().nodes.find((n) => n.props.id === "viewer.zoom")!;
  expect((zoom.props.options as any[]).map((o) => o.label)).toEqual([
    "Fit",
    "5%",
    "12.5%",
    "25%",
    "50%",
    "100%",
    "200%",
    "400%",
    "800%",
    "Zoom In",
    "Zoom Out",
    "Actual Size",
    "Fit Composition",
  ]);
  expect(zoom.props.value).toBe(0.54321);
  expect(zoomTitle(state.model!)).toBe("54%");
  state.model!.shownZoom = 0.125;
  expect(zoomTitle(state.model!)).toBe("12.5%");
  expect(resolutionTitle(state.model!)).toBe("Auto (Half)");
  state.model!.effectiveQuality = 1;
  expect(resolutionTitle(state.model!)).toBe("Auto");
  state.model!.effectiveQuality = 0.25;
  expect(resolutionTitle(state.model!)).toBe("Auto (Quarter)");
  // Design review D2: intermediate adaptive scales show as a percentage.
  state.model!.effectiveQuality = 0.75;
  expect(resolutionTitle(state.model!)).toBe("Auto (75 %)");
  await root.dispose();
});
test("every zoom and resolution change emits the matching model ID once", async () => {
  const seen: unknown[][] = [];
  const { root } = recorder();
  await root.render(
    <ViewerPanel
      state={fixture()}
      actions={{
        open() {},
        command() {},
        drive: (...args) => {
          seen.push(args);
        },
      }}
    />,
  );
  const zoom = root.inspect().nodes.find((n) => n.props.id === "viewer.zoom")!;
  const quality = root
    .inspect()
    .nodes.find((n) => n.props.id === "viewer.quality")!;
  for (const value of [
    "fit",
    0.05,
    0.125,
    0.25,
    0.5,
    1,
    2,
    4,
    8,
    "viewer.zoom.in",
    "viewer.zoom.out",
    "actual",
    "viewer.fit",
  ])
    await root.drive(zoom.id, "change", { value });
  expect(seen).toEqual([
    ["viewer.fit"],
    ...[0.05, 0.125, 0.25, 0.5, 1, 2, 4, 8].map((v) => ["viewer.zoom", v]),
    ["viewer.zoom.in"],
    ["viewer.zoom.out"],
    ["viewer.zoom", 1],
    ["viewer.fit"],
  ]);
  seen.length = 0;
  for (const value of ["auto", "1", "0.5", "0.25", "forged", null])
    await root.drive(quality.id, "change", { value });
  expect(seen).toEqual(
    ["auto", "1", "0.5", "0.25"].map((v) => ["viewer.quality", v]),
  );
  await root.drive(zoom.id, "change", { value: 7 });
  expect(seen).toHaveLength(4);
  await root.dispose();
});
test("source Back and empty Open callbacks; no visible viewer title or unrelated controls", async () => {
  const seen: string[] = [];
  const state = fixture();
  state.host.source = {
    id: "a",
    name: "Audio.wav",
    kind: "audio",
    time: 0,
    duration: 1,
    playing: false,
    epoch: "1",
  };
  const { root } = recorder();
  const actions = {
    command() {},
    drive: (id: string) => {
      seen.push(id);
    },
    open: () => {
      seen.push("open");
    },
  };
  await root.render(<ViewerPanel state={state} actions={actions} />);
  await root.drive(
    root.inspect().nodes.find((n) => n.props.id === "viewer.source.close")!.id,
    "click",
    {},
  );
  state.model = null;
  state.host.source = null;
  await root.render(<ViewerPanel state={state} actions={actions} />);
  await root.drive(
    root.inspect().nodes.find((n) => n.props.id === "viewer.open")!.id,
    "click",
    {},
  );
  expect(seen).toEqual(["viewer.source.close", "open"]);
  expect(
    root
      .inspect()
      .nodes.some((n) => /safe|grid|guides/.test(String(n.props.id))),
  ).toBe(false);
  expect(root.inspect().nodes.some((n) => n.text === "Viewer")).toBe(false);
  await root.dispose();
});
test("the transport runs the app's own commands, once each", async () => {
  const seen: string[] = [];
  const { root } = recorder();
  await root.render(
    <ViewerPanel
      state={fixture()}
      actions={{ open() {}, drive() {}, command: (name) => seen.push(name) }}
    />,
  );
  for (const id of [
    "gotoStart",
    "prevFrame",
    "play",
    "nextFrame",
    "gotoEnd",
    "loop",
  ]) {
    const node = root
      .inspect()
      .nodes.find((n) => n.props.id === `viewer.transport.${id}`)!;
    expect(node).toBeDefined();
    await root.drive(node.id, "click", {});
  }
  expect(seen).toEqual([
    "gotoStart",
    "prevFrame",
    "play",
    "nextFrame",
    "gotoEnd",
    "toggleLoop",
  ]);
  await root.dispose();
});
test("the way out of a focused group, and back to a canvas that went out of view", async () => {
  const seen: [string, unknown][] = [];
  const drive = (id: string, v?: unknown) => void seen.push([id, v]);
  const state = fixture();
  state.model!.focusedGroups = [
    { id: "card", name: "Card" },
    { id: "title", name: "Title" },
  ];
  state.model!.canvasLost = true;
  const { root } = recorder();
  await root.render(
    <ViewerPanel state={state} actions={{ ...actions, drive }} />,
  );
  const { nodes } = root.inspect();
  for (const id of [
    "viewer.crumb.root",
    "viewer.group.card",
    "viewer.canvas.return",
  ])
    await root.drive(nodes.find((n) => n.props.id === id)!.id, "click", {});
  expect(seen).toEqual([
    ["viewer.group.focus", null],
    ["viewer.group.focus", "card"],
    ["viewer.fit", undefined],
  ]);
  await root.dispose();
});
test("with a timeline in the workspace the viewer shows no transport or timecode", async () => {
  const { root } = recorder();
  const s = fixture();
  s.host.transport = null;
  await root.render(<ViewerPanel state={s} actions={actions} />);
  const ids = root.inspect().nodes.map((n) => String(n.props.id));
  expect(ids.some((id) => id.startsWith("viewer.transport"))).toBe(false);
  expect(ids).not.toContain("viewer.time");
  expect(ids).not.toContain("viewer.duration");
  expect(root.inspect().nodes.find((n) => n.props.id === "viewer.crumb.root")?.props.label)
    .toBe("Launch Film");
  // The view's own controls stay.
  expect(ids).toContain("viewer.zoom");
  await root.dispose();
  // Without a timeline, the viewer carries both.
  const { root: alone } = recorder();
  await alone.render(<ViewerPanel state={fixture()} actions={actions} />);
  const shown = alone.inspect().nodes.map((n) => String(n.props.id));
  expect(shown).toContain("viewer.time");
  expect(shown).toContain("viewer.transport.play");
  await alone.dispose();
});
test("the switch to a review link stands between the path and the pop-ups, only where there is a link", async () => {
  const ids = async (review: boolean) => {
    const { root } = recorder();
    const s = fixture();
    s.host.transport = null;
    s.host.review = review;
    await root.render(<ViewerPanel state={s} actions={actions} />);
    const all = root.inspect().nodes.map((n) => String(n.props.id));
    await root.dispose();
    return all;
  };
  const all = await ids(true);
  const at = (id: string) => all.indexOf(id);
  expect(at("viewer.review")).toBeGreaterThan(at("viewer.crumb.root"));
  expect(at("viewer.review")).toBeLessThan(at("viewer.zoom"));
  expect(await ids(false)).not.toContain("viewer.review");
});

test("a 3D composition adds no toolbar; away from the shot one top-left control returns", async () => {
  const seen: [string, unknown][] = [];
  const drive = (id: string, v?: unknown) => void seen.push([id, v]);
  const at = (look: "camera" | "free") => {
    const s = fixture();
    s.model!.studio = { tier: "live", tool: "move", look };
    return s;
  };
  const { root } = recorder();
  await root.render(
    <ViewerPanel state={at("camera")} actions={{ ...actions, drive }} />,
  );
  let nodes = root.inspect().nodes;
  // No 3D group in the bar, no Light panel, no return control on the shot
  // (the one 3D control in the bar is the preview pop-up, tested below).
  for (const id of [
    "viewer.studio",
    "viewer.studio.tool",
    "viewer.studio.look",
    "viewer.studio.lightPanel",
    "viewer.studio.viewCamera",
  ])
    expect(nodes.some((n) => n.props.id === id)).toBe(false);
  await root.dispose();
  // Focus has no bar (no Camera | Viewport): one control returns.
  const focused = at("free");
  focused.host.presentation = "Focus";
  const { root: free } = recorder();
  await free.render(
    <ViewerPanel state={focused} actions={{ ...actions, drive }} />,
  );
  nodes = free.inspect().nodes;
  const ret = nodes.find((n) => n.props.id === "viewer.studio.viewCamera")!;
  expect(ret).toBeDefined();
  expect(ret.props.label).toBe("View camera");
  const box = nodes.find((n) => n.props.id === "viewer.studio.return")!;
  const style = box.props.style as Record<string, unknown>;
  expect(style.left).toBeDefined();
  expect(style.top).toBeDefined();
  expect(style.bottom).toBeUndefined();
  expect(nodes.some((n) => n.text === "Return to Camera")).toBe(false);
  // The zoom slot names the editor view.
  expect(nodes.find((n) => n.props.id === "viewer.zoom")!.props.label).toBe(
    "Editor View",
  );
  await free.drive(ret.id, "click", {});
  expect(seen).toEqual([["viewer.studio.look", "camera"]]);
  await free.dispose();
});

test("the viewer keeps channel controls without a 3D preview selector", async () => {
  for (const tier of ["refine", "live", "fast"] as const) {
    const s = fixture();
    s.model!.studio = { tier, tool: "move", look: "camera", hasScene: true };
    const { root } = recorder();
    await root.render(<ViewerPanel state={s} actions={actions} />);
    const ids = root.inspect().nodes.map((n) => n.props.id);
    expect(ids).not.toContain("viewer.studio.tier");
    expect(ids).toContain("viewer.channels");
    await root.dispose();
  }
});

test("Camera | Viewport leads the bar: it switches the shot and the scene, and hides without a scene", async () => {
  const seen: [string, unknown][] = [];
  const drive = (id: string, v?: unknown) => void seen.push([id, v]);
  const segment = (nodes: { props: Record<string, unknown> }[], label: string) =>
    nodes.find((n) => n.props.role === "radio" && n.props.label === label)!;
  const s = fixture();
  s.model!.studio = { tier: "fast", tool: "move", look: "camera" };
  const { root } = recorder();
  await root.render(<ViewerPanel state={s} actions={{ ...actions, drive }} />);
  let nodes = root.inspect().nodes;
  const ids = nodes.map((n) => String(n.props.id));
  expect(ids.indexOf("viewer.dimension")).toBeGreaterThanOrEqual(0);
  expect(ids.indexOf("viewer.dimension")).toBeLessThan(ids.indexOf("viewer.channels"));
  expect(segment(nodes, "Camera").props["aria-checked"]).toBe(true);
  expect(segment(nodes, "Viewport").props.disabled).toBeFalsy();
  await root.drive((segment(nodes, "Viewport") as unknown as { id: number }).id, "click", {});
  await root.dispose();
  // In the scene: Viewport is on, and the bar replaces the floating View camera.
  s.model!.studio = { tier: "fast", tool: "move", look: "free" };
  const { root: scene } = recorder();
  await scene.render(<ViewerPanel state={s} actions={{ ...actions, drive }} />);
  nodes = scene.inspect().nodes;
  expect(segment(nodes, "Viewport").props["aria-checked"]).toBe(true);
  expect(nodes.some((n) => n.props.id === "viewer.studio.viewCamera")).toBe(false);
  await scene.drive((segment(nodes, "Camera") as unknown as { id: number }).id, "click", {});
  expect(seen).toEqual([
    ["viewer.studio.look", "free"],
    ["viewer.studio.look", "camera"],
  ]);
  await scene.dispose();
  // Adding and deleting the last 3D layer updates the same mounted bar.
  const { root: flat } = recorder();
  const state = fixture();
  await flat.render(<ViewerPanel state={state} actions={{ ...actions, drive }} />);
  expect(flat.inspect().nodes.some((n) => n.props.id === "viewer.dimension")).toBe(false);
  state.model!.studio = { tier: "fast", tool: "move", look: "camera" };
  await flat.render(<ViewerPanel state={state} actions={{ ...actions, drive }} />);
  expect(flat.inspect().nodes.some((n) => n.props.id === "viewer.dimension")).toBe(true);
  delete state.model!.studio;
  await flat.render(<ViewerPanel state={state} actions={{ ...actions, drive }} />);
  expect(flat.inspect().nodes.some((n) => n.props.id === "viewer.dimension")).toBe(false);
  await flat.dispose();
});

test("nested composition breadcrumbs navigate ancestors and retain the way back down", async () => {
  const seen: [string, unknown][] = [];
  const state = fixture();
  state.model!.compositions = [
    { id: "main", name: "Main", parents: [] },
    { id: "logo", name: "Logo", parents: ["main"] },
    { id: "spinner", name: "Spinner", parents: ["logo"] },
  ];
  state.model!.composition = "logo";
  state.model!.trail = { ids: ["main", "logo", "spinner"], index: 1 };
  const { root, commits } = recorder();
  await root.render(<ViewerPanel state={state} actions={{ ...actions, drive: (id, argument) => { seen.push([id, argument]); } }} />);
  const nodes = root.inspect().nodes;
  expect(nodes.find(n => n.props.id === "viewer.path")?.props.label).toBe("Composition path");
  for (const id of ["main", "spinner"]) {
    const crumb = nodes.find(n => n.props.id === `viewer.crumb.${id}`)!;
    expect(crumb).toBeDefined();
    await root.drive(crumb.id, "click", {});
  }
  expect(seen).toEqual([["viewer.composition.open", "main"], ["viewer.composition.open", "spinner"]]);
  const report = replay(commits).at(-1);
  expect(report.accepted).toBe(true);
  expect(report.wireDiagnostics).toEqual([]);
  expect(report.focusOrder.map((id: number) => report.nodes[id].props.id)).not.toContain("viewer.crumb.logo");
  await root.dispose();
});

test("long composition and group names clip independently and keep their full titles", async () => {
  const state = fixture();
  const m = state.model!;
  m.studio = { tier: "fast", tool: "move", look: "camera" };
  m.compositions = [
    { id: "main", name: "01 • Opening shot • Before and after", parents: [] },
    { id: "detail", name: "02 • Close up • Alternate version", parents: ["main"] },
  ];
  const { root, commits } = recorder();
  for (const [index, nested] of [[0, false], [1, false], [1, true]] as const) {
    m.trail = { ids: ["main", "detail"], index };
    m.composition = m.trail.ids[index]!;
    m.focusedGroups = !nested ? [] : [
      { id: "art", name: "Illustration and background shapes" },
      { id: "lines", name: "Fine outlines and shadows" },
    ];
    await root.render(<ViewerPanel state={state} actions={actions} />);
    const nodes = root.inspect().nodes;
    const path = nodes.find((n) => n.props.id === "viewer.path")!;
    expect(path.props.style).toMatchObject({ minWidth: 0, overflow: "hidden" });
    const crumbs = nodes.filter((n) =>
      /^viewer\.(crumb|group)\./.test(String(n.props.id)),
    );
    expect(crumbs).toHaveLength(2 + m.focusedGroups.length);
    for (const { id, props } of crumbs) {
      // The path assigns space directly to each label and separator.
      expect(path.children).toContain(id);
      expect(props.style).toMatchObject({
        flexShrink: 1,
        overflow: "hidden",
        whiteSpace: "nowrap",
        textOverflow: "ellipsis",
      });
      expect(props.title).toBe(props.label);
    }
  }
  for (const frame of replay(commits)) {
    expect(frame.accepted).toBe(true);
    expect(frame.wireDiagnostics).toEqual([]);
    for (const appearance of frame.appearances)
      expect(appearance.diagnostics).toEqual([]);
  }
  await root.dispose();
});

test("docked viewer owns composition tabs, switching, close and add", async () => {
  const state = fixture();
  state.host.transport = null;
  const comps = [{ id:"main", name:"Main", parents:[] }, { id:"loop", name:"Loop", parents:["main"] }];
  const { root, commits } = recorder();
  const seen: unknown[] = [];
  const controls: ViewerActions = {
    ...actions, tabMenu: async id => id === "main" ? "new" : "settings", tabSettings: id => seen.push(["settings",id]),
    command: command => seen.push(command), drive: (id,arg) => seen.push([id,arg]),
  };
  for (const comp of comps)
    await root.render(<ViewerPanel state={{...state, model:{...state.model!, composition:comp.id, name:comp.name, compositions:comps}}} actions={controls}/>);
  const find = (id: string) => root.inspect().nodes.find(n=>n.props.id===id)!;
  expect(find("viewer.path")).toBeUndefined();
  expect(find("timeline:tab:loop").props["aria-selected"]).toBe(true);
  await root.drive(find("timeline:tab:main").id, "click", {});
  await root.drive(find("timeline:tab:main").id,"pointerdown",{button:2});
  await root.drive(find("timeline:tab:loop").id,"pointerdown",{button:2});
  await root.drive(find("timeline:tab-close:main").id,"click",{});
  expect(find("timeline:tab:main")).toBeUndefined();
  expect(seen).toEqual([["viewer.composition.open","main"],"newComposition",["settings","loop"]]);
  const result = replay(commits).at(-1);
  expect(result.accepted).toBe(true);
  for (const appearance of result.appearances) expect(appearance.diagnostics).toEqual([]);
  await root.dispose();
});
