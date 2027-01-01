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
async function reading(configure: (s: ExportSnapshot) => void = () => {}) {
  const s = initial();
  configure(s);
  const f = await mounted(s);
  const now = read(f.commits);
  await f.root.dispose();
  return now;
}
const ready = await reading();

test("a video export, ready to start", () => {
  expect(ready.lines).toEqual([
    'Dialog "Export"',
    'Button "Close export" (Close)',
    'RadioGroup "Export type"',
    'RadioButton "Video" on',
    'RadioButton "Images" off',
    'RadioButton "Project" off',
    '"MP4, WebM or ProRes for delivery and editing."',
    'Group "Export options"',
    'Group "Output"',
    '"Container and codec of the exported file."',
    'ComboBox "Format" = "MP4 · H.264 or HEVC": QuickTime · ProRes | MP4 · H.264 or HEVC | WebM · VP9',
    '"Video bitrate used for video exports."',
    'ComboBox "Quality" = "High · 16 Mbps": Draft · 4 Mbps | Social · 8 Mbps | High · 16 Mbps | Max · 40 Mbps',
    '"Export the work area or the whole composition."',
    'ComboBox "Range" = "Work area": Work area | Full composition',
    '"Rendered size relative to the composition, or any pixel size."',
    'ComboBox "Resolution" = "Full · 1920×1080": Half · 960×540 | Full · 1920×1080 | 2× · 3840×2160 | Custom size…',
    '"Frames written per second of exported video."',
    'ComboBox "Frame Rate" = "30 fps": 23.976 fps | 24 fps | 25 fps | 29.97 fps | 30 fps | 50 fps | 59.94 fps | 60 fps',
    'Group "Destination"',
    '"Launch Film.mp4"',
    'Button "Choose…"',
    'Group "Rendering"',
    '"HEVC is 10-bit and smaller than H.264 at the same quality."',
    'ComboBox "Codec" = "H.264": H.264 | HEVC · 10-bit',
    '"How the file labels its color. The picture is the same either way."',
    'ComboBox "Color Tag" = "Rec.709 (QuickTime and Safari)": Rec.709 (QuickTime and Safari) | Rec.709',
    '"Render motion blur for moving layers."',
    'Switch "Motion Blur" on',
    '"Mix composition audio into the video."',
    'Switch "Include Audio" on',
    '"Read proxy media where it exists, for a quick draft. Otherwise exports always read originals."',
    'Switch "Use Proxies (Draft)" off',
    'Group "Captions"',
    '"Draw captions into the picture."',
    'Switch "Burn In Captions" on',
    '"Also write a subtitle file beside the video."',
    'ComboBox "Caption File" = "None": None | SubRip (.srt) | WebVTT (.vtt)',
    'Group "Presets"',
    '"Load a set of export settings you saved earlier."',
    'ComboBox "Saved Preset" = "Choose Preset": Choose Preset',
    '"Name these settings to reuse them in any project."',
    'TextInput "Save as Preset" = ""',
    'Button "Save" disabled',
    '"Color: sRGB. ProRes uses tagged BT.709 primaries and sRGB transfer. Transparent output uses straight alpha."',
    'Group "No exports yet"',
    'Status "300 frames · 10 s · 1920×1080"',
    'Group "Export actions"',
    'Button "Queue" off (Show queue and history)',
    'Button "Add to Queue"',
    'Button "Export"',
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
      '~ ComboBox "Format" = "MP4 · H.264 or HEVC": QuickTime · ProRes | MP4 · H.264 or HEVC (disabled) | WebM · VP9',
      '- Status "300 frames · 10 s · 1920×1080"',
      '+ Status "H.264 MP4 export is unavailable on this Mac"',
      '~ Button "Add to Queue" disabled',
      '~ Button "Export" disabled',
    ],
  ],
  [
    "no audio and no work area",
    (s) => {
      s.project!.hasAudio = false;
      s.project!.hasWorkArea = false;
    },
    [
      '~ ComboBox "Range" = "Work area · not set": Work area · not set | Full composition',
      '- "Mix composition audio into the video."',
      '+ "No audio layers in this project."',
      '~ Switch "Include Audio" on disabled',
    ],
  ],
  [
    "ProRes with a transparent background",
    (s) => {
      s.options.format = "prores";
      s.options.alpha = true;
    },
    [
      '- "Video bitrate used for video exports."',
      '- ComboBox "Quality"',
      '~ ComboBox "Format" = "QuickTime · ProRes"',
      '+ "422 HQ for editing and delivery, 4444 to keep transparency."',
      '+ ComboBox "Profile" = "ProRes 4444": ProRes 422 Proxy | ProRes 422 LT | ProRes 422 | ProRes 422 HQ | ProRes 4444 | ProRes 4444 XQ',
      '- "Launch Film.mp4"',
      '+ "Launch Film.mov"',
      '- "HEVC is 10-bit and smaller than H.264 at the same quality."',
      '- ComboBox "Codec"',
      '+ "Timecode of the first frame, as HH:MM:SS:FF, or ;FF for drop-frame. Leave empty to use the composition\'s time."',
      '+ TextInput "Start Timecode" = ""',
      '+ "Sample format of the audio track."',
      '+ ComboBox "Audio Format" = "24-bit PCM": 24-bit PCM | 16-bit PCM | 32-bit float PCM',
      '+ "Keep the background see-through, with straight alpha."',
      '+ Switch "Transparent Background" on',
    ],
  ],
  [
    "WebM",
    (s) => {
      s.options.format = "webm";
    },
    [
      '~ ComboBox "Format" = "WebM · VP9"',
      '- "Launch Film.mp4"',
      '+ "Launch Film.webm"',
      '- "HEVC is 10-bit and smaller than H.264 at the same quality."',
      '- ComboBox "Codec"',
      '- "How the file labels its color. The picture is the same either way."',
      '- ComboBox "Color Tag"',
    ],
  ],
  [
    "a PNG sequence",
    (s) => {
      s.options.format = "png";
    },
    [
      '~ RadioButton "Video" off',
      '~ RadioButton "Images" on',
      '- "MP4, WebM or ProRes for delivery and editing."',
      '+ "A single frame, or every frame as a PNG sequence."',
      '- "Video bitrate used for video exports."',
      '- ComboBox "Quality"',
      '~ ComboBox "Format" = "PNG sequence": PNG sequence | Still frame (PNG)',
      '+ "16-bit keeps smooth gradients for grading and compositing."',
      '+ ComboBox "Depth" = "8-bit": 8-bit | 16-bit',
      '- "Launch Film.mp4"',
      '+ "Launch Film.png"',
      '- "HEVC is 10-bit and smaller than H.264 at the same quality."',
      '- ComboBox "Codec"',
      '- "How the file labels its color. The picture is the same either way."',
      '- ComboBox "Color Tag"',
      '- "Mix composition audio into the video."',
      '- Switch "Include Audio"',
      '+ "Keep the background see-through, with straight alpha."',
      '+ Switch "Transparent Background" off',
      '- "Also write a subtitle file beside the video."',
      '- ComboBox "Caption File"',
    ],
  ],
  [
    "no captions layer",
    (s) => {
      s.project!.captionLayers = 0;
    },
    [
      '- Group "Captions"',
      '- "Draw captions into the picture."',
      '- Switch "Burn In Captions"',
      '- "Also write a subtitle file beside the video."',
      '- ComboBox "Caption File"',
    ],
  ],
  [
    "two captions layers",
    (s) => {
      s.project!.captionLayers = 2;
    },
    [
      '- "Also write a subtitle file beside the video."',
      '+ "Also write one subtitle file per captions layer beside the video."',
    ],
  ],
  [
    "a custom size",
    (s) => {
      s.options.scale = "custom";
    },
    [
      '~ ComboBox "Resolution" = "Custom size…"',
      '+ Group "Size"',
      '+ "Exact pixel size to render; keeps the composition aspect."',
      '+ NumberInput "Width" = "1920 pixels"',
      '+ NumberInput "Height" = "1080 pixels" (Exact pixel size to render; keeps the composition aspect.)',
    ],
  ],
  [
    "a size too large to render",
    (s) => {
      s.options.scale = "custom";
      s.options.width = 8193;
    },
    [
      '~ ComboBox "Resolution" = "Custom size…"',
      '+ Group "Size"',
      '+ "Exact pixel size to render; keeps the composition aspect."',
      '+ NumberInput "Width" = "8193 pixels"',
      '+ NumberInput "Height" = "1080 pixels" (Exact pixel size to render; keeps the composition aspect.)',
      '+ "Enter a size from 16 to 8192 px."',
      '~ Button "Add to Queue" disabled',
      '~ Button "Export" disabled',
    ],
  ],
  [
    "an export that just finished",
    (s) => {
      s.run = { phase: "done", path: "fixture.mp4" };
    },
    [
      "+ Status",
      '+ "Export complete"',
      '+ Button "Show in Finder"',
      '+ Button "Done"',
    ],
  ],
])("%s changes only what it must", async (_, configure, expected) => {
  expect(changes(ready, await reading(configure))).toEqual(expected);
});

