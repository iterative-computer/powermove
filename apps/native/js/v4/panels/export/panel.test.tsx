import { expect, test } from "bun:test";
import {
  createRoot,
  type Commit,
  type SurfaceRoot,
  type EventDetail,
} from "../../src";
import { fixture, initial } from "./fixtures";
import { ExportSheet, workAreaLabel } from "./panel";
import type { ExportSnapshot } from "./model";
import { changes, read } from "../../test/reader";
import { replay } from "./test/wire";

async function mounted(seed = initial(), queue = false) {
  const f = fixture(seed);
  f.model.open = true;
  if (queue) f.model.showQueue();
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  await root.render(<ExportSheet model={f.model} anchor={0} />);
  return { ...f, root, commits };
}
function named(root: SurfaceRoot, name: string) {
  const n = [...root.host.nodes.values()].find((n) => n.props.id === name);
  if (!n) throw new Error(`missing ${name}`);
  return n;
}
async function event(
  root: SurfaceRoot,
  id: number,
  type: string,
  detail: EventDetail = {},
) {
  await root.dispatch(
    {
      revision: root.inspect().revision,
      target: id,
      preventDefault: true,
      deliveries: [{ id, capture: false }],
    },
    type,
    detail,
  );
}
function check(rows: ReturnType<typeof replay>) {
  for (const row of rows) {
    expect(row.accepted).toBe(true);
    expect(row.diagnostics).toEqual([]);
    expect(row.wireDiagnostics).toEqual([]);
    expect(row.ax).toHaveLength(Object.keys(row.nodes).length);
  }
  return rows.at(-1)!;
}
async function click(root: SurfaceRoot, id: string) {
  await event(root, named(root, id).id, "click");
  await root.flush();
}
async function reading(configure: (s: ExportSnapshot) => void = () => {}, advanced = false) {
  const s = initial();
  configure(s);
  const f = await mounted(s);
  if (advanced) await click(f.root,"export.rendering");
  const now = read(f.commits);
  await f.root.dispose();
  return now;
}
const ready = await reading();

test("a video export, ready to start", () => {
  expect(ready.lines).toEqual([
    "Dialog \"Export\"",
    "Button \"Close export\" (Close)",
    "GenericContainer \"Output file and range\"",
    "Group \"Destination\"",
    "\"Launch Film.mp4\"",
    "\"Choose a destination\"",
    "Button \"Choose…\"",
    "Group \"Range\" (Export the work area or the whole composition.)",
    "ComboBox \"Range\" = \"Work area\" (Export the work area or the whole composition.): Work area | Full composition",
    "Status \"300 frames · 10 s · 1920×1080\"",
    "RadioGroup \"Export type\" (MP4, WebM or ProRes for delivery and editing.)",
    "RadioButton \"Video\" on",
    "RadioButton \"Images\" off",
    "RadioButton \"Project\" off",
    "Group \"Export options\"",
    "Group \"Preset\" (Load a set of export settings you saved earlier.)",
    "ComboBox \"Saved Preset\" = \"Custom\" (Load a set of export settings you saved earlier.): Custom",
    "Button \"Save as Preset\"",
    "Group \"Output\"",
    "Group \"Format\" (Container and codec of the exported file.)",
    "ComboBox \"Format\" = \"MP4 · H.264 or HEVC\" (Container and codec of the exported file.): QuickTime · ProRes | MP4 · H.264 or HEVC | WebM · VP9",
    "Group \"Quality\" (Video bitrate used for video exports.)",
    "ComboBox \"Quality\" = \"High · 16 Mbps\" (Video bitrate used for video exports.): Draft · 4 Mbps | Social · 8 Mbps | High · 16 Mbps | Max · 40 Mbps",
    "Group \"Resolution\" (Rendered size relative to the composition, or any pixel size.)",
    "ComboBox \"Resolution\" = \"Full · 1920×1080\" (Rendered size relative to the composition, or any pixel size.): Half · 960×540 | Full · 1920×1080 | 2× · 3840×2160 | Custom size…",
    "Group \"Frame Rate\" (Frames written per second of exported video.)",
    "ComboBox \"Frame Rate\" = \"30 fps\" (Frames written per second of exported video.): 23.976 fps | 24 fps | 25 fps | 29.97 fps | 30 fps | 50 fps | 59.94 fps | 60 fps",
    "Group \"Include Audio\" (Mix composition audio into the video.)",
    "Switch \"Include Audio\" on (Mix composition audio into the video.)",
    "Button \"Rendering\" (Rendering options)",
    "\"Rec.709 ›\"",
    "\"Rec.709\"",
    "\" \"",
    "\"›\"",
    "Group \"Export actions\"",
    "Button \"Queue\" off (Show queue and history)",
    "Button \"Add to Queue\"",
    "Button \"Export\"",
  ]);
});

