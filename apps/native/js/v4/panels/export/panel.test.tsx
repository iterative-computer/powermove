import { expect, test } from "bun:test";
import {
  createRoot,
  type Commit,
  type SurfaceRoot,
  type EventDetail,
} from "../../src";
import { fixture, initial } from "./fixtures";
import { ExportSheet } from "./panel";
import { rangeChoices } from "./settings";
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
    'RadioGroup "Export type"',
    'RadioButton "Video" on',
    'RadioButton "Images" off',
    'RadioButton "Project" off',
    'Group "Export options"',
    'Group "Preset and Where To"',
    'ComboBox "Preset" = "Share (H.264)" (Settings to start from.): Share (H.264) | Small File (HEVC) | Edit and Grade (ProRes 422 HQ) | Transparent (ProRes 4444) | — | Save as Preset…',
    'Group "Save As"',
    '"Launch Film.mp4"',
    'Button "Choose…"',
    'Group "Video"',
    'ComboBox "Format" = "MP4 · H.264" (HEVC is 10-bit and smaller than H.264 at the same quality.): MP4 · H.264 | MP4 · HEVC | QuickTime · ProRes | WebM · VP9',
    'ComboBox "Quality" = "High · 16 Mbps" (Video bitrate used for video exports.): Draft · 4 Mbps | Social · 8 Mbps | High · 16 Mbps | Max · 40 Mbps',
    'ComboBox "Resolution" = "Full · 1920×1080" (Rendered size relative to the composition, or any pixel size.): Half · 960×540 | Full · 1920×1080 | 2× · 3840×2160 | Custom Size…',
    'ComboBox "Frame Rate" = "30 fps" (Frames written per second of exported video.): 23.976 fps | 24 fps | 25 fps | 29.97 fps | 30 fps | 50 fps | 59.94 fps | 60 fps',
    'ComboBox "Range" = "Work Area" (Export the work area or the whole composition.): Work Area | Whole Composition',
    'Switch "Include Audio" on (Mix composition audio into the video.)',
    'Switch "Burn In Captions" on (Draw captions into the picture.)',
    'Button "More Settings"',
    'Status "300 frames · 10 s · 1920×1080"',
    'Group "Export actions"',
    'Button "Queue" (Show queue and history)',
    'Button "Cancel"',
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
      '~ ComboBox "Preset" = "Share (H.264)" (Settings to start from.): Share (H.264) (disabled) | Small File (HEVC) (disabled) | Edit and Grade (ProRes 422 HQ) | Transparent (ProRes 4444) | — | Save as Preset…',
      '~ ComboBox "Format" = "MP4 · H.264" (HEVC is 10-bit and smaller than H.264 at the same quality.): MP4 · H.264 (disabled) | MP4 · HEVC (disabled) | QuickTime · ProRes | WebM · VP9',
      '- Status "300 frames · 10 s · 1920×1080"',
      '+ Status "H.264 MP4 export is unavailable on this Mac"',
      '~ Button "Add to Queue" disabled',
      '~ Button "Export" disabled',
    ],
  ],
  [
    "a size H.264 ends below and HEVC doesn't",
    (s) => {
      s.capabilities.mp4 = {
        available: false,
        codec: "hevc",
        reason: "Too large for H.264",
      };
    },
    [
      '~ ComboBox "Preset" = "Share (H.264)" (Settings to start from.): Share (H.264) (disabled) | Small File (HEVC) | Edit and Grade (ProRes 422 HQ) | Transparent (ProRes 4444) | — | Save as Preset…',
      '~ ComboBox "Format" = "MP4 · H.264" (HEVC is 10-bit and smaller than H.264 at the same quality.): MP4 · H.264 (disabled) | MP4 · HEVC | QuickTime · ProRes | WebM · VP9',
      '- Status "300 frames · 10 s · 1920×1080"',
      '+ Status "Too large for H.264"',
      '~ Button "Add to Queue" disabled',
      '~ Button "Export" disabled',
    ],
  ],
  [
    "a processor that makes H.264 but no HEVC",
    (s) => {
      s.capabilities.mp4 = { available: true, noHevc: true };
    },
    [
      '~ ComboBox "Preset" = "Share (H.264)" (Settings to start from.): Share (H.264) | Edit and Grade (ProRes 422 HQ) | Transparent (ProRes 4444) | — | Save as Preset…',
      '~ ComboBox "Format" = "MP4 · H.264" (This computer’s graphics card can’t export HEVC.): MP4 · H.264 | QuickTime · ProRes | WebM · VP9',
    ],
  ],
  [
    "a format no computer of this kind writes",
    (s) => {
      s.capabilities.prores = {
        available: false,
        never: true,
        reason: "ProRes is made on a Mac only",
      };
    },
    [
      '~ ComboBox "Preset" = "Share (H.264)" (Settings to start from.): Share (H.264) | Small File (HEVC) | — | Save as Preset…',
      '~ ComboBox "Format" = "MP4 · H.264" (HEVC is 10-bit and smaller than H.264 at the same quality.): MP4 · H.264 | MP4 · HEVC | WebM · VP9',
    ],
  ],
  [
    "no audio and no work area",
    (s) => {
      s.project!.hasAudio = false;
      s.project!.hasWorkArea = false;
    },
    [
      '~ ComboBox "Range" = "Whole Composition" (Export the work area or the whole composition.): Whole Composition',
      '~ Switch "Include Audio" on disabled (No audio layers in this project.)',
    ],
  ],
  [
    "ProRes with a transparent background",
    (s) => {
      s.options.format = "prores";
      s.options.alpha = true;
    },
    [
      '~ ComboBox "Preset" = "Transparent (ProRes 4444)" (Settings to start from.)',
      '- "Launch Film.mp4"',
      '+ "Launch Film.mov"',
      '- ComboBox "Quality"',
      '~ ComboBox "Format" = "QuickTime · ProRes" (HEVC is 10-bit and smaller than H.264 at the same quality.)',
      '+ ComboBox "Profile" = "ProRes 4444" (422 HQ for editing and delivery, 4444 to keep transparency.): ProRes 422 Proxy | ProRes 422 LT | ProRes 422 | ProRes 422 HQ | ProRes 4444 | ProRes 4444 XQ',
      '+ Switch "Transparent Background" on (Keep the background see-through, with straight alpha.)',
    ],
  ],
  [
    "WebM",
    (s) => {
      s.options.format = "webm";
    },
    [
      '~ ComboBox "Preset" = "Custom" (Settings to start from.): Custom | — | Share (H.264) | Small File (HEVC) | Edit and Grade (ProRes 422 HQ) | Transparent (ProRes 4444) | — | Save as Preset…',
      '- "Launch Film.mp4"',
      '+ "Launch Film.webm"',
      '~ ComboBox "Format" = "WebM · VP9" (HEVC is 10-bit and smaller than H.264 at the same quality.)',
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
      '~ ComboBox "Preset" = "Custom" (Settings to start from.): Custom | — | Save as Preset…',
      '- "Launch Film.mp4"',
      '+ "Launch Film.png"',
      '- Group "Video"',
      '- ComboBox "Quality"',
      '+ Group "Image"',
      '~ ComboBox "Format" = "PNG Sequence" (One frame at the playhead, or a file for every frame.): PNG Sequence | Still Frame (PNG)',
      '+ ComboBox "Depth" = "8-bit" (16-bit keeps smooth gradients for grading and compositing.): 8-bit | 16-bit',
      '- Switch "Include Audio"',
      '+ Switch "Transparent Background" off (Keep the background see-through, with straight alpha.)',
    ],
  ],
  [
    "no captions layer",
    (s) => {
      s.project!.captionLayers = 0;
    },
    [
      '- Switch "Burn In Captions"',
    ],
  ],
  [
    "two captions layers",
    (s) => {
      s.project!.captionLayers = 2;
    },
    [
    ],
  ],
  [
    "a custom size",
    (s) => {
      s.options.scale = "custom";
    },
    [
      '~ ComboBox "Resolution" = "Custom Size…" (Rendered size relative to the composition, or any pixel size.)',
      '+ Group "Size"',
      '+ NumberInput "Width" = "1920 pixels" (Exact pixel size to render; keeps the composition aspect.)',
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
      '~ ComboBox "Resolution" = "Custom Size…" (Rendered size relative to the composition, or any pixel size.)',
      '+ Group "Size"',
      '+ Status "Enter a size from 16 to 8192 px."',
      '+ NumberInput "Width" = "8193 pixels" (Exact pixel size to render; keeps the composition aspect.)',
      '+ NumberInput "Height" = "1080 pixels" (Exact pixel size to render; keeps the composition aspect.)',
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
    'ComboBox "Format" = "Still Frame (PNG)" (One frame at the playhead, or a file for every frame.): PNG Sequence | Still Frame (PNG)',
  );
  expect(still.lines).toContain('Status "1920×1080 · frame at 00:00:00:00"');
  expect(still.tabStops).toEqual([
    "Images",
    "Preset",
    "Choose…",
    "Format",
    "Depth",
    "Resolution",
    "Transparent Background",
    "Burn In Captions",
    "More Settings",
    "Queue",
    "Cancel",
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
    'RadioGroup "Export type"',
    'RadioButton "Video" off',
    'RadioButton "Images" off',
    'RadioButton "Project" on',
    'Group "Export options"',
    'Group "Where To"',
    'Group "Save As"',
    '"Launch Film.pmv"',
    'Button "Choose…"',
    'Status "Every layer stays editable. The project goes with its media, effects, keyframes and composition settings."',
    'Group "Export actions"',
    'Button "Queue" (Show queue and history)',
    'Button "Cancel"',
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
    'Button "Cancel" disabled',
    'Button "Add to Queue" disabled',
    'Button "Export" disabled',
  ]);
  expect(choosing.tabStops).toEqual(["More Settings", "Queue"]);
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
    "More Settings",
    "Close",
    "Try Again",
    "Queue",
    "Cancel",
  ]);
});