test("a still frame asks for nothing that needs time", async () => {
  const still = await reading((s) => {
    s.options.format = "still";
    s.project!.summary = "1920×1080 · frame at 00:00:00:00";
  });
  expect(still.lines).toContain(
    'ComboBox "Format" = "Still frame (PNG)": PNG sequence | Still frame (PNG)',
  );
  expect(still.lines).toContain('Status "1920×1080 · frame at 00:00:00:00"');
  expect(still.tabStops).toEqual([
    "Close export",
    "Images",
    "Format",
    "Depth",
    "Resolution",
    "Choose…",
    "Motion Blur",
    "Transparent Background",
    "Burn In Captions",
    "Saved Preset",
    "Save as Preset",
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
    'Dialog "Export"',
    'Button "Close export" (Close)',
    'RadioGroup "Export type"',
    'RadioButton "Video" off',
    'RadioButton "Images" off',
    'RadioButton "Project" on',
    '"An editable .pmv with every layer and its media."',
    'Group "Export options"',
    'Group "Output"',
    '"Container and codec of the exported file."',
    'ComboBox "Format" = "Project file (.pmv)": Project file (.pmv)',
    '"Keep every layer editable"',
    '"Save a portable Powermove project with its media, effects, keyframes and composition settings."',
    'Group "Destination"',
    '"Launch Film.pmv"',
    'Button "Choose…"',
    'Group "No exports yet"',
    'Status "Launch Film.pmv"',
    'Group "Export actions"',
    'Button "Queue" off (Show queue and history)',
    'Button "Add to Queue"',
    'Button "Export"',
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

test("a failed export keeps the settings in view and offers to try again", async () => {
  const failed = await reading((s) => {
    s.run = {
      phase: "failed",
      message: "Reconnect the source and try again.",
    };
  });
  expect(changes(ready, failed).filter((l) => l.startsWith("+"))).toEqual([
    "+ Status",
    '+ "Reconnect the source and try again."',
    '+ Button "Close"',
    '+ Button "Try Again"',
  ]);
  expect(failed.tabStops).toEqual([
    "Close export",
    "Close",
    "Try Again",
    "Queue",
  ]);
});

const RUNNING = (progress: string[], cancel: string, value = "") => [
  'Dialog "Export"',
  'Heading "Exporting “Launch Film”"',
  'Button "Close export" (Close)',
  'Group "Current export"',
  'GenericContainer "Frame last exported"',
  `ProgressIndicator "Export progress"${value}`,
  ...progress.map((line) => JSON.stringify(line)),
  `Button ${cancel}`,
  'GenericContainer "Render queue and history"',
  'Group "No exports yet"',
  'Group "Export actions"',
  'Button "Queue" off disabled (Show queue and history)',
  `ProgressIndicator "Export in progress"${value}`,
  '"Queue"',
];
test.each<[ExportSnapshot["run"], string[]]>([
  [{ phase: "preparing" }, RUNNING(["Preparing…"], '"Cancel"')],
  [
    {
      phase: "rendering",
      frame: 120,
      total: 300,
      elapsed: 2,
      eta: 120,
      preview: "fixture:frame",
    },
    RUNNING(
      ["Frame 120 of 300 · 40 %", "About 2 min left"],
      '"Cancel"',
      ' = "0.4"',
    ),
  ],
  [{ phase: "finishing" }, RUNNING(["Finishing…"], '"Cancel"')],
  [{ phase: "cancelling" }, RUNNING(["Cancelling…"], '"Cancelling…" disabled')],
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
    "export.format",
    "export.quality",
    "export.range",
    "export.scale",
    "export.fps",
    "export.destination.choose",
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
    row.focusOrder.map((id: number) => row.nodes[id].props.id).slice(-5),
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
  // Only the option body scrolls (capped at metrics.sheet_body_max) so the
  // sheet and its footer stay on screen.
  expect(
    nodes.filter((n) => n.type === "scroll").map((n) => n.props.id),
  ).toEqual(["export.options"]);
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
  expect(children.indexOf(card) - children.indexOf(format)).toBe(2); // one divider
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
  expect(inside(f.root, "queue.job.1", "export.options")).toBe(true);
  const ids = [...f.root.host.nodes.values()].map((n) => n.props.id);
  const fields = [
    "export.kind",
    "export.format",
    "export.quality",
    "export.range",
    "export.scale",
    "export.fps",
    "export.destination.choose",
  ];
  const positions = fields.map((id) => ids.indexOf(id));
  expect(
    positions.every((v, i) => v >= 0 && (!i || v > positions[i - 1])),
  ).toBe(true);
  for (const id of fields.slice(1))
    expect(inside(f.root, id, "export.options")).toBe(true);
  const count = named(f.root, "export.queue.badge").textContent;
  expect(count).toBe("2");
  expect(named(f.root, "export.queue.pending-count").textContent).toBe(`Queue · ${count}`);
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
test("off the Mac the preset and the usual choices come first, and nothing waits below them", async () => {
  const seed = { ...initial(), system: "linux" as const };
  seed.queue = queueFixture().map((job) => job.status === "Rendering" ? { ...job, status: "Pending" as const } : job);
  const f = await mounted(seed);
  const ids = [...f.root.host.nodes.values()].map((n) => n.props.id);
  const positions = [
    "export.preset",
    "export.format",
    "export.quality",
    "export.range",
    "export.scale",
    "export.fps",
    "export.destination.choose",
    "export.audio",
    "export.captionsBurn",
    "export.mblur",
    "export.codec",
    "export.colorTag",
    "export.presetName",
  ].map((id) => ids.indexOf(id));
  expect(positions.every((v, i) => v >= 0 && (!i || v > positions[i - 1]!))).toBe(true);
  // The queue is its own page, and the sheet takes the height it needs.
  expect(has(f.root, "queue.job.1")).toBe(false);
  expect(named(f.root, "export.options").props.style).not.toHaveProperty("maxHeight");
  // Every setting the Mac's sheet has is in it.
  const mac = await mounted({ ...seed, system: undefined });
  const settings = (root: typeof f.root) =>
    [...root.host.nodes.values()].map((n) => String(n.props.id ?? "")).filter((id) => id.startsWith("export.row.")).sort();
  expect(settings(f.root).length).toBeGreaterThan(10);
  expect(settings(f.root)).toEqual(settings(mac.root));
  await event(f.root, named(f.root, "export.queue.open").id, "click");
  await f.root.flush();
  expect(has(f.root, "queue.job.1")).toBe(true);
  check(replay(f.commits));
  await f.root.dispose();
  await mac.root.dispose();
});
test("a format this kind of computer never makes is left out, unless it is the chosen one", async () => {
  const seed = initial();
  seed.capabilities.prores = { available: false, reason: "ProRes is made on a Mac.", never: true };
  const shown = async (format: "mp4" | "prores") => {
    const f = await mounted({ ...seed, options: { ...seed.options, format } });
    const options = named(f.root, "export.format").props.options as { v: string }[];
    await f.root.dispose();
    return options.some((option) => option.v === "prores");
  };
  expect(await shown("mp4")).toBe(false);
  expect(await shown("prores")).toBe(true);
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
  expect(inside(f.root, "queue.job.1", "export.options")).toBe(true);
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
test("the active run shows progress and preview above the queue, then returns to setup", async () => {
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
      heading.children.some((title) => title.textContent === "Exporting “Opening”"),
    ),
  ).toBe(true);
  expect(named(f.root, "export.progress").props.value).toBe(0.42);
  expect(
    named(f.root, "export.preview").children.some((image) =>
      image.props.resource === "fixture/frame-42",
    ),
  ).toBe(true);
  expect(has(f.root, "export.queue.indicator")).toBe(true);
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
  expect(inside(g.root, "queue.job.1", "export.options")).toBe(true);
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

const people = [
  { id: "ana", name: "Ana Reyes", note: "Their Mac doesn’t have “Boat.mov”.", can: false },
  { id: "sam", name: "Sam Okafor", note: "Powermove is open on their Mac.", can: true },
];
const asking = (more: Partial<NonNullable<ExportSnapshot["ask"]>> = {}) => ({
  people,
  problem: null,
  waits: false,
  wanted: 0,
  line: null,
  ...more,
});
test("a shared project can be rendered by someone who has all of it", async () => {
  const s = initial();
  s.ask = asking();
  const f = await mounted(s);
  // Until the person turns to them, the sheet is only one row longer.
  expect(read(f.commits).lines.filter((l) => !ready.lines.includes(l))).toEqual([
    'RadioGroup "Rendered By"',
    'RadioButton "This Mac" on',
    'RadioButton "Ask Someone" off',
  ]);
  f.model.renderBy("someone");
  await Bun.sleep(5);
  const now = read(f.commits).lines;
  expect(now).toContain('ComboBox "Person" = "Sam Okafor": Ana Reyes (disabled) | Sam Okafor');
  expect(now).toContain('"Powermove is open on their Mac."');
  // What is this Mac's own business isn't asked of theirs.
  for (const gone of ["Destination", "Use Proxies", "Caption File", "Add to Queue", "Export\""])
    expect(now.filter((l) => l.startsWith("Button") || l.startsWith("Switch") || l.startsWith("Group") || l.startsWith("ComboBox")).some((l) => l.includes(gone))).toBe(false);
  await event(f.root, named(f.root, "export.ask").id, "click");
  await Bun.sleep(0);
  const sent = f.requests.map((r) => r.operation as any).find((op) => op.command === "export.ask");
  expect(sent.args.to).toBe("sam");
  expect(sent.args.options.format).toBe("mp4");
  await f.root.dispose();
});
test("how it goes stays in the sheet, whoever renders the next one", async () => {
  const s = initial();
  s.ask = asking({
    waits: true,
    line: { title: "Sam Okafor is rendering it", note: "42 %", value: 0.42, action: { id: "cancel", label: "Cancel" }, closes: false },
  });
  const f = await mounted(s);
  expect(read(f.commits).lines).toContain('"Sam Okafor is rendering it"');
  await event(f.root, named(f.root, "export.asked.cancel").id, "click");
  expect(f.requests.some((r) => JSON.stringify(r).includes('"action":"cancel"'))).toBe(true);
  f.model.renderBy("someone");
  await Bun.sleep(5);
  expect(f.model.canAsk).toBe(false);
  await f.root.dispose();
});
test("nobody who can: the sheet says why, and the host can turn it to them", async () => {
  const s = initial();
  s.ask = asking({ people: [], problem: "Nobody else had Powermove open this week." });
  const f = await mounted(s);
  await f.model.connect("export.fixture");
  s.ask = { ...s.ask, wanted: 1 };
  await f.publish(s);
  await Bun.sleep(5);
  expect(f.model.by).toBe("someone");
  expect(read(f.commits).lines).toContain('"Nobody else had Powermove open this week."');
  expect(f.model.canAsk).toBe(false);
  await f.root.dispose();
});

const alder = (links = 1): NonNullable<ExportSnapshot["send"]> => ({
  title: "Launch Film",
  links: ["Alder", "Dana at Meridian", "Test Screening"].slice(0, links).map((client, i) => ({
    id: `link-${i + 1}`,
    client,
    next: 3 - i,
    done: i ? [] : [{ id: "n1", by: "Dana", text: "Music quieter here" }, { id: "n2", by: "Priya", text: "A drawing" }],
  })),
  most: "4K",
  part: null,
  hdr: false,
  problem: null,
  cant: {},
  reads: false,
  refused: null,
  waits: false,
  wanted: 0,
  to: null,
});
const sent = (f: { requests: { operation: unknown }[] }, command = "export.send") =>
  f.requests.map((r) => r.operation as any).filter((op) => op.command === command).map((op) => op.args);
test("a video goes to the only client with one press, told what is done", async () => {
  const s = initial();
  s.send = alder();
  const f = await mounted(s);
  // Until they turn to it, the sheet is one row longer.
  expect(read(f.commits).lines.filter((l) => !ready.lines.includes(l))).toEqual([
    'RadioGroup "Send To"',
    'RadioButton "File" on',
    'RadioButton "Review Link" off',
  ]);
  f.model.goTo("link");
  await Bun.sleep(5);
  const { lines } = read(f.commits);
  expect(lines).toContain('ListItem "Alder" selected');
  expect(lines).toContain('Button "Send V3"');
  // What a link already has isn't asked again, nor anything a file needs.
  for (const gone of ["Options", "Destination", "Add to Queue", "Codec"])
    expect(lines.some((l) => l.includes(gone))).toBe(false);
  await event(f.root, named(f.root, "export.done.n2").id, "change", { value: false });
  await f.root.flush();
  await event(f.root, named(f.root, "export.send").id, "click");
  await Bun.sleep(0);
  expect(sent(f)).toEqual([{ to: "link-1", size: "hd", all: true, done: ["n1"] }]);
  check(replay(f.commits));
  await f.root.dispose();
});
test("of several clients none is picked for them; a typed name makes a link", async () => {
  const s = initial();
  s.send = alder(3);
  const f = await mounted(s);
  f.model.goTo("link");
  await Bun.sleep(5);
  expect(f.model.canSend).toBe(false);
  await event(f.root, named(f.root, "export.link.link-2").id, "click");
  await f.root.flush();
  expect(read(f.commits).lines).toContain('Button "Send V2"');
  await event(f.root, named(f.root, "export.link.client").id, "input", { value: "Harbour Films" });
  await f.root.flush();
  expect(read(f.commits).lines).toContain('ListItem "Dana at Meridian"');
  f.model.draft(() => {
    f.model.link.password = "tulip";
    f.model.link.ends = 30;
  });
  await event(f.root, named(f.root, "export.send").id, "click");
  await Bun.sleep(0);
  expect(sent(f)).toEqual([
    { to: null, size: "hd", all: true, done: [], client: "Harbour Films", title: "Launch Film", password: "tulip", ends: 30, download: false },
  ]);
  await f.root.dispose();
});
test("what stands in the way is said with the way out, before anything is drawn", async () => {
  const s = initial();
  const problem = { title: "Review links need Aero.", note: "Your client needs nothing.", actions: [{ id: "workspace", label: "See Plans…" }] };
  s.send = { ...alder(0), problem };
  const f = await mounted(s);
  f.model.goTo("link");
  f.model.draft(() => (f.model.link.client = "Alder"));
  await Bun.sleep(5);
  expect(read(f.commits).lines).toContain('"Review links need Aero."');
  expect(f.model.canSend).toBe(false);
  await event(f.root, named(f.root, "export.link.workspace").id, "click");
  expect(sent(f, "export.send.press")).toEqual([{ action: "workspace" }]);
  // Only 4K is too much here.
  s.send = { ...alder(0), cant: { "most.all": { title: "Too large in 4K.", note: "Send it in 1080p.", actions: [] } } };
  await f.model.connect("export.fixture");
  await f.publish(s);
  expect(f.model.canSend).toBe(true);
  f.model.draft(() => (f.model.link.size = "most"));
  expect(f.model.link.problem?.title).toBe("Too large in 4K.");
  expect(f.model.canSend).toBe(false);
  await f.root.dispose();
});
test("the host turns the sheet to a link, chosen", async () => {
  const s = initial();
  s.send = alder(3);
  const f = await mounted(s);
  await f.model.connect("export.fixture");
  s.send = { ...s.send, wanted: 1, to: "link-3" };
  await f.publish(s);
  await Bun.sleep(5);
  expect(f.model.linking).toBe(true);
  expect(read(f.commits).lines).toContain('ListItem "Test Screening" selected');
  expect(read(f.commits).lines).toContain('Button "Send V1"');
  await f.root.dispose();
});
test("a video on its way leaves the sheet free and keeps no place in line", async () => {
  const s = initial();
  const job = { name: "Launch Film", format: "link", path: "", progress: 0.4, error: "", client: "Alder · V3" };
  s.queue = [
    { ...job, id: 1, status: "Sending" },
    { ...job, id: 2, status: "Pending", client: "Dana · V1" },
    { ...job, id: 3, status: "Interrupted", client: "Priya · V1", error: "The composition couldn’t be drawn." },
  ];
  const f = await mounted(s);
  expect(named(f.root, "export.start")).toBeTruthy();
  f.model.showQueue();
  await Bun.sleep(5);
  const { lines } = read(f.commits);
  expect(lines).toContain('"Launch Film · Uploading"');
  expect(lines).toContain('"Launch Film · The composition couldn’t be drawn."');
  expect(lines.filter((l) => l.startsWith('Button "Cancel'))).toHaveLength(2);
  expect(lines).toContain('Button "Render Pending" disabled (Render pending jobs)');
  expect(lines.some((l) => l.includes("Move up"))).toBe(false);
  await f.root.dispose();
});