test.each<[string, (s: ExportSnapshot) => void, string[]]>([
  [
    "a format this Mac cannot write",
    (s) => {
      s.capabilities.mp4 = {
        available: false,
        reason: "H.264 MP4 export is unavailable on this Mac",
      };
    },
    [
      "- Status \"300 frames · 10 s · 1920×1080\"",
      "+ Status \"H.264 MP4 export is unavailable on this Mac\"",
      "~ ComboBox \"Format\" = \"MP4 · H.264 or HEVC\" (Container and codec of the exported file.): QuickTime · ProRes | MP4 · H.264 or HEVC (disabled) | WebM · VP9",
      "~ Button \"Add to Queue\" disabled",
      "~ Button \"Export\" disabled",
    ],
  ],
  [
    "no audio and no work area",
    (s) => {
      s.project!.hasAudio = false;
      s.project!.hasWorkArea = false;
    },
    [
      "~ ComboBox \"Range\" = \"Work area · not set\" (Export the work area or the whole composition.): Work area · not set | Full composition",
      "~ Group \"Include Audio\" (No audio layers in this project.)",
      "~ Switch \"Include Audio\" on disabled (No audio layers in this project.)",
    ],
  ],
  [
    "ProRes with a transparent background",
    (s) => {
      s.options.format = "prores";
      s.options.alpha = true;
    },
    [
      "- \"Launch Film.mp4\"",
      "+ \"Launch Film.mov\"",
      "- Group \"Quality\"",
      "- ComboBox \"Quality\"",
      "~ ComboBox \"Format\" = \"QuickTime · ProRes\" (Container and codec of the exported file.)",
      "+ Group \"Profile\" (422 HQ for editing and delivery, 4444 to keep transparency.)",
      "+ ComboBox \"Profile\" = \"ProRes 4444\" (422 HQ for editing and delivery, 4444 to keep transparency.): ProRes 422 Proxy | ProRes 422 LT | ProRes 422 | ProRes 422 HQ | ProRes 4444 | ProRes 4444 XQ",
    ],
  ],
  [
    "WebM",
    (s) => {
      s.options.format = "webm";
    },
    [
      "- \"Launch Film.mp4\"",
      "+ \"Launch Film.webm\"",
      "~ ComboBox \"Format\" = \"WebM · VP9\" (Container and codec of the exported file.)",
      "- \"Rec.709 ›\"",
      "- \"Rec.709\"",
      "+ \"Options ›\"",
      "+ \"Options\"",
    ],
  ],
  [
    "a PNG sequence",
    (s) => {
      s.options.format = "png";
    },
    [
      "- \"Launch Film.mp4\"",
      "+ \"Launch Film.png\"",
      "~ RadioGroup \"Export type\" (A single frame, or every frame as a PNG sequence.)",
      "~ RadioButton \"Video\" off",
      "~ RadioButton \"Images\" on",
      "- Group \"Quality\"",
      "- ComboBox \"Quality\"",
      "~ ComboBox \"Format\" = \"PNG sequence\" (Container and codec of the exported file.): PNG sequence | Still frame (PNG)",
      "+ Group \"Depth\" (16-bit keeps smooth gradients for grading and compositing.)",
      "+ ComboBox \"Depth\" = \"8-bit\" (16-bit keeps smooth gradients for grading and compositing.): 8-bit | 16-bit",
      "- Group \"Include Audio\"",
      "- Switch \"Include Audio\"",
      "+ Group \"Transparent Background\" (Keep the background see-through, with straight alpha.)",
      "+ Switch \"Transparent Background\" off (Keep the background see-through, with straight alpha.)",
      "+ Group \"Motion Blur\" (Render motion blur for moving layers.)",
      "+ Switch \"Motion Blur\" on (Render motion blur for moving layers.)",
      "+ Group \"Use Proxies (Draft)\" (Read proxy media where it exists, for a quick draft. Otherwise exports always read originals.)",
      "+ Switch \"Use Proxies (Draft)\" off (Read proxy media where it exists, for a quick draft. Otherwise exports always read originals.)",
      "- \"Rec.709 ›\"",
      "- \"Rec.709\"",
      "+ \"Options ›\"",
      "+ \"Options\"",
    ],
  ],
  [
    "no captions layer",
    (s) => {
      s.project!.captionLayers = 0;
    },
    [
      "- Group \"Captions\"",
      "- Group \"Burn In Captions\"",
      "- Switch \"Burn In Captions\"",
      "- Group \"Caption File\"",
      "- ComboBox \"Caption File\"",
    ],
  ],
  [
    "two captions layers",
    (s) => {
      s.project!.captionLayers = 2;
    },
    [
      "~ Group \"Caption File\" (Also write one subtitle file per captions layer beside the video.)",
      "~ ComboBox \"Caption File\" = \"None\" (Also write one subtitle file per captions layer beside the video.)",
    ],
  ],
  [
    "a custom size",
    (s) => {
      s.options.scale = "custom";
    },
    [
      "~ ComboBox \"Resolution\" = \"Custom size…\" (Rendered size relative to the composition, or any pixel size.)",
      "+ Group \"Size\" (Exact pixel size to render; keeps the composition aspect.)",
      "+ NumberInput \"Width\" = \"1920 pixels\" (Exact pixel size to render; keeps the composition aspect.)",
      "+ NumberInput \"Height\" = \"1080 pixels\" (Exact pixel size to render; keeps the composition aspect.)",
    ],
  ],
  [
    "a size too large to render",
    (s) => {
      s.options.scale = "custom";
      s.options.width = 8193;
    },
    [
      "~ ComboBox \"Resolution\" = \"Custom size…\" (Rendered size relative to the composition, or any pixel size.)",
      "+ Group \"Size\" (Exact pixel size to render; keeps the composition aspect.)",
      "+ NumberInput \"Width\" = \"8193 pixels\" (Exact pixel size to render; keeps the composition aspect.)",
      "+ NumberInput \"Height\" = \"1080 pixels\" (Exact pixel size to render; keeps the composition aspect.)",
      "+ Status \"Enter a size from 16 to 8192 px.\"",
      "~ Button \"Add to Queue\" disabled",
      "~ Button \"Export\" disabled",
    ],
  ],
  [
    "an export that just finished",
    (s) => {
      s.run = { phase: "done", path: "fixture.mp4" };
    },
    [
      "Dialog \"Export\"",
      "Heading \"Export complete\"",
      "Button \"Close export\" (Close)",
      "Status \"Export complete\"",
      "\"fixture.mp4\"",
      "ProgressIndicator \"Export progress\" = \"1\"",
      "\"Saved\"",
      "Group \"Export actions\"",
      "Button \"Queue\" off (Show queue and history)",
      "Button \"Show in Finder\"",
      "Button \"Done\"",
    ],
  ],
 ])("%s changes only what it must", async (name, configure, expected) => {
  const advanced = name.includes("captions");
  const current = await reading(configure, advanced);
  if (name === "an export that just finished") expect(current.lines).toEqual(expected);
  else expect(changes(advanced ? await reading(undefined,true) : ready, current)).toEqual(expected);
});
test("a still frame asks for nothing that needs time", async () => {
  const still = await reading((s) => {
    s.options.format = "still";
    s.project!.summary = "1920×1080 · frame at 00:00:00:00";
  });
  expect(still.lines).toContain("ComboBox \"Format\" = \"Still frame (PNG)\" (Container and codec of the exported file.): PNG sequence | Still frame (PNG)");
  expect(still.lines).toContain('Status "1920×1080 · frame at 00:00:00:00"');
  expect(still.tabStops).toEqual([
    "Close export",
    "Choose…",
    "Images",
    "Saved Preset",
    "Save as Preset",
    "Format",
    "Depth",
    "Resolution",
    "Transparent Background",
    "Motion Blur",
    "Rendering",
    "Queue",
    "Add to Queue",
    "Export",
  ]);
});

test("a project export offers only where to put the file", async () => {
  const project = await reading((s) => {
    s.options.format = "json";
    s.project!.summary = "Launch Film.pmv";
  });
  expect(project.lines).toEqual([
    "Dialog \"Export\"",
    "Button \"Close export\" (Close)",
    "GenericContainer \"Output file and range\"",
    "Group \"Destination\"",
    "\"Launch Film.pmv\"",
    "\"Choose a destination\"",
    "Button \"Choose…\"",
    "Status \"Launch Film.pmv\"",
    "RadioGroup \"Export type\" (An editable .pmv with every layer and its media.)",
    "RadioButton \"Video\" off",
    "RadioButton \"Images\" off",
    "RadioButton \"Project\" on",
    "Group \"Export options\"",
    "Group \"Output\"",
    "Group \"Format\" (Container and codec of the exported file.)",
    "ComboBox \"Format\" = \"Project file (.pmv)\" (Container and codec of the exported file.): Project file (.pmv)",
    "\"Keep every layer editable\"",
    "\"Save a portable Powermove project with its media, effects, keyframes and composition settings.\"",
    "Group \"Export actions\"",
    "Button \"Queue\" off (Show queue and history)",
    "Button \"Add to Queue\"",
    "Button \"Export\"",
  ]);
});