const RUNNING = (progress: string[], cancel: string, value = "") => [
  'Dialog "Export"',
  'Heading "Exporting “Launch Film”"',
  'Group "Current export"',
  'GenericContainer "Frame last exported"',
  `ProgressIndicator "Export progress"${value}`,
  ...progress.map((line) => JSON.stringify(line)),
  `Button ${cancel}`,
  'Group "Export actions"',
  'Button "Close"',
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
        "export.destination.choose",
        "export.format",
        "export.quality",
        "export.scale",
        "export.fps",
        "export.range",
      ].includes(id),
    ),
  ).toEqual([
    "export.destination.choose",
    "export.format",
    "export.quality",
    "export.scale",
    "export.fps",
    "export.range",
  ]);
  expect(order.slice(-4)).toEqual([
    "export.queue.open",
    "export.dismiss",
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
  const disclosure = named(f.root, "export.projectExtensions");
  expect(disclosure.props.label).toBe("1 Extension, 6 KB");
  await event(f.root, disclosure.id, "click");
  await f.root.flush();
  expect(named(f.root, "export.projectExtensions").props.metadata).toMatchObject({ expanded: true });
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
  // The Preset row's last choice asks for the name.
  await event(f.root, named(f.root, "export.preset").id, "change", { value: "save" });
  await f.root.flush();
  await event(f.root, named(f.root, "export.presetName").id, "input", {
    value: "Delivery",
  });
  await f.root.flush();
  let row = check(replay(f.commits));
  expect(
    row.focusOrder.map((id: number) => row.nodes[id].props.id).slice(1, 4),
  ).toEqual([
    "export.preset",
    "export.presetName",
    "export.savePreset",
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
  await g.root.dispose();
});
test("drag/drop, multi-select and 60k rows are N/A; the sheet declares no list or drag listeners", async () => {
  const f = await mounted();
  const nodes = [...f.root.host.nodes.values()];
  expect(nodes.some((n) => n.type === "virtual-list")).toBe(false);
  // The settings scroll in AppKit's own form (capped at
  // metrics.sheet_body_max), so the sheet and its footer stay on screen.
  expect(nodes.some((n) => n.type === "scroll")).toBe(false);
  expect(named(f.root, "export.options").props.metadata).toEqual({
    settingsLayout: "page",
  });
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
  // The measured time has its own row and closes the footer line.
  expect(named(f.root, "export.studioTime").props.label).toBe(
    "Render time 12–60 min",
  );
  expect(named(f.root, "export.summary").props.label).toBe(project.summary);
  // High and Render at 75% Size are offered, and off unless chosen.
  const quality = named(f.root, "export.studioRender").props;
  expect(quality.label).toBe("3D Quality");
  expect(quality.value).toBe("fast");
  expect(quality.options).toEqual([
    { v: "fast", label: "Fast" },
    { v: "high", label: "High" },
  ]);
  f.model.showMore(true);
  await f.root.flush();
  expect(named(f.root, "export.studioReducedSize").props.value).toBe(false);
  await f.root.dispose();
});

test("a QuickTime export offers color tag, start timecode and audio format, each where it applies", async () => {
  const seed = initial();
  seed.options.format = "prores";
  seed.options.profile = "422hq";
  const f = await mounted(seed);
  f.model.showMore(true);
  await f.root.flush();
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
      link: "Opening · V2",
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

test("each queue status has exactly its actions, each a symbol with its name", async () => {
  const seed = initial();
  seed.queue = (
    ["Pending", "Rendering", "Done", "Failed", "Cancelled"] as const
  ).map((status, index) => ({
    id: index + 1,
    name: `Job ${index + 1}`,
    format: "mp4",
    path: `/Exports/Job-${index + 1}.mp4`,
    status,
    // A file's export has the sheet's own progress page while it renders.
    ...(status === "Rendering" ? { link: `Job ${index + 1}` } : {}),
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
    for (const action of ["moveUp", "moveDown", "cancel", "retry", "finder", "remove"]) {
      const node = [...f.root.host.nodes.values()].find(
        (n) => n.props.id === `queue.${action}.${id}`,
      );
      expect(!!node).toBe(actions.includes(action));
      if (node) {
        expect(node.props.title).toBeTruthy();
        expect(node.props.label).toContain(`Job ${id}`);
        expect(node.props.metadata).toMatchObject({ settingsLayout: "rowAction" });
      }
    }
  }
  check(replay(f.commits));
  await f.root.dispose();
});

test("a project export says that every layer stays editable", async () => {
  const seed = initial();
  seed.options.format = "json";
  const f = await mounted(seed);
  expect(
    [...f.root.host.nodes.values()].some((n) =>
      n.textContent.startsWith("Every layer stays editable."),
    ),
  ).toBe(true);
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
  // The queue has its own page: it doesn't make the settings longer.
  expect(has(f.root, "queue.job.1")).toBe(false);
  const ids = [...f.root.host.nodes.values()].map((n) => n.props.id);
  const fields = [
    "export.kind",
    "export.destination.choose",
    "export.format",
    "export.quality",
    "export.scale",
    "export.fps",
    "export.range",
  ];
  const positions = fields.map((id) => ids.indexOf(id));
  expect(
    positions.every((v, i) => v >= 0 && (!i || v > positions[i - 1])),
  ).toBe(true);
  for (const id of fields.slice(1))
    expect(inside(f.root, id, "export.options")).toBe(true);
  expect(named(f.root, "export.queue.open").props.label).toBe("Queue (2)");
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
    expect(groups.includes("Up Next")).toBe(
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
test("the active run shows progress and preview above what is left, then returns to setup", async () => {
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
  // What it shows itself isn't said again under it.
  for (const id of ["export.queue.indicator", "export.queue.open", "export.queue.render", "queue.job.1", "queue.job.3"])
    expect(has(f.root, id)).toBe(false);
  expect(inside(f.root, "queue.job.2", "export.queue.rows")).toBe(true);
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
  expect(has(g.root, "queue.job.1")).toBe(false);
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
test("Escape after a finished export closes the sheet as Done does", async () => {
  const seed = initial();
  seed.run = done;
  const f = await mounted(seed);
  f.model.key("Escape");
  await f.root.flush();
  const sent = f.requests.flatMap(({ operation }) =>
    operation.type === "command" ? [operation.command] : [],
  );
  expect(sent).toEqual(["export.dismiss"]);
  await f.root.dispose();
});
test("a preset is saved under the typed name, and choosing it brings its options back", async () => {
  const f = await mounted();
  f.model.name(true);
  f.model.namePreset("Review");
  await f.root.render(<ExportSheet model={f.model} anchor={0} />);
  await event(f.root, named(f.root, "export.savePreset").id, "click");
  await f.root.flush();
  expect(f.model.state.presets.map((p) => p.name)).toEqual(["Review"]);
  await f.root.render(<ExportSheet model={f.model} anchor={0} />);
  const value = f.model.state.presets[0]!.id;
  await event(f.root, named(f.root, "export.preset").id, "change", { value });
  await f.root.flush();
  expect(f.model.preset).toBe(value);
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

test("Range names what it exports, and offers the work area only once it is narrowed", async () => {
  const at = (workArea: [number, number] | null, hasWorkArea = true) =>
    rangeChoices({ hasWorkArea, workArea, duration: 73.5 }, "work").map((o) => ("label" in o ? o.label : ""));
  expect(at([0, 73.5])).toEqual(["Whole Composition"]);
  expect(at(null, false)).toEqual(["Whole Composition"]);
  expect(at([0, 10])).toEqual(["Work Area · 0–10 s", "Whole Composition"]);
  expect(at([2.5, 12.04])[0]).toBe("Work Area · 2.5–12.04 s");
  expect(at(null)).toEqual(["Work Area", "Whole Composition"]);
  const seed = initial();
  seed.project!.workArea = [0, 10];
  seed.project!.duration = 10;
  const f = await mounted(seed);
  const range = named(f.root, "export.range").props;
  // What was chosen stays: a work area narrowed later is followed.
  expect(range.options).toEqual([{ v: String(range.value), label: "Whole Composition" }]);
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

const sending = (links = 1): NonNullable<ExportSnapshot["send"]> => ({
  title: "Launch Film",
  links: ["Launch Film", "Launch Film", "Test Screening"].slice(0, links).map((name, i) => ({
    id: `link-${i + 1}`,
    name,
    made: `2026-12-${28 - i}T12:00:00.000Z`,
    next: 3 - i,
    done: i ? [] : [{ id: "n1", by: "Dana", text: "Music quieter here" }, { id: "n2", by: "Priya", text: "A drawing" }],
  })),
  most: { side: 4096, fps: 60, seconds: 14400, bytes: 20 * 2 ** 30 },
  problem: null,
  reads: false,
  refused: null,
  waits: false,
  wanted: 0,
  to: null,
});
const sent = (f: { requests: { operation: unknown }[] }, command = "export.send") =>
  f.requests.map((r) => r.operation as any).filter((op) => op.command === command).map((op) => op.args);
/** What the sheet is set to, by its controls. */
const settings = (lines: string[]) =>
  lines.map((l) => l.match(/^(?:ComboBox|Switch|NumberInput) "([^"]+)"/)?.[1]).filter(Boolean);

test("a review link is only another place to send to: every setting stays", async () => {
  const s = initial();
  s.send = sending(0);
  const f = await mounted(s);
  const file = read(f.commits).lines;
  f.model.goTo("link");
  await Bun.sleep(5);
  const link = read(f.commits).lines;
  expect(settings(link).filter((l) => l !== "Allow Download")).toEqual(settings(file));
  // Nothing has to be typed: it is called what the composition is.
  expect(link).toContain('TextInput "Name" = "Launch Film" (What the page calls the video.)');
  expect(link).toContain('Button "Create Link"');
  expect(f.model.canSend).toBe(true);
  // What no page plays is shown, and says why it can't be chosen.
  expect(link.find((l) => l.startsWith('ComboBox "Format"'))).toBe(
    'ComboBox "Format" = "MP4 · H.264" (HEVC is 10-bit and smaller than H.264 at the same quality.): MP4 · H.264 | MP4 · HEVC (disabled) | QuickTime · ProRes (disabled) | WebM · VP9 (disabled)',
  );
  await event(f.root, named(f.root, "export.send").id, "click");
  await Bun.sleep(0);
  const [args] = sent(f);
  expect(args).toMatchObject({ to: null, done: [], title: "Launch Film", password: "", ends: null, download: true });
  expect(args.options).toMatchObject({ format: "mp4", codec: "h264", quality: "high", scale: 1, range: "work" });
  check(replay(f.commits));
  await f.root.dispose();
});
test("turning to a link changes only what no page plays, and turning back undoes that", async () => {
  const s = initial();
  s.send = sending(0);
  Object.assign(s.project!, { width: 3840, height: 2160 });
  Object.assign(s.options, { format: "prores", profile: "422hq", fps: 120, mblur: false });
  const f = fixture(s);
  f.model.goTo("link");
  expect(f.model.options).toMatchObject({ format: "mp4", codec: "h264", scale: 0.5, fps: 60, quality: "high", mblur: false });
  // 4K is there for whoever wants it, and stays theirs.
  f.model.set("scale", 1);
  f.model.set("audio", false);
  f.model.goTo("file");
  expect(f.model.options).toMatchObject({ format: "prores", profile: "422hq", fps: 120, scale: 1, audio: false, mblur: false });
  // No half fits a page: the size is said in pixels, with even sides.
  Object.assign(s.project!, { width: 4096, height: 1716 });
  const wide = fixture(s);
  wide.model.goTo("link");
  expect(wide.model.options).toMatchObject({ scale: "custom", width: 1920, height: 804 });
});
test("the next version goes to the only link with one press, and says what is done", async () => {
  const s = initial();
  s.send = sending();
  const f = await mounted(s);
  f.model.goTo("link");
  await Bun.sleep(5);
  const { lines } = read(f.commits);
  expect(lines).toContain('ComboBox "Link" = "Launch Film · V3": Launch Film · V3 | — | New Link');
  expect(lines).toContain('Button "Send V3"');
  // What a link already has isn't asked again.
  expect(lines.some((l) => l.includes("Link Options") || l.includes('"Name"'))).toBe(false);
  f.model.draft(() => f.model.link.tell("n2", false));
  await event(f.root, named(f.root, "export.send").id, "click");
  await Bun.sleep(0);
  expect(sent(f)[0]).toMatchObject({ to: "link-1", done: ["n1"] });
  expect(sent(f)[0]).not.toHaveProperty("title");
  await f.root.dispose();
});
test("of several links none is picked for them, and two of a name say their day", async () => {
  const s = initial();
  s.send = sending(3);
  const f = await mounted(s);
  f.model.goTo("link");
  await Bun.sleep(5);
  expect(f.model.canSend).toBe(false);
  const links = read(f.commits).lines.find((l) => l.startsWith('ComboBox "Link"'))!;
  expect(links).toContain('= "Choose a Link"');
  expect(links).toMatch(/Launch Film · \S+ \S+ · V3 \| Launch Film · \S+ \S+ · V2 \| Test Screening · V1 \| — \| New Link/);
  await event(f.root, named(f.root, "export.link").id, "change", { value: "link-2" });
  await f.root.flush();
  expect(read(f.commits).lines).toContain('Button "Send V2"');
  await event(f.root, named(f.root, "export.link").id, "change", { value: "" });
  await f.root.flush();
  await event(f.root, named(f.root, "export.link.title").id, "input", { value: "Teaser" });
  f.model.draft(() => {
    f.model.link.password = "tulip";
    f.model.link.ends = 30;
    f.model.link.download = false;
  });
  await event(f.root, named(f.root, "export.send").id, "click");
  await Bun.sleep(0);
  expect(sent(f)[0]).toMatchObject({ to: null, done: [], title: "Teaser", password: "tulip", ends: 30, download: false });
  await f.root.dispose();
});
test("what stands in the way is said with the way out, before anything is drawn", async () => {
  const s = initial();
  const problem = { title: "Review links need Aero.", note: "Whoever opens the link needs nothing.", actions: [{ id: "workspace", label: "See Plans…" }] };
  s.send = { ...sending(0), problem };
  const f = await mounted(s);
  f.model.goTo("link");
  await Bun.sleep(5);
  expect(read(f.commits).lines).toContain('"Review links need Aero."');
  expect(f.model.canSend).toBe(false);
  await event(f.root, named(f.root, "export.link.workspace").id, "click");
  expect(sent(f, "export.send.press")).toEqual([{ action: "workspace" }]);
  await f.root.dispose();
  const long = initial();
  long.send = sending(0);
  Object.assign(long.project!, { duration: 20_000, workArea: [0, 60] });
  const g = fixture(long);
  g.model.goTo("link");
  expect(g.model.linkProblem).toBeUndefined();
  g.model.set("range", "all");
  expect(g.model.linkProblem?.title).toBe("It’s longer than 4 hours.");
  g.model.set("range", "work");
  g.model.customSize("width", 5000);
  expect(g.model.linkProblem?.title).toBe("That’s larger than a page plays.");
});
test("the host turns the sheet to a link, chosen", async () => {
  const s = initial();
  s.send = sending(3);
  const f = await mounted(s);
  await f.model.connect("export.fixture");
  s.send = { ...s.send, wanted: 1, to: "link-3" };
  await f.publish(s);
  await Bun.sleep(5);
  expect(f.model.linking).toBe(true);
  expect(read(f.commits).lines).toContain('Button "Send V1"');
  await f.root.dispose();
});
test("a video on its way leaves the sheet free and keeps no place in line", async () => {
  const s = initial();
  const job = { name: "Launch Film", format: "link", path: "", progress: 0.4, error: "", link: "Launch Film · V3" };
  s.queue = [
    { ...job, id: 1, status: "Sending" },
    { ...job, id: 2, status: "Pending", link: "Teaser · V1" },
    { ...job, id: 3, status: "Interrupted", link: "Trailer · V1", error: "The composition couldn’t be drawn." },
  ];
  const f = await mounted(s);
  expect(named(f.root, "export.start")).toBeTruthy();
  f.model.showQueue();
  await Bun.sleep(5);
  const { lines } = read(f.commits);
  expect(lines).toContain('"Launch Film · Uploading"');
  expect(lines).toContain('"Launch Film · Stopped"');
  expect(lines.filter((l) => l.startsWith('Button "Cancel'))).toHaveLength(2);
  expect(lines).toContain('Button "Render Pending" disabled (Render pending jobs)');
  expect(lines.some((l) => l.includes("Move up"))).toBe(false);
  await f.root.dispose();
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
test("off the Mac nothing speaks of a Mac", async () => {
  const seed = { ...initial(), system: "linux" as const };
  seed.run = { phase: "done", path: "/tmp/film.mp4" };
  globalThis.powermoveSystem = "linux";
  try {
    const f = await mounted(seed);
    const said = JSON.stringify([...f.root.host.nodes.values()].map((n) => n.props));
    expect(said).toContain("Show in Folder");
    expect(said).not.toMatch(/\bMac\b|in Finder|Touch ID/);
    await f.root.dispose();
  } finally {
    globalThis.powermoveSystem = undefined;
  }
});

test("Dolby Vision is a switch on a Mac alone", async () => {
  const offered = async (system?: "linux") => {
    const seed = initial();
    seed.project!.hdr = true;
    Object.assign(seed.options, { format: "mp4", dynamicRange: "hlg" });
    const f = await mounted({ ...seed, system });
    f.model.showMore(true);
    await f.root.flush();
    const ids = [...f.root.host.nodes.values()].map((n) => n.props.id);
    await f.root.dispose();
    return ids.includes("export.dolbyVision");
  };
  expect(await offered()).toBe(true);
  expect(await offered("linux")).toBe(false);
});

test("a small 4K processor target warns about file size beside Quality", async () => {
  const s = initial();
  s.options.quality = "draft";
  Object.assign(s.project!, { width: 3840, height: 2160, note: "4K files can be much larger." });
  s.capabilities.mp4 = {
    available: true, noHevc: true, needsOpenH264: true,
    processorMbps: { high: 24, max: 60 },
  };
  const f = await mounted(s);
  expect([...f.root.host.nodes.values()].some((n) => n.textContent === s.project!.note)).toBe(true);
  await f.root.dispose();
});

test("the processor codec has its own control and Cisco credit", async () => {
  const s = initial();
  s.openH264 = true;
  s.capabilities.mp4 = {
    available: true, noHevc: true, needsOpenH264: true,
    processorMbps: { high: 24, max: 60 },
  };
  const f = await mounted(s);
  const control = named(f.root, "export.openH264");
  expect(control.props.value).toBe(true);
  const copy = JSON.stringify(f.commits);
  expect(copy).toContain("OpenH264 Video Codec provided by Cisco Systems, Inc.");
  expect(copy).toContain("High · 24 Mbps");
  expect(copy).toContain("Max · 60 Mbps");
  await event(f.root, control.id, "change", { value: false });
  await Bun.sleep(5);
  expect(f.requests.at(-1)?.operation).toMatchObject({
    type: "command",
    command: "export.plan",
    args: { openH264: false },
  });
  expect(f.model.options).not.toHaveProperty("openH264");
  await f.root.dispose();
});