test("while the destination is chosen, every field waits", async () => {
  const choosing = await reading((s) => {
    s.run = { phase: "choosingDestination" };
  });
  expect(choosing.lines.slice(-4)).toEqual([
    'ProgressIndicator "Export in progress"',
    '"Queue"',
    'Button "Add to Queue" disabled',
    'Button "Export" disabled',
  ]);
  expect(choosing.tabStops).toEqual(["Queue"]);
});

test("a failed export shows the error and offers to try again", async () => {
  const failed = await reading((s) => {
    s.run = {
      phase: "failed",
      message: "Reconnect the source and try again.",
    };
  });
  expect(failed.lines).toEqual([
    "Dialog \"Export\"",
    "Heading \"Export failed\"",
    "Button \"Close export\" (Close)",
    "Status \"Export failed\"",
    "\"Launch Film.mp4\"",
    "\"Reconnect the source and try again.\"",
    "Group \"Export actions\"",
    "Button \"Queue\" off (Show queue and history)",
    "Button \"Close\"",
    "Button \"Try Again\"",
  ]);
  expect(failed.tabStops).toEqual([
    "Close export",
    "Queue",
    "Close",
    "Try Again",
  ]);
});

const RUNNING = (heading:string, message:string, value="", cancel='"Cancel Export"') => [
  'Dialog "Export"',
  `Heading "${heading}"`,
  'Button "Close export" (Close)',
  'Group "Current export"',
  'GenericContainer "Frame last exported"',
  '"Launch Film.mp4"',
  `ProgressIndicator "Export progress"${value}`,
  JSON.stringify(message),
  'Group "Export actions"',
  'Button "Queue" off (Show queue and history)',
  `ProgressIndicator "Export in progress"${value}`,
  '"Queue"',
  `Button ${cancel}`,
  'Button "Hide"',
];
test.each<[ExportSnapshot["run"], string[]]>([
  [{ phase: "preparing" }, RUNNING("Exporting","Preparing…")],
  [{ phase:"rendering", frame:120,total:300,elapsed:2,eta:120,preview:"fixture:frame" },
    RUNNING("Exporting  40%","Frame 120 of 300  ·  About 2 min left",' = "0.4"')],
  [{ phase:"checking",frame:2,total:300,elapsed:8 }, RUNNING("Checking file","Frame 2 of 300",' = "1"')],
  [{ phase: "finishing" }, RUNNING("Finishing…","Finishing…",' = "1"')],
  [{ phase: "cancelling" }, RUNNING("Cancelling…","Cancelling…","",'"Cancelling…" disabled')],
])("a running export shows its progress and Cancel: %p", async (run, lines) => {
  const now = await reading((s) => {
    s.run = run;
  });
  expect(now.lines).toEqual(lines);
});

test("there is no sheet without a project or after a cancelled export", async () => {
  const closed: ((s: ExportSnapshot) => void)[] = [
    (s) => (s.project = null),
    (s) => (s.run = { phase: "cancelled" }),
  ];
  for (const configure of closed)
    expect((await reading(configure)).lines).toEqual([]);
});
test("hover and focus are the system's: the sheet itself does not change", async () => {
  const f = await mounted();
  const before = check(replay(f.commits));
  const segment = [...f.root.host.nodes.values()].find(
    (n) => n.props.role === "radio" && n.props.label === "Video",
  )!;
  await event(f.root, segment.id, "pointermove");
  await event(f.root, segment.id, "focus");
  await f.root.flush();
  const after = check(replay(f.commits, {}, segment.id));
  expect(after.nodes).toEqual(before.nodes);
  const order = after.focusOrder.map((id: number) => after.nodes[id].props.id);
  // Focus follows the output form, then advanced controls and the pinned actions.
  expect(
    order.filter((id: string) =>
      [
        "export.format",
        "export.quality",
        "export.range",
        "export.scale",
        "export.fps",
        "export.destination.choose",
      ].includes(id),
    ),
  ).toEqual([
    "export.destination.choose",
    "export.range",
    "export.format",
    "export.quality",
    "export.scale",
    "export.fps",
  ]);
  expect(order.slice(-3)).toEqual([
    "export.queue.open",
    "export.queue.add",
    "export.start",
  ]);
  expect(after.ax.find((n: any) => n.id === segment.id)).toMatchObject({
    role: "RadioButton",
    label: "Video",
    toggled: "Some(True)",
  });
  await f.root.dispose();
});
test("all 16 scheme/accessibility combinations pass real native validation", async () => {
  const f = await mounted();
  for (let mask = 0; mask < 16; mask++)
    check(
      replay(f.commits, {
        light: !!(mask & 1),
        contrast: !!(mask & 2),
        transparency: !!(mask & 4),
        motion: !!(mask & 8),
      }),
    );
  await f.root.dispose();
});
test("a kind's page shows on the click; its plan is asked for after", async () => {
  const f = await mounted();
  const project = [...f.root.host.nodes.values()].find(
    (n) => n.props.role === "radio" && n.props.label === "Project",
  )!;
  const asked = () =>
    f.requests.filter(
      (r) =>
        r.operation.type === "command" && r.operation.command === "export.plan",
    ).length;
  const before = asked();
  const shown = f.commits.length;
  await event(f.root, project.id, "click");
  await f.root.flush();
  // The Project page is committed before any planning starts.
  expect(f.model.kind).toBe("project");
  expect(f.commits.length).toBeGreaterThan(shown);
  expect(asked()).toBe(before);
  await new Promise((r) => setTimeout(r, 0));
  await f.root.flush();
  expect(asked()).toBe(before + 1);
  await f.root.dispose();
});
test("Project extensions start checked, show sizes, and can be left out", async () => {
  const seed = initial();
  seed.options.format = "json";
  seed.bindings.includeExtensions = "fixture:export:includeExtensions";
  seed.extensions = [
    {
      id: "toy",
      name: "Toy Tint",
      version: "1.0.0",
      bytes: 6144,
      status: "included",
    },
    {
      id: "store-demo",
      name: "Store Demo",
      version: "2.0.0",
      bytes: 0,
      status: "storeOnly",
      storeId: "store-fixture",
    },
  ];
  const f = await mounted(seed);
  const checkbox = named(f.root, "export.includeExtensions");
  expect(checkbox.props["aria-checked"]).toBe(true);
  const disclosure = [...f.root.host.nodes.values()].find(
    (n) =>
      n.props.label === "Includes 1 extension needed to render" &&
      n.props["aria-expanded"] === false,
  )!;
  expect(disclosure.props.metadata).toEqual({ pmKit: { alwaysShowChevron: true } });
  await event(f.root, disclosure.id, "click");
  await f.root.flush();
  expect(f.root.host.nodes.get(disclosure.id)?.props["aria-expanded"]).toBe(true);
  expect(
    f.commits.some((commit) =>
      commit.ops.some((op) => op.op === "setText" && op.text === "6 KB"),
    ),
  ).toBe(true);
  await event(f.root, checkbox.id, "change", { value: false });
  await f.root.flush();
  expect(f.model.options.includeExtensions).toBe(false);
  check(replay(f.commits));
  await f.root.dispose();
});
test("keyboard kind navigation and popup/checkbox interactions reach the model and host planner", async () => {
  const f = await mounted();
  const video = [...f.root.host.nodes.values()].find(
    (n) => n.props.role === "radio" && n.props.label === "Video",
  )!;
  await event(f.root, video.id, "keydown", { key: "ArrowRight" });
  await f.root.flush();
  // Worker command acknowledgements finish outside native input dispatch.
  await new Promise((r) => setTimeout(r, 0));
  await f.root.flush();
  expect(f.model.options.format).toBe("still");
  expect(named(f.root, "export.start").props.label).toBe("Export");
  await event(f.root, named(f.root, "export.format").id, "change", {
    value: "png",
  });
  await new Promise((r) => setTimeout(r, 0));
  await f.root.flush();
  expect(f.model.options.format).toBe("png");
  await event(f.root, named(f.root, "export.alpha").id, "change", {
    value: true,
  });
  await new Promise((r) => setTimeout(r, 0));
  await f.root.flush();
  expect(f.model.options.alpha).toBe(true);
  check(replay(f.commits));
  await f.root.dispose();
});
test("Return in preset field saves without starting export; Save joins focus order when named", async () => {
  const f = await mounted();
  await click(f.root,"export.preset.toggle");
  // The protocol's key filter has no modifier predicates. Suppressing '.' at
  // sheet scope would prevent ordinary periods in the preset name field.
  const sheet = named(f.root, "export.sheet");
  const listeners = f.commits
    .flatMap((c) => c.ops)
    .find((op) => op.op === "setListeners" && op.id === sheet.id);
  if (!listeners || listeners.op !== "setListeners")
    throw new Error("missing sheet listeners");
  expect(listeners.flags.keydown.keys).not.toContain(".");
  await event(f.root, named(f.root, "export.presetName").id, "input", {
    value: "Delivery",
  });
  await f.root.flush();
  let row = check(replay(f.commits));
  expect(
    row.focusOrder.map((id: number) => row.nodes[id].props.id).filter((id:string) =>
      ["export.presetName","export.savePreset","export.queue.open","export.queue.add","export.start"].includes(id)),
  ).toEqual([
    "export.presetName",
    "export.savePreset",
    "export.queue.open",
    "export.queue.add",
    "export.start",
  ]);
  await event(f.root, named(f.root, "export.presetName").id, "keydown", {
    key: "Enter",
  });
  await new Promise((r) => setTimeout(r, 0));
  await f.root.flush();
  expect(f.model.state.presets).toHaveLength(1);
  expect(f.model.state.run.phase).toBe("idle");
  row = check(replay(f.commits));
  expect(row.nodes[named(f.root, "export.preset").id].props.value).toBe(
    "fixture-preset-1",
  );
  await f.root.dispose();
});
test("accessibility exposes dialog, exact control labels, units and actual progress; unsupported announcements remain explicit gaps", async () => {
  const s = initial();
  s.options.scale = "custom";
  const f = await mounted(s);
  const row = check(replay(f.commits));
  expect(
    row.ax.find((n: any) => n.id === named(f.root, "export.sheet").id),
  ).toMatchObject({ role: "Dialog", label: "Export" });
  expect(
    row.ax.find((n: any) => n.id === named(f.root, "export.width").id),
  ).toMatchObject({
    role: "NumberInput",
    label: "Width",
    value: "1920 pixels",
  });
  expect(
    row.ax.find((n: any) => n.id === named(f.root, "export.audio").id),
  ).toMatchObject({ role: "Switch", label: "Include Audio" });
  await f.root.dispose();
  s.run = { phase: "rendering", frame: 120, total: 300, elapsed: 2, eta: 120 };
  const g = await mounted(s);
  const progress = named(g.root, "export.progress");
  const native = check(replay(g.commits));
  expect(native.ax.find((n: any) => n.id === progress.id)).toMatchObject({
    role: "ProgressIndicator",
    label: "Export progress",
    numericValue: 0.4,
  });
  expect(progress.props.metadata).toMatchObject({
    export: { valueDescription: "40 percent, frame 120 of 300" },
  });
  expect(progress.props.metadata).not.toHaveProperty("pmKit.queueProgress");
  const queueIndicator = named(g.root, "export.queue.indicator");
  expect(queueIndicator.props.metadata).toMatchObject({
    pmKit: { queueProgress: "ring" },
  });
  expect(native.ax.find((n: any) => n.id === queueIndicator.id)).toMatchObject({
    role: "ProgressIndicator",
    label: "Export in progress",
    numericValue: 0.4,
  });
  await g.root.dispose();
});
test("drag/drop, multi-select and 60k rows are N/A; the sheet declares no list or drag listeners", async () => {
  const f = await mounted();
  const nodes = [...f.root.host.nodes.values()];
  expect(nodes.some((n) => n.type === "virtual-list")).toBe(false);
  // Both columns scroll independently of the footer.
  expect(
    nodes.filter((n) => n.type === "scroll").map((n) => n.props.id),
  ).toEqual(["export.delivery","export.options"]);
  expect(JSON.stringify(f.commits)).not.toMatch(
    /dragstart|dragover|drop|multiselect/,
  );
  await f.root.dispose();
});

test("toolbar trigger opens progress during a job and disables without a project", async () => {
  const { ExportButton } = await import("./trigger");
  for (const [state, disabled, tooltip] of [
    [initial(), false, "Export (⌘E)"],
    [{ ...initial(), project: null }, true, "Export (⌘E)"],
    [
      { ...initial(), run: { phase: "preparing" } },
      false,
      "View export progress",
    ],
  ] as const) {
    const f = fixture(state as ExportSnapshot);
    const commits: Commit[] = [];
    const root = createRoot(async (c) => {
      commits.push(c);
      return { accepted: true, revision: c.baseRevision + 1 };
    });
    await root.render(<ExportButton model={f.model} />);
    expect(named(root, "export.toolbar").props).toMatchObject({
      label: "Export",
      disabled,
      title: tooltip,
    });
    check(replay(commits));
    await root.dispose();
  }
});
test("offline refusal offers Export Without Them; only the person's click sends it", async () => {
  const s = initial();
  s.run = {
    phase: "failed",
    message:
      "1 clip is offline: Interview. Relink the originals, or export without them.",
    offline: true,
  };
  const f = await mounted(s);
  const without = named(f.root, "export.without");
  expect(without.props.label).toBe("Export Without Them");
  // Try Again stays the default; leaving clips out is never the Return key.
  expect(
    (
      named(f.root, "export.retry").props.metadata as {
        pmKit: { buttonRole: string };
      }
    ).pmKit.buttonRole,
  ).toBe("default");
  expect(
    (without.props.metadata as { pmKit: { buttonRole: string } }).pmKit
      .buttonRole,
  ).toBe("normal");
  expect(
    f.requests.some((r) => JSON.stringify(r).includes("export.without")),
  ).toBe(false);
  await event(f.root, without.id, "click");
  await f.root.flush();
  expect(
    f.requests.some((r) => JSON.stringify(r).includes("export.without")),
  ).toBe(true);
  expect(f.model.state.run.phase).toBe("preparing");
  await f.root.dispose();
  // Any other failure has no such choice.
  const plain = initial();
  plain.run = { phase: "failed", message: "The disk is full." };
  const g = await mounted(plain);
  expect(
    [...g.root.host.nodes.values()].some(
      (n) => n.props.id === "export.without",
    ),
  ).toBe(false);
  await g.root.dispose();
});
test("a 3D export states its render time and offers High 3D quality and 75% size, with no old list of qualities", async () => {
  const s = initial();
  const project = s.project!;
  project.studio = {
    estimate: "12–60 min",
    state: "measured",
  };
  project.summary = "300 frames · 10 s · 1920×1080 · 3D render: 12–60 min";
  s.bindings.studioRender = "fixture:export:studioRender";
  s.bindings.studioReducedSize = "fixture:export:studioReducedSize";
  // Saved while there were presets: the settings still open.
  Object.assign(s.options, { studioQuality: "production" });
  const f = await mounted(s);
  await click(f.root,"export.rendering");
  expect(
    [...f.root.host.nodes.values()].some(
      (n) => n.props.id === "export.studioQuality",
    ),
  ).toBe(false);
  // The measured time has its own row and closes the footer line, semibold.
  expect(named(f.root, "export.studioTime").props.label).toBe(
    "Render time 12–60 min",
  );
  expect(named(f.root, "export.summary").props.label).toBe(project.summary);
  expect(
    (named(f.root, "export.studioTime").props.style as { fontWeight: unknown })
      .fontWeight,
  ).toEqual({ token: "typography.display_weight" });
  // High and Render at 75% Size are offered, and off unless chosen.
  const quality = named(f.root, "export.studioRender").props;
  expect(quality.label).toBe("3D Quality");
  expect(quality.value).toBe("fast");
  expect(quality.options).toEqual([
    { v: "fast", label: "Fast" },
    { v: "high", label: "High" },
  ]);
  expect(named(f.root, "export.studioReducedSize").props.value).toBe(false);
  await f.root.dispose();
});

test("a QuickTime export offers color tag, start timecode and audio format, each where it applies", async () => {
  const seed = initial();
  seed.options.format = "prores";
  seed.options.profile = "422hq";
  const f = await mounted(seed);
  await click(f.root,"export.rendering");
  const has = (id: string) =>
    [...f.root.host.nodes.values()].some((n) => n.props.id === id);
  for (const id of ["export.colorTag", "export.timecode", "export.audioCoding"])
    expect(has(id)).toBe(true);
  expect(named(f.root, "export.colorTag").props.label).toBe("Color Tag");
  expect(named(f.root, "export.timecode").props.label).toBe("Start Timecode");
  expect(named(f.root, "export.audioCoding").props.label).toBe("Audio Format");
  const settle = async () => {
    await new Promise((r) => setTimeout(r, 0));
    await f.root.flush();
  };
  await event(f.root, named(f.root, "export.colorTag").id, "change", {
    value: "rec709",
  });
  await settle();
  expect(f.model.options.colorTag).toBe("rec709");
  await event(f.root, named(f.root, "export.timecode").id, "input", {
    value: " 01:00:00:00 ",
  });
  await settle();
  expect(f.model.options.timecode).toBe("01:00:00:00");
  await event(f.root, named(f.root, "export.audioCoding").id, "change", {
    value: "pcmFloat",
  });
  await settle();
  expect(f.model.options.audioCoding).toBe("pcmFloat");
  // The audio format belongs to the sound: off, it leaves the sheet.
  await click(f.root,"export.rendering");
  await event(f.root, named(f.root, "export.audio").id, "change", {
    value: false,
  });
  await settle();
  expect(has("export.audioCoding")).toBe(false);
  // MP4 keeps the color tag; a timecode track and PCM are QuickTime's.
  await event(f.root, named(f.root, "export.format").id, "change", {
    value: "mp4",
  });
  await settle();
  await click(f.root,"export.rendering");
  expect(has("export.colorTag")).toBe(true);
  expect(has("export.timecode")).toBe(false);
  expect(has("export.audioCoding")).toBe(false);
  check(replay(f.commits));
  await f.root.dispose();
});
test("HDR delivery carries its own label: no color tag row", async () => {
  const seed = initial();
  seed.project!.hdr = true;
  seed.options.format = "prores";
  seed.options.dynamicRange = "pq";
  const f = await mounted(seed);
  await click(f.root,"export.rendering");
  const has = (id: string) =>
    [...f.root.host.nodes.values()].some((n) => n.props.id === id);
  expect(has("export.dynamicRange")).toBe(true);
  expect(has("export.colorTag")).toBe(false);
  await f.root.dispose();
});
test("the dynamic range opens on what the host chose: the project's Output", async () => {
  // The host opens the sheet with the project's Output as the dynamic range
  // (builtins models.rs export_snapshot); the row shows it chosen.
  const seed = initial();
  seed.project!.hdr = true;
  seed.options.format = "mp4";
  seed.options.dynamicRange = "hlg";
  const f = await mounted(seed);
  await click(f.root,"export.rendering");
  expect(f.model.options.dynamicRange).toBe("hlg");
  expect(named(f.root, "export.dynamicRange").props.value).toBe("hlg");
  await f.root.dispose();
});

test("queue shows progress, pending controls, failed history and completed Finder action", async () => {
  const seed = initial();
  seed.queue = [
    {
      id: 1,
      name: "Opening",
      format: "mp4",
      path: "/Exports/Opening.mp4",
      status: "Rendering",
      progress: 0.42,
      error: "",
    },
    {
      id: 2,
      name: "Logo",
      format: "prores",
      path: "/Exports/Logo.mov",
      status: "Pending",
      progress: 0,
      error: "",
    },
    {
      id: 3,
      name: "Yesterday",
      format: "mp4",
      path: "/Exports/Yesterday.mp4",
      status: "Done",
      progress: 1,
      error: "",
    },
    {
      id: 4,
      name: "Credits",
      format: "mp4",
      path: "/Exports/Credits.mp4",
      status: "Failed",
      progress: 0,
      error: "Missing media",
    },
  ];
  const f = await mounted(seed, true);
  expect(named(f.root, "queue.cancel.1")).toBeDefined();
  expect(named(f.root, "queue.cancel.2")).toBeDefined();
  expect(named(f.root, "queue.finder.3")).toBeDefined();
  expect(named(f.root, "queue.remove.4")).toBeDefined();
  expect([...f.root.host.nodes.values()].some((n) => n.props.id === "queue.retry.4")).toBe(false);
  expect(
    [...f.root.host.nodes.values()].some(
      (n) => n.props.id === "queue.remove.1",
    ),
  ).toBe(false);
  check(replay(f.commits));
  await f.root.dispose();
});

test("each queue status has exactly its inline actions, revealed on hover and keyboard focus", async () => {
  const seed = initial();
  seed.run = { phase: "rendering", frame: 42, total: 100, elapsed: 2 };
  seed.queue = (
    ["Pending", "Rendering", "Done", "Failed", "Cancelled"] as const
  ).map((status, index) => ({
    id: index + 1,
    name: `Job ${index + 1}`,
    format: "mp4",
    path: `/Exports/Job-${index + 1}.mp4`,
    status,
    progress: 0.42,
    error: "",
    finishedAt:
      status === "Done" || status === "Failed" || status === "Cancelled"
        ? 1700000000 + index
        : 0,
  }));
  const f = await mounted(seed, true);
  expect(named(f.root, "queue.time.5").textContent).not.toBe("");
  const expected = [
    ["moveUp", "moveDown", "cancel"],
    ["cancel"],
    ["finder", "remove"],
    ["remove"],
    ["remove"],
  ];
  for (const [index, actions] of expected.entries()) {
    const id = index + 1;
    const jobRow = named(f.root, `queue.job.${id}`);
    expect(jobRow.props.style).toMatchObject({
      height: { token: "metrics.export_job_row" },
    });
    for (const action of ["moveUp", "moveDown", "cancel", "retry", "finder", "remove"]) {
      const node = [...f.root.host.nodes.values()].find(
        (n) => n.props.id === `queue.${action}.${id}`,
      );
      expect(!!node).toBe(actions.includes(action));
      if (node) {
        expect(node.props.title).toBeTruthy();
        expect(node.props.label).toContain(`Job ${id}`);
        expect(node.parent?.props.style).toMatchObject({ opacity: 0 });
      }
    }
    await event(f.root, jobRow.id, "pointerenter");
    await f.root.flush();
    expect(
      named(f.root, `queue.${actions[0]}.${id}`).parent?.props.style,
    ).toMatchObject({ opacity: 1 });
    await event(f.root, jobRow.id, "pointerleave");
    await event(f.root, jobRow.id, "focus");
    await f.root.flush();
    expect(
      named(f.root, `queue.${actions[0]}.${id}`).parent?.props.style,
    ).toMatchObject({ opacity: 1 });
    await event(f.root, jobRow.id, "blur", {
      value: `queue.${actions.at(-1)}.${id}`,
    });
    await f.root.flush();
    expect(
      named(f.root, `queue.${actions[0]}.${id}`).parent?.props.style,
    ).toMatchObject({ opacity: 1 });
    await event(f.root, jobRow.id, "blur", { value: "export.cancel" });
    await f.root.flush();
    expect(
      named(f.root, `queue.${actions[0]}.${id}`).parent?.props.style,
    ).toMatchObject({ opacity: 0 });
  }
  check(replay(f.commits));
  await f.root.dispose();
});

test("project export shows an editable-project card just after its format options", async () => {
  const seed = initial();
  seed.options.format = "json";
  const f = await mounted(seed);
  const format = named(f.root, "export.row.format");
  const card = named(f.root, "export.project.editable");
  expect(card.parent).toBe(format.parent);
  const children = card.parent!.children;
  expect(children.indexOf(card) - children.indexOf(format)).toBe(1);
  const info = [card, ...card.children];
  expect(info.some((node) => node.textContent === "Keep every layer editable")).toBe(true);
  expect(info.every((node) => node.props.control === undefined && node.props.role !== "switch")).toBe(true);
  expect(has(f.root, "export.destination.choose")).toBe(true);
  expect(has(f.root, "export.current")).toBe(false);
  check(replay(f.commits));
  await f.root.dispose();
});

function has(root: SurfaceRoot, id: string) {
  return [...root.host.nodes.values()].some((node) => node.props.id === id);
}
function inside(root: SurfaceRoot, child: string, ancestor: string) {
  for (let node = named(root, child).parent; node; node = node.parent)
    if (node.props.id === ancestor) return true;
  return false;
}
const queueFixture = (): NonNullable<ExportSnapshot["queue"]> => [
  {
    id: 1,
    name: "Opening",
    format: "mp4",
    path: "/Exports/Opening.mp4",
    status: "Rendering",
    progress: 0.42,
    error: "",
  },
  {
    id: 2,
    name: "Logo",
    format: "prores",
    profile: "422",
    path: "/Exports/Logo.mov",
    status: "Pending",
    progress: 0,
    error: "",
  },
  {
    id: 3,
    name: "Finished",
    format: "mp4",
    path: "/Exports/Finished.mp4",
    status: "Done",
    progress: 1,
    finishedAt: 1700000003,
    error: "",
  },
];
test("settings open first with grouped output in order and actions outside the scroll", async () => {
  const seed = initial();
  seed.queue = queueFixture().map((job) => job.status === "Rendering" ? { ...job, status: "Pending" as const } : job);
  const f = await mounted(seed);
  expect(has(f.root, "queue.job.1")).toBe(false);
  const ids = [...f.root.host.nodes.values()].map((n) => n.props.id);
  const fields = [
    "export.destination.choose",
    "export.range",
    "export.kind",
    "export.preset",
    "export.format",
    "export.quality",
    "export.scale",
    "export.fps",
  ];
  const positions = fields.map((id) => ids.indexOf(id));
  expect(
    positions.every((v, i) => v >= 0 && (!i || v > positions[i - 1])),
  ).toBe(true);
  for (const id of fields.slice(0,2)) expect(inside(f.root,id,"export.delivery")).toBe(true);
  for (const id of fields.slice(3))
    expect(inside(f.root, id, "export.options")).toBe(true);
  const count = named(f.root, "export.queue.badge").textContent;
  expect(count).toBe("2");
  for (const id of ["export.queue.open", "export.queue.add", "export.start"]) {
    expect(inside(f.root, id, "export.footer")).toBe(true);
    expect(inside(f.root, id, "export.options")).toBe(false);
  }
  expect(named(f.root, "export.footer").props.style).toMatchObject({
    flexShrink: 0,
  });
  expect(named(f.root, "export.start").props.metadata).toMatchObject({
    pmKit: { buttonRole: "default" },
  });
  expect(named(f.root, "export.queue.add").props.metadata).toMatchObject({
    pmKit: { buttonRole: "normal" },
  });
  check(replay(f.commits));
  await f.root.dispose();
});
test("Queue pushes inside the same popover; Back and Escape return to settings", async () => {
  const seed = initial();
  seed.queue = queueFixture().map((job) => job.status === "Rendering" ? { ...job, status: "Pending" as const } : job);
  const f = await mounted(seed);
  const sheet = named(f.root, "export.sheet").id;
  await event(f.root, named(f.root, "export.queue.open").id, "click");
  await f.root.flush();
  expect(named(f.root, "export.sheet").id).toBe(sheet);
  expect(has(f.root, "export.options")).toBe(false);
  expect(has(f.root, "queue.job.1")).toBe(true);
  const before = f.requests.length;
  expect(await f.model.key("Enter")).toBe(false);
  expect(f.requests.length).toBe(before);
  await event(f.root, named(f.root, "export.queue.back").id, "click");
  await f.root.flush();
  expect(has(f.root, "export.format")).toBe(true);
  expect(has(f.root, "queue.job.1")).toBe(false);
  await event(f.root, named(f.root, "export.queue.open").id, "click");
  await f.root.flush();
  expect(await f.model.key("Escape")).toBe(true);
  await f.root.flush();
  expect(f.model.open).toBe(true);
  expect(has(f.root, "export.format")).toBe(true);
  check(replay(f.commits));
  await f.root.dispose();
});
test("empty Queue and History sections are hidden; both empty show one compact message", async () => {
  for (const jobs of [
    [],
    queueFixture().slice(0, 2),
    queueFixture().slice(2),
  ]) {
    const seed = initial();
    seed.queue = jobs;
    const f = await mounted(seed, true);
    const groups = [...f.root.host.nodes.values()]
      .filter((n) => n.props.role === "group")
      .map((n) => n.props.label);
    expect(groups.includes("Queue")).toBe(
      jobs.some((j) => j.status === "Pending" || j.status === "Rendering"),
    );
    expect(groups.includes("History")).toBe(
      jobs.some((j) => j.status === "Done"),
    );
    expect(has(f.root, "export.queue.empty")).toBe(!jobs.length);
    if (!jobs.length)
      expect(named(f.root, "export.queue.empty").props.label).toBe(
        "No exports yet",
      );
    check(replay(f.commits));
    await f.root.dispose();
  }
});
test("the active run shows progress and preview above an expandable queue and keeps completion visible", async () => {
  const seed = initial();
  seed.queue = [...queueFixture(), {
    id: 4, name: "Credits", format: "mp4", path: "/Exports/Credits.mp4",
    status: "Pending", progress: 0, error: "",
  }];
  seed.run = {
    phase: "rendering",
    frame: 42,
    total: 100,
    elapsed: 2,
    preview: "fixture/frame-42",
  };
  const f = await mounted(seed);
  const current = named(f.root, "export.current");
  expect(
    named(f.root, "export.header").children.some((heading) =>
      heading.children.some((title) => title.textContent === "Exporting  42%"),
    ),
  ).toBe(true);
  expect(named(f.root, "export.progress").props.value).toBe(0.42);
  expect(
    named(f.root, "export.preview").children.some((image) =>
      image.props.resource === "fixture/frame-42",
    ),
  ).toBe(true);
  expect(has(f.root, "export.queue.indicator")).toBe(true);
  expect(has(f.root,"export.queue.rows")).toBe(false);
  await click(f.root,"export.queue.open");
  expect(inside(f.root, "queue.job.1", "export.queue.rows")).toBe(true);
  expect(inside(f.root, "queue.job.2", "export.queue.rows")).toBe(true);
  const count = named(f.root, "export.queue.badge").textContent;
  expect(count).toBe("3");
  expect(named(f.root, "export.queue.pending-count").textContent).toBe(`Queue · ${count}`);
  expect(has(f.root, "export.options")).toBe(false);
  const children = named(f.root, "export.sheet").children;
  expect(children.indexOf(current)).toBeLessThan(children.indexOf(named(f.root, "export.queue.rows")));
  expect(children.indexOf(named(f.root, "export.queue.rows"))).toBeLessThan(children.indexOf(named(f.root, "export.footer")));
  expect(has(f.root, "export.start")).toBe(false);
  expect(has(f.root, "export.queue.add")).toBe(false);
  expect(named(f.root, "queue.moveUp.2").props.disabled).toBe(true);
  expect(named(f.root, "queue.moveDown.4").props.disabled).toBe(true);
  await event(f.root, named(f.root, "queue.moveUp.4").id, "click");
  await f.root.flush();
  expect(f.requests.some(({ operation }) =>
    operation.type === "command" && operation.command === "export.queue.action" &&
    JSON.stringify(operation.args) === JSON.stringify({ id: 4, action: "moveUp" }),
  )).toBe(true);
  check(replay(f.commits));
  await event(f.root, named(f.root, "export.cancel").id, "click");
  await f.root.flush();
  expect(
    f.requests.some(
      (r) =>
        r.operation.type === "command" &&
        r.operation.command === "export.cancel",
    ),
  ).toBe(true);
  await f.root.dispose();
  const done = initial();
  done.run = { phase: "done", path: "/Exports/Opening.mp4" };
  done.queue = [{ ...queueFixture()[0]!, status: "Done", progress: 1 }];
  const g = await mounted(done);
  expect(has(g.root, "export.current")).toBe(false);
  expect(has(g.root, "export.completed")).toBe(true);
  expect(has(g.root, "export.showInFinder")).toBe(true);
  expect(named(g.root,"export.progress").props.metadata).toMatchObject({export:{complete:true}});
  expect(named(g.root,"export.done").props.style).toMatchObject({background:{token:"colors.export_success"}});
  await click(g.root,"export.queue.open");
  expect(inside(g.root, "queue.job.1", "export.queue.rows")).toBe(true);
  check(replay(g.commits));
  await g.root.dispose();
});
test("footer routes Add to Queue and Export to their existing commands", async () => {
  for (const [id, command] of [
    ["export.queue.add", "export.queue.add"],
    ["export.start", "export.begin"],
  ]) {
    const f = await mounted();
    await event(f.root, named(f.root, id).id, "click");
    await f.root.flush();
    expect(
      f.requests.some(
        (r) =>
          r.operation.type === "command" && r.operation.command === command,
      ),
    ).toBe(true);
    await f.root.dispose();
  }
});
const done = { phase: "done", path: "/Exports/Opening.mp4" } as const;
const failed = { phase: "failed", message: "Disk is full." } as const;
test.each<[string, ExportSnapshot["run"], string, object]>([
  ["export.showInFinder", done, "export.showInFinder", {}],
  ["export.done", done, "export.dismiss", {}],
  ["export.close", failed, "export.closeFailure", {}],
  ["export.retry", failed, "export.retry", {}],
  ["export.queue.render", { phase: "idle" }, "export.queue.render", {}],
  [
    "export.queue.clear",
    { phase: "idle" },
    "export.queue.action",
    { id: 0, action: "clear" },
  ],
])("%s sends its command", async (id, run, command, args) => {
  const seed = initial();
  seed.run = run;
  seed.queue = queueFixture().filter((job) => job.status !== "Rendering");
  const f = await mounted(seed, id.startsWith("export.queue"));
  await event(f.root, named(f.root, id).id, "click");
  await f.root.flush();
  const sent = f.requests.flatMap(({ operation }) =>
    operation.type === "command" ? [operation] : [],
  );
  expect(sent[0]).toMatchObject({ command, args });
  await f.root.dispose();
});
test("a preset is saved under the typed name, and choosing it brings its options back", async () => {
  const f = await mounted();
  await click(f.root,"export.preset.toggle");
  f.model.namePreset("Review");
  await f.root.render(<ExportSheet model={f.model} anchor={0} />);
  await event(f.root, named(f.root, "export.savePreset").id, "click");
  await f.root.flush();
  expect(f.model.state.presets.map((p) => p.name)).toEqual(["Review"]);
  await f.root.render(<ExportSheet model={f.model} anchor={0} />);
  const value = f.model.state.presets[0]!.id;
  await event(f.root, named(f.root, "export.preset").id, "change", { value });
  await f.root.flush();
  expect(f.model.chosenPreset).toBe(value);
  await f.root.dispose();
});
test("Choose shows only the destination filename with the full path as its tooltip", async () => {
  const f = await mounted();
  await event(f.root, named(f.root, "export.destination.choose").id, "click");
  await f.root.flush();
  expect(named(f.root, "export.destination").textContent).toBe("Chosen.mp4");
  expect(named(f.root, "export.destination").props.title).toBe(
    "/Exports/Chosen.mp4",
  );
  expect(f.model.state.run.phase).toBe("idle");
  check(replay(f.commits));
  await f.root.dispose();
});

test("Work area says what it exports: the whole composition until it is narrowed, else its span", async () => {
  const at = (workArea: [number, number] | null, hasWorkArea = true) =>
    workAreaLabel({ hasWorkArea, workArea, duration: 73.5 });
  expect(at([0, 73.5])).toBe("Work area · whole composition");
  expect(at([0, 10])).toBe("Work area · 0–10 s");
  expect(at([2.5, 12.04])).toBe("Work area · 2.5–12.04 s");
  expect(at(null, false)).toBe("Work area · not set");
  expect(workAreaLabel({ hasWorkArea: true })).toBe("Work area");
  const seed = initial();
  seed.project!.workArea = [0, 10];
  seed.project!.duration = 10;
  const f = await mounted(seed);
  const options = named(f.root, "export.range").props.options as {
    v: string;
    label: string;
  }[];
  expect(options.map((o) => o.label)).toEqual([
    "Work area · whole composition",
    "Full composition",
  ]);
  await f.root.dispose();
});

test("interrupted exports offer Retry and Remove without enabling Render Pending", async () => {
  const seed = initial();
  seed.queue = [{
    id: 12,
    name: "Recovered export",
    format: "",
    path: "",
    status: "Interrupted",
    progress: 0,
    error: "",
  }];
  const f = await mounted(seed, true);
  expect(named(f.root, "queue.job.12").props.label).toContain("Interrupted");
  expect(named(f.root, "queue.retry.12")).toBeDefined();
  expect(named(f.root, "queue.remove.12")).toBeDefined();
  expect(named(f.root, "export.queue.render").props.disabled).toBe(true);
  await f.root.dispose();
});

test("another window's rendering job is visible only in Queue", async () => {
  const seed = initial();
  seed.queue = queueFixture();
  const f = await mounted(seed);
  expect(has(f.root, "export.options")).toBe(true);
  expect(has(f.root, "export.current")).toBe(false);
  expect(has(f.root, "export.cancel")).toBe(false);
  await click(f.root, "export.queue.open");
  expect(has(f.root, "queue.job.1")).toBe(true);
  expect(has(f.root, "export.current")).toBe(false);
  expect(await f.model.key("Enter")).toBe(false);
  check(replay(f.commits));
  await f.root.dispose();
});

test("verification, cancellation and results keep the frozen export and last frame", async () => {
  const source = {
    path: "/Movies/Vertical.mov",
    output: { width: 1080, height: 1920, fps: 24 },
    format: "prores" as const,
    preview: "export-preview/vertical",
  };
  const runs: ExportSnapshot["run"][] = [
    { ...source, phase: "checking", frame: 1, total: 180, elapsed: 6 },
    { ...source, phase: "cancelling" },
    { ...source, phase: "failed", message: "Disk full" },
    { ...source, phase: "done", bytes: 1048576 },
  ];
  for (const run of runs) {
    const seed = initial();
    seed.destination = { path: "/Desktop/Draft.mp4", format: "mp4" };
    seed.run = run;
    const f = await mounted(seed);
    expect(named(f.root, "export.output").textContent).toBe("Vertical.mov");
    expect(named(f.root, "export.preview").children[0]!.props.resource).toBe(source.preview);
    const lines = read(f.commits).lines.join("\n");
    expect(lines).toContain("Movies  ·  1080 × 1920  ·  24 fps");
    expect(lines).not.toContain("Draft.mp4");
    if (run.phase === "checking" || run.phase === "done") {
      const bar = named(f.root, "export.progress").props;
      expect(bar.value).toBe(1);
      expect(bar.metadata).toMatchObject({ export: { complete: run.phase === "done" } });
    }
    if (run.phase === "done") expect(lines).toContain("Saved to Movies  ·  1.0 MB");
    await f.root.dispose();
  }
});

test("reopening settings resets Rendering and avoids repeating duration and frames", async () => {
  const seed = initial();
  Object.assign(seed.project!, { duration: 10, frames: 300, workArea: [0,10] });
  const f = await mounted(seed);
  expect(named(f.root, "export.summary").textContent).toBe("1920×1080");
  expect(named(f.root, "export.rendering").textContent).toContain("Rec.709");
  await click(f.root, "export.rendering");
  expect(has(f.root, "export.format")).toBe(false);
  await f.model.dismiss();
  await f.root.flush();
  await f.model.show();
  await f.root.flush();
  expect(has(f.root, "export.format")).toBe(true);
  check(replay(f.commits));
  await f.root.dispose();
});
