import { expect, test } from "bun:test";
import { replay } from "../../../eval/native-wire";
import { read } from "../../../test/reader";
import { ProjectView, type ProjectViewProps } from "../index";
import { asset, comp, folder, projection } from "./fixtures";
import {
  card,
  event,
  find,
  layout,
  native,
  recorder,
} from "./helpers";
import { accessibleName, meta, status } from "../presentation";
import type { Input, Projection } from "../contract";

const multi = [asset("a"), asset("b")].map((r) => ({ ...r, selected: true }));
const huge = projection(Array.from({ length: 12 }, (_, i) => asset(`a${i}`)));
huge.page.total = 60_000;
huge.page.next = 12;
async function show(
  view: Projection | null,
  extra: Partial<ProjectViewProps> = {},
) {
  const { root, commits } = recorder();
  await root.render(
    <ProjectView
      view={view}
      input={() => {}}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={layout}
      {...extra}
    />,
  );
  const reading = read(commits);
  const { nodes } = root.inspect();
  await root.dispose();
  return { ...reading, nodes };
}
/** The panel around its items: the same in every state with a project. */
const HEADER = [
  'Group "Project"',
  'Button "Search Media" off',
  'Button "Add"',
  'List "Project media"',
];
const A = "a.mov, video, 1920 by 1080, 12 seconds, 48 megabytes";
const DETAIL = "MOV · 1920×1080 · 0:12 · 48 MB";
/** A card's caption: its size and length, the rest in its tip. */
const CARD = `"1920 × 1080 · 12 s" (${DETAIL})`;
const LOADING = `"Loading media…" (${DETAIL})`;
const item = (name: string, ...rest: string[]) => [
  `GenericContainer ${name}`,
  ...rest,
];

test.each<[string, Projection, string[], Partial<ProjectViewProps>?]>([
  [
    "a video",
    projection([asset()]),
    item(`"${A}"`, '"a.mov"', CARD),
  ],
  [
    "two selected videos, with what can be done to both",
    projection(multi),
    [
      ...item(`"${A}, selected" selected`, '"a.mov"', CARD),
      ...item(
        `"${A.replace("a.mov", "b.mov")}, selected" selected`,
        '"b.mov"',
        CARD,
      ),
      'Group "2 selected"',
      'Button "Delete selected media" (Delete Selected Media…)',
    ],
  ],
  [
    "the card the keyboard is on offers its actions",
    projection([{ ...asset(), focused: true }]),
    item(
      `"${A}"`,
      'Button "Show in Finder"',
      'Button "Add Layer from Asset"',
      'Button "Delete Media"',
      '"a.mov"',
      CARD,
    ),
  ],
  [
    "the open composition cannot be added to itself or deleted",
    projection([{ ...comp(), focused: true }]),
    item(
      '"Launch Film, composition, 1920 by 1080, 20 seconds, open in the timeline"',
      'GenericContainer "Open in the timeline"',
      'Button "Add Composition to Timeline" disabled',
      'Button "Delete Composition…" disabled',
      '"Launch Film"',
      '"1920 × 1080 · 20 s" (1920×1080 · 30 fps · 0:20)',
    ),
  ],
  [
    "a video still loading",
    projection([asset("a", "Loading")]),
    item(`"${A}, loading"`, '"Loading…"', '"a.mov"', LOADING),
  ],
  [
    "an import beside ready media",
    projection([asset(), asset("b", "Loading")]),
    [
      ...item(`"${A}"`, '"a.mov"', CARD),
      ...item(
        `"${A.replace("a.mov", "b.mov")}, loading"`,
        '"Loading…"',
        '"b.mov"',
        LOADING,
      ),
    ],
  ],
  [
    "an original not yet checked reads as ready",
    projection([asset("a", "Unknown")]),
    item(`"${A}"`, '"a.mov"', CARD),
  ],
  [
    "and as loading once checking takes long",
    projection([asset("a", "Unknown")]),
    item(`"${A}"`, '"Loading…"', '"a.mov"', LOADING),
    { unknownLoading: new Set(["a"]) },
  ],
  [
    "offline media says where it was",
    projection([asset("a", "Offline")]),
    item(
      `"${A}, offline"`,
      '"Missing"',
      '"a.mov"',
      '"Missing · /synthetic/a.mov"',
    ),
  ],
  [
    "media that will not decode says why",
    projection([asset("a", { Failed: "Synthetic decode failure" })]),
    item(
      `"${A}"`,
      '"Media unavailable"',
      '"a.mov"',
      '"Couldn’t load · Synthetic decode failure"',
    ),
  ],
  [
    "media whose file changed",
    projection([asset("a", { Changed: { source: "/synthetic/changed.mov" } })]),
    item(
      `"${A}, changed"`,
      '"a.mov"',
      '"Changed · /synthetic/changed.mov"',
    ),
  ],
  [
    "media kept in the cloud",
    projection([
      asset("a", { Cloud: { provider: "Fixture", download: "Stored" } }),
    ]),
    item(
      `"${A}, in cloud"`,
      '"In cloud"',
      '"a.mov"',
      '"Stored in Fixture · /synthetic/a.mov"',
    ),
  ],
  [
    "media coming down from the cloud cannot be asked for again",
    projection([
      {
        ...asset("a", {
          Cloud: { provider: "Fixture", download: "Downloading" },
        }),
        focused: true,
      },
    ]),
    item(
      `"${A}, in cloud"`,
      '"Downloading…"',
      'Button "Download from Cloud" disabled',
      'Button "Delete Media"',
      '"a.mov"',
      '"Downloading from Fixture…"',
    ),
  ],
  [
    "a download that failed says why",
    projection([
      asset("a", {
        Cloud: {
          provider: "Fixture",
          download: { Failed: "Synthetic failure" },
        },
      }),
    ]),
    item(
      `"${A}, in cloud"`,
      '"In cloud"',
      '"a.mov"',
      '"Download failed · Synthetic failure"',
    ),
  ],
  [
    "files dragged over the panel",
    { ...projection([folder(), asset()]), external_drag: true },
    [
      ...item('"Shots, folder, 4 items"', '"Shots"', '"4 items"'),
      ...item(`"${A}"`, '"a.mov"', CARD),
      'Group "Add to Project Media"',
      '"Drops here don’t touch the timeline."',
    ],
  ],
  [
    "a folder being renamed",
    { ...projection([folder()]), renaming: { Folder: "f" } },
    item(
      '"Shots, folder, 4 items"',
      'TextInput "Shots" = "Shots"',
      '"4 items"',
    ),
  ],
  [
    "an empty project",
    projection(),
    ['Group "Add media"', '"Drag files here or import from your computer."'],
  ],
  ["a project being restored", projection(), [], { restoring: true }],
  [
    "a project slow to restore",
    projection(),
    ['"Loading media…"'],
    { restoring: true, restoringEmptyAfterDelay: true },
  ],
])("%s", async (_, view, items, extra) => {
  expect((await show(view, extra)).lines).toEqual([...HEADER, ...items]);
});

test("linked folders say how their link stands, in both views", async () => {
  const link =
    "(Linked to /synthetic/Finder. Changes in Finder appear here. Renaming it here doesn't rename the folder on disk.)";
  for (const [sync, viewMode, says] of [
    ["Synced", "grid", "4 items"],
    ["Synced", "list", "4"],
    ["Syncing", "grid", "Syncing…"],
    ["Syncing", "list", "Syncing…"],
    ["NotFound", "grid", "Folder not found"],
    ["NotFound", "list", "Folder not found"],
  ] as const) {
    const row = folder();
    if ("Folder" in row.data) {
      row.data.Folder.link = { path: "/synthetic/Finder" };
      row.data.Folder.sync = sync;
    }
    expect((await show(projection([row]), { viewMode })).lines).toEqual([
      'Group "Project"',
      'TextInput "Search media" = ""',
      'List "Project media"',
      ...(viewMode === "list" ? ['Button "Folders" open', '"Folders"', '"1"'] : []),
      ...item(`"Shots, folder, 4 items" ${link}`, '"Shots"', `"${says}"`),
      'Button "Import Media"',
      'Button "New Composition"',
    ]);
  }
});

test("without a project nothing can be searched or added", async () => {
  const { lines, tabStops } = await show(null);
  expect(lines).toEqual([
    'Group "Project"',
    'Button "Search Media" off disabled',
    'Button "Add" disabled',
    'List "Project media"',
    'Group "No Project"',
    '"Open a project to see its media."',
  ]);
  expect(tabStops).toEqual(["Project media"]);
});

test("the editor disables both footer actions without a connected project", async () => {
  for (const view of [null, projection()]) {
    const { lines } = await show(view, {
      viewMode: "list",
      transportFailed: !!view,
    });
    expect(lines.slice(-2)).toEqual([
      'Button "Import Media" disabled',
      'Button "New Composition" disabled',
    ]);
  }
});

test("an empty folder shows the way back", async () => {
  const view = projection([]);
  view.folder = "f";
  view.crumbs = [{ id: "f", name: "Shots", parent: null, items: 0 }];
  expect((await show(view)).lines).toEqual([
    ...HEADER.slice(0, 3),
    'GenericContainer "Folder path"',
    'Button "Media"',
    '" / "',
    'Button "Shots" = "current location"',
    'List "Project media"',
    'Group "This folder is empty"',
    '"Drag media or files here."',
  ]);
});

test("when the panel stops hearing from the host, it says so and locks changes", async () => {
  const { lines } = await show(projection([{ ...asset(), focused: true }]), {
    transportFailed: true,
    errorSequence: 1,
  });
  expect(lines).toEqual([
    'Group "Project"',
    'Button "Search Media" off',
    'Button "Add" disabled',
    'Status "Error"',
    '"Project media isn’t updating right now."',
    'List "Project media"',
    ...item(
      `"${A}"`,
      'Button "Show in Finder" disabled',
      'Button "Add Layer from Asset" disabled',
      'Button "Delete Media" disabled',
      '"a.mov"',
      CARD,
    ),
  ]);
});

test("the dragged card and the folder under it are marked for the native drag", async () => {
  const drag: Projection = {
    ...projection([{ ...asset(), selected: true }]),
    drag: {
      primary: { Asset: "a" },
      assets: ["a"],
      name: "a.mov",
      kind: "video",
      duration: 12,
      copy_to_timeline: true,
      move_to_bin: true,
    },
  };
  const state = async (view: Projection) =>
    (await show(view)).nodes.find((n) => (n.props.attr as any)?.item)!.props
      .state;
  expect(await state(drag)).toMatchObject({ dragging: true });
  expect(await state({ ...drag, drag: null })).toMatchObject({
    dragging: false,
  });
  const onto = { ...projection([folder()]), drop_target: { folder: "f" } };
  expect(await state(onto)).toMatchObject({ dropTarget: true });
  expect(await state({ ...onto, drop_target: null })).toMatchObject({
    dropTarget: false,
  });
});

test("60,000 items draw one page, and the list knows its full length", async () => {
  const { lines, nodes } = await show(huge);
  expect(lines.filter((l) => /^"a\d+\.mov"$/.test(l))).toEqual(
    Array.from({ length: 12 }, (_, i) => `"a${i}.mov"`),
  );
  expect(nodes.length).toBeLessThan(200);
  expect(
    nodes.find((n) => n.props.label === "Project media")!.props.attr,
  ).toEqual({ rowCount: 60_000, multiselectable: true });
});

test("hover actions appear, never become Tab stops and disappear during a drag", async () => {
  const { root, commits } = recorder();
  let view = projection([asset()]);
  const render = () =>
    root.render(
      <ProjectView
        view={view}
        input={() => {}}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={layout}
      />,
    );
  await render();
  expect(find(root, "Show in Finder")).toBeUndefined();
  await event(root, card(root, "a").id, "pointermove");
  const hovered = read(commits);
  expect(hovered.lines).toEqual([
    ...HEADER,
    ...item(
      `"${A}"`,
      'Button "Show in Finder"',
      'Button "Add Layer from Asset"',
      'Button "Delete Media"',
      '"a.mov"',
      CARD,
    ),
  ]);
  expect(hovered.tabStops).toEqual(["Search Media", "Add", "Project media"]);
  view = {
    ...view,
    drag: {
      primary: { Asset: "a" },
      assets: ["a"],
      name: "a.mov",
      kind: "video",
      duration: 12,
      copy_to_timeline: true,
      move_to_bin: true,
    },
  };
  await render();
  expect(find(root, "Show in Finder")).toBeUndefined();
  await root.dispose();
});
test("search Escape clears, then closes; no-results copy uses exact query", async () => {
  const { root, commits } = recorder();
  const inputs: Input[] = [];
  let view = projection([asset()]);
  const render = () =>
    root.render(
      <ProjectView
        view={view}
        input={(i) => inputs.push(i)}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={layout}
      />,
    );
  await render();
  await event(root, find(root, "Search Media").id, "click");
  await event(root, find(root, "Search media").id, "input", {
    value: "not here",
    composing: false,
  });
  expect(inputs.at(-1)).toEqual({
    Filter: { query: "not here", kind: null, missing_only: false, proxy: null },
  });
  view = { ...projection(), query: "not here" };
  await render();
  // Typed text stays in the native field; the panel never sends it back.
  expect(find(root, "Search media").props.value).toBe("not here");
  expect(read(commits).lines).toEqual([
    'Group "Project"',
    'Button "Search Media" on',
    'Button "Add"',
    'TextInput "Search media" = ""',
    'List "Project media"',
    '"No media matches “not here”"',
  ]);
  await event(root, find(root, "Search media").id, "keydown", {
    key: "Escape",
  });
  expect(find(root, "Search media").props.value).toBe("");
  await event(root, find(root, "Search media").id, "keydown", {
    key: "Escape",
  });
  expect(find(root, "Search media")).toBeUndefined();
  await root.dispose();
});
test("one grid Tab stop; header, search, crumbs, grid, selection order", async () => {
  const { root, commits } = recorder();
  const view = projection(multi);
  view.folder = "f";
  view.crumbs = [{ id: "f", name: "Shots", parent: null, items: 2 }];
  await root.render(
    <ProjectView
      view={view}
      input={() => {}}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={layout}
    />,
  );
  await event(root, find(root, "Search Media").id, "click");
  const r = replay(commits).at(-1)!;
  expect(r.focusOrder.map((id: number) => r.nodes[id].props.label)).toEqual([
    "Search Media",
    "Add",
    "Search media",
    "Media",
    "Project media",
    "Delete selected media",
  ]);
  expect(
    root
      .inspect()
      .nodes.filter((n) => n.props.role === "cell")
      .every((n) => n.props.tabIndex === -1),
  ).toBe(true);
  await root.dispose();
});
test("Add, a crumb and Delete send what they name", async () => {
  const { root } = recorder();
  const view = projection(multi);
  view.folder = "f";
  view.crumbs = [{ id: "f", name: "Shots", parent: null, items: 2 }];
  const sent: Input[] = [];
  const menus: unknown[] = [];
  await root.render(
    <ProjectView
      view={view}
      input={(value) => void sent.push(value)}
      menu={(id) => void menus.push(id)}
      page={() => {}}
      native={native}
      layout={layout}
    />,
  );
  for (const label of ["Add", "Media", "Shots", "Delete selected media"])
    await event(root, find(root, label).id, "click");
  expect(menus).toEqual([null]);
  expect(sent).toEqual([
    { OpenFolder: null },
    { OpenFolder: "f" },
    { Invoke: "DeleteAssets" },
  ]);
  await root.dispose();
});

test("native row windows request only their item window", async () => {
  const pages: unknown[] = [];
  const { root } = recorder();
  await root.render(
    <ProjectView
      view={huge}
      input={() => {}}
      menu={() => {}}
      page={(...p) => pages.push(p)}
      native={native}
      layout={layout}
    />,
  );
  const virtual = root.inspect().nodes.find((n) => n.type === "virtual-list")!;
  expect(virtual.props.count).toBe(30_000);
  // Rows 100..106 with as many again each side: rows 94..112, two columns.
  await event(root, virtual.id, "rangechange", { range: [100, 106] });
  expect(pages).toEqual([[188, 36]]);
  await event(root, virtual.id, "rangechange", { range: [0, 3000] });
  expect(pages.length).toBe(1);
  await root.dispose();
});
test("exact asset, composition and folder spoken values", () => {
  expect(accessibleName(asset())).toBe(
    "a.mov, video, 1920 by 1080, 12 seconds, 48 megabytes",
  );
  expect(accessibleName(comp())).toBe(
    "Launch Film, composition, 1920 by 1080, 20 seconds, open in the timeline",
  );
  expect(accessibleName(folder())).toBe("Shots, folder, 4 items");
  expect(accessibleName({ ...asset(), selected: true })).toEndWith(
    ", selected",
  );
  expect(meta(asset())).toBe("MOV · 1920×1080 · 0:12 · 48 MB");
  expect(meta(comp(), true)).toBe("1920×1080 · 30 fps");
  // A still shows no running time, as its tile's badge.
  const still = asset("s");
  if ("Asset" in still.data) {
    Object.assign(still.data.Asset[0], { kind: "image", format: "jpg" });
    expect(meta(still)).toBe("JPG · 1920×1080 · 48 MB");
    expect(accessibleName(still)).not.toContain("seconds");
  }
  const unknown = asset("x", "Unknown");
  if ("Asset" in unknown.data) {
    Object.assign(unknown.data.Asset[0], {
      width: null,
      height: null,
      duration: null,
      bytes: null,
      format: null,
    });
    expect(meta(unknown)).toBe("");
    unknown.data.Asset[1].availability = "Ready";
    expect(meta(unknown)).toBe("Ready to use");
  }
  expect(
    status(
      "Unknown",
      (asset().data as { Asset: [import("../contract").Asset, unknown] })
        .Asset[0],
    ),
  ).toBeNull();
});

test("native marquee driver emits model inputs; cards and nested actions keep ownership", async () => {
  const { root } = recorder();
  const inputs: Input[] = [];
  const driver = {
    ...native,
    marquee(
      phase: "begin" | "move" | "end" | "cancel",
      event: import("../../../src").SurfaceEvent,
      emit: (i: Input) => void,
    ) {
      if (phase === "begin")
        emit({
          BeginMarquee: {
            pointer: event.pointerId!,
            modifiers: {
              meta: false,
              control: false,
              alt: false,
              shift: false,
            },
          },
        });
      if (phase === "move")
        emit({
          MarqueeHits: {
            pointer: event.pointerId!,
            activated: true,
            ids: ["a"],
          },
        });
      if (phase === "end" || phase === "cancel")
        emit({ EndMarquee: { pointer: event.pointerId! } });
    },
  };
  await root.render(
    <ProjectView
      view={projection([asset()])}
      input={(i) => inputs.push(i)}
      menu={() => {}}
      page={() => {}}
      native={driver}
      layout={layout}
    />,
  );
  const grid = find(root, "Project media").id;
  await event(root, grid, "pointerdown", {
    pointerId: 7,
    x: 10,
    y: 10,
    button: 0,
  });
  await event(root, grid, "pointermove", { pointerId: 7, x: 90, y: 90 });
  await event(root, grid, "pointerup", { pointerId: 7 });
  expect(
    inputs.map((i) => (typeof i === "object" ? Object.keys(i)[0] : i)),
  ).toEqual(["BeginMarquee", "MarqueeHits", "EndMarquee"]);
  inputs.length = 0;
  await event(root, card(root, "a").id, "pointerdown", {
    pointerId: 7,
    button: 0,
  });
  expect(inputs.length).toBe(1);
  expect(inputs[0]).toHaveProperty("Pointer");
  await root.dispose();
});
test("F2 requests folder rename; a composing field cannot commit", async () => {
  const { root } = recorder();
  const inputs: Input[] = [];
  let view = projection([{ ...folder(), focused: true }]);
  const render = () =>
    root.render(
      <ProjectView
        view={view}
        input={(i) => inputs.push(i)}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={layout}
      />,
    );
  await render();
  await event(root, find(root, "Project media").id, "keydown", { key: "F2" });
  expect(inputs.at(-1)).toEqual({ BeginRename: { Folder: "f" } });
  view = { ...view, renaming: { Folder: "f" } };
  await render();
  const field = root
    .inspect()
    .nodes.find((n) => n.type === "input" && n.props.label === "Shots")!;
  await event(root, field.id, "keydown", { key: "Enter", composing: true });
  expect(inputs.length).toBe(1);
  await event(root, field.id, "keydown", { key: "Escape" });
  expect(inputs.at(-1)).toBe("CancelRename");
  await root.dispose();
});
test("menu copy, separators, shortcuts and eligibility match the spec", async () => {
  const { menuEntries } = await import("../presentation");
  expect(
    menuEntries([
      { command: "NewComposition", enabled: true },
      { command: { NewFolder: null }, enabled: true },
      { command: "ImportFiles", enabled: true },
      { command: { ImportFolder: null }, enabled: true },
    ]),
  ).toEqual([
    {
      command: "NewComposition",
      enabled: true,
      label: "New Composition…",
      separatorBefore: false,
      shortcut: "⌘N",
    },
    {
      command: { NewFolder: null },
      enabled: true,
      label: "New Folder",
      separatorBefore: false,
    },
    {
      command: "ImportFiles",
      enabled: true,
      label: "Import Media…",
      separatorBefore: true,
      shortcut: "⌘I",
    },
    {
      command: { ImportFolder: null },
      enabled: true,
      label: "Import Folder…",
      separatorBefore: false,
    },
  ]);
  expect(
    menuEntries(
      [
        { command: { Replace: "a" }, enabled: true },
        { command: "DeleteAssets", enabled: true },
      ],
      asset("a", "Offline"),
      2,
    ).map((e) => e.label),
  ).toEqual(["Locate File…", "Delete Selected Media…"]);
});
test("missing-only listing says so; Show All and search keep or clear it", async () => {
  const { root } = recorder();
  const inputs: Input[] = [];
  const view = { ...projection([asset()]), missing_only: true };
  await root.render(
    <ProjectView
      view={view}
      input={(i) => inputs.push(i)}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={layout}
    />,
  );
  expect(JSON.stringify(root.inspect().nodes)).toContain("Missing files only");
  await event(root, find(root, "Search Media").id, "click");
  await event(root, find(root, "Search media").id, "input", {
    value: "clip",
    composing: false,
  });
  expect(inputs.at(-1)).toEqual({
    Filter: { query: "clip", kind: null, missing_only: true, proxy: null },
  });
  await event(root, find(root, "Show All").id, "click");
  expect(inputs.at(-1)).toEqual({
    Filter: { query: "clip", kind: null, missing_only: false, proxy: null },
  });
  await root.dispose();
});
test("the search field follows a query the host set, not late answers to typing", async () => {
  const { root } = recorder();
  const inputs: Input[] = [];
  let view = projection([asset()]);
  const render = () =>
    root.render(
      <ProjectView
        view={view}
        input={(i) => inputs.push(i)}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={layout}
      />,
    );
  await render();
  await event(root, find(root, "Search Media").id, "click");
  await event(root, find(root, "Search media").id, "input", {
    value: "c",
    composing: false,
  });
  // A publication queued before the keystroke lands late with "".
  view = { ...view, query: "" };
  await render();
  expect(find(root, "Search media").props.value).toBe("c");
  await event(root, find(root, "Search media").id, "input", {
    value: "cl",
    composing: false,
  });
  // The model answers the first keystroke after the second was typed.
  view = { ...view, query: "c" };
  await render();
  expect(find(root, "Search media").props.value).toBe("cl");
  view = { ...view, query: "cl" };
  await render();
  expect(find(root, "Search media").props.value).toBe("cl");
  // The status line's missing files clear the search on the host.
  view = { ...view, query: "", missing_only: true, host_filter: 1 };
  await render();
  const field = find(root, "Search media");
  expect(field.props.value).toBe("");
  expect((field.props.metadata as { hostValue: number }).hostValue).toBe(65536);
  // At rest the field shows what filters the list, whoever set it.
  view = { ...view, query: "cl", host_filter: 1 };
  await render();
  expect(find(root, "Search media").props.value).toBe("cl");
  await root.dispose();
});
test("PM-342: Escape's clear replaces the field's text, even while it is typed in", async () => {
  const { root } = recorder();
  const inputs: Input[] = [];
  const view = { ...projection([asset()]), query: "typ" };
  await root.render(
    <ProjectView
      view={view}
      input={(i) => inputs.push(i)}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={layout}
    />,
  );
  await event(root, find(root, "Search Media").id, "click");
  const revision = () =>
    (find(root, "Search media").props.metadata as { hostValue: number })
      .hostValue;
  const before = revision();
  await event(root, find(root, "Search media").id, "keydown", {
    key: "Escape",
  });
  expect(find(root, "Search media").props.value).toBe("");
  expect(revision()).not.toBe(before);
  expect(inputs.at(-1)).toMatchObject({ Filter: { query: "" } });
  await root.dispose();
});
test("the search field never shows its placeholder over a filtered list", async () => {
  const { root } = recorder();
  const draw = (view: Projection) =>
    root.render(
      <ProjectView
        view={view}
        input={() => {}}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={layout}
      />,
    );
  // The panel drawn again (a new view) while the model filters by "pex".
  await draw({ ...projection([asset()]), query: "pex" });
  await event(root, find(root, "Search Media").id, "click");
  expect(find(root, "Search media").props.value).toBe("pex");
  // Cleared by the person: the field and the filter are empty together.
  await event(root, find(root, "Search media").id, "input", {
    value: "",
    composing: false,
  });
  expect(find(root, "Search media").props.value).toBe("");
  await draw({ ...projection([asset()]), query: "" });
  expect(find(root, "Search media").props.value).toBe("");
  await root.dispose();
});
test("the editor offers import and new composition below the media and sizes grid rows by column", async () => {
  const { root, commits } = recorder();
  const sent: Input[] = [];
  const widths: number[] = [];
  const view = projection([asset("a"), asset("b"), asset("c")]);
  const render = (mode: "list" | "grid") =>
    root.render(
      <ProjectView
        view={view}
        input={(value) => void sent.push(value)}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={
          mode === "grid"
            ? { columns: 2, rowHeight: 140, thumbWidth: 160, thumbHeight: 90 }
            : { columns: 1, rowHeight: 28 }
        }
        viewMode={mode}
        onWidth={(w) => widths.push(w)}
      />,
    );
  await render("list");
  expect(replay(commits).at(-1)!.diagnostics).toEqual([]);
  const labels = () => read(commits).lines;
  expect(labels()[1]).toBe('TextInput "Search media" = ""');
  expect(labels().slice(-2)).toEqual([
    'Button "Import Media"',
    'Button "New Composition"',
  ]);
  for (const gone of ["List", "Grid", "Search Media", "Add"])
    expect(find(root, gone)).toBeUndefined();
  const importButton = find(root, "Import Media");
  expect(importButton.props.attr).toMatchObject({ symbol: "folder" });
  expect(importButton.children).toEqual([]);
  await event(root, importButton.id, "click");
  await event(root, find(root, "New Composition").id, "click");
  expect(sent).toEqual([
    { Invoke: "ImportFiles" },
    { Invoke: "NewComposition" },
  ]);
  // In a list each row leads with its thumbnail; its name stands beside it.
  const said = (id: number): string => {
    const node = root.inspect().nodes.find((n) => n.id === id)!;
    return node.text + node.children.map(said).join("");
  };
  expect(card(root, "a").children.map(said)).toEqual(["", "a.mov", "0:12"]);
  await render("grid");
  const list = root.inspect().nodes.find((n) => n.type === "virtual-list")!;
  expect(list.props.metadata).toEqual({ fixedItems: true });
  // The host's rangechange carries the grid's width.
  await event(root, list.id, "rangechange", { range: [0, 2], width: 412 });
  expect(widths).toEqual([412]);
  // Three cards in two columns: the short last row keeps a space beside c.
  const nodes = root.inspect().nodes;
  const rows = list.children.map((id) => nodes.find((n) => n.id === id)!);
  expect(rows.map((r) => r.children.length)).toEqual([2, 2]);
  for (const id of ["a", "b", "c"])
    expect(card(root, id).props.style).toMatchObject({
      flexGrow: 1,
      flexBasis: { token: "metrics.thumbnail_min" },
    });
  const report = replay(commits).at(-1)!;
  expect(report.diagnostics).toEqual([]);
  await root.dispose();
});
test("the page asked for leaves room for media imported later", async () => {
  const { root } = recorder();
  const pages: [number, number][] = [];
  const view = projection([asset("a"), asset("b")]);
  await root.render(
    <ProjectView
      view={view}
      input={() => {}}
      menu={() => {}}
      page={(offset, limit) => pages.push([offset, limit])}
      native={native}
      layout={{ columns: 2, rowHeight: 140 }}
    />,
  );
  const list = root.inspect().nodes.find((n) => n.type === "virtual-list")!;
  // The host's visible range stops at the rows there are (one row of two).
  await event(root, list.id, "rangechange", { range: [0, 1], width: 300 });
  const [offset, limit] = pages.at(-1)!;
  expect(offset).toBe(0);
  // Not the two items there are now: a third imported later must arrive
  // with the next publication, without a scroll asking again.
  expect(limit).toBeGreaterThanOrEqual(96);
  await root.dispose();
});
test("keys on a clicked card reach the grid: Space previews, arrows move", async () => {
  const { root } = recorder();
  const inputs: Input[] = [];
  const view = projection([asset("a"), asset("b")]);
  view.page.rows[0].focused = true;
  view.focused = view.page.rows[0].id;
  await root.render(
    <ProjectView
      view={view}
      input={(i) => inputs.push(i)}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={{ columns: 2, rowHeight: 140 }}
    />,
  );
  // A click focuses the card, so the key's target is the card itself.
  await event(root, card(root, "a").id, "keydown", { key: " " });
  await event(root, card(root, "a").id, "keydown", { key: "ArrowRight" });
  expect(
    inputs.map((i) => (i as { GridKey?: { key: string } }).GridKey?.key),
  ).toEqual(["Space", "Right"]);
  await root.dispose();
});
test("scrolling inside the rows loaded asks for no new page", async () => {
  const { root } = recorder();
  const pages: unknown[] = [];
  const draw = (view: Projection) =>
    root.render(
      <ProjectView
        view={view}
        input={() => {}}
        menu={() => {}}
        page={(...p) => pages.push(p)}
        native={native}
        layout={layout}
      />,
    );
  await draw(huge);
  const list = () =>
    root.inspect().nodes.find((n) => n.type === "virtual-list")!;
  // Every wheel event reports the range; most leave it where it was.
  for (let i = 0; i < 5; i++)
    await event(root, list().id, "rangechange", { range: [100, 106] });
  expect(pages).toEqual([[188, 36]]);
  // The page arrives: rows 94..112. Scrolling inside them asks for nothing
  // (the host scrolls the rows it has); past them, the next page.
  const loaded = projection(
    Array.from({ length: 36 }, (_, i) => asset(`b${i}`)),
  );
  loaded.page.total = 60_000;
  loaded.page.offset = 188;
  await draw(loaded);
  for (const range of [
    [101, 107],
    [94, 100],
    [106, 112],
  ] as [number, number][])
    await event(root, list().id, "rangechange", { range });
  expect(pages).toEqual([[188, 36]]);
  await event(root, list().id, "rangechange", { range: [110, 116] });
  expect(pages).toEqual([
    [188, 36],
    [208, 36],
  ]);
  await root.dispose();
});

test("list video uses its resolved poster resource", async () => {
  const row = asset();
  if ("Asset" in row.data) row.data.Asset[1].poster = "poster-video";
  const { root, commits } = recorder();
  await root.render(
    <ProjectView
      view={projection([row])}
      input={() => {}}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={layout}
      viewMode="list"
      posters={new Map([["poster-video", "thumb/video"]])}
    />,
  );
  const report = replay(commits).at(-1)!;
  expect(report.accepted).toBe(true);
  expect(
    Object.values(report.nodes).some(
      (node: any) => node.props.resource === "thumb/video",
    ),
  ).toBe(true);
  await root.dispose();
});

test("readiness refresh keeps an existing poster unchanged in grid and list", async () => {
  for (const viewMode of ["grid", "list"] as const) {
    const { root, commits } = recorder();
    const draw = async (availability: "Ready" | "Unknown", delayed = false) => {
      const row = asset("a", availability);
      if ("Asset" in row.data) row.data.Asset[1].poster = "last-good";
      const view = projection([row]);
      await root.render(
        <ProjectView
          view={view}
          input={() => {}}
          menu={() => {}}
          page={() => {}}
          native={native}
          layout={layout}
          viewMode={viewMode}
          posters={new Map([["last-good", "thumb/last-good"]])}
          unknownLoading={delayed ? new Set(["a"]) : undefined}
        />,
      );
      const image = root.inspect().nodes.find(
        (node) => node.props.resource === "thumb/last-good",
      )!;
      expect(image).toBeDefined();
      return { id: image.id, style: image.props.style };
    };
    const ready = await draw("Ready");
    expect(await draw("Unknown")).toEqual(ready);
    expect(await draw("Unknown", true)).toEqual(ready);
    expect(await draw("Ready")).toEqual(ready);
    for (const report of replay(commits)) expect(report.accepted).toBe(true);
    await root.dispose();
  }
});

test("virtual project viewport has a single scroll owner across thumbnail refreshes", async () => {
  const { root } = recorder();
  let previous: number | undefined;
  for (const status of ["Loading", "Ready"] as const) {
    await root.render(
      <ProjectView
        view={projection([asset("a", status), asset("b")])}
        input={() => {}}
        menu={() => {}}
        page={() => {}}
        native={native}
        layout={layout}
      />,
    );
    const list = root.inspect().nodes.find((n) => n.type === "virtual-list")!;
    const outer = find(root, "Project media");
    expect(outer.props.metadata).toHaveProperty("scrollOwner", "child");
    expect(list.props.metadata).toHaveProperty("fixedItems", true);
    if (previous !== undefined) expect(list.id).toBe(previous);
    previous = list.id;
  }
  await root.dispose();
});

function metaFlag(metadata: unknown, name: string) {
  return typeof metadata === "object" && metadata !== null &&
    name in metadata && (metadata as Record<string, unknown>)[name] === true;
}

test("grid selection uses a clipped ring and text-only truncation tooltips", async () => {
  const { root } = recorder();
  const row = { ...comp(), selected: true };
  await root.render(
    <ProjectView
      view={projection([row])}
      input={() => {}}
      menu={() => {}}
      page={() => {}}
      native={native}
      layout={layout}
    />,
  );
  const nodes = root.inspect().nodes;
  const cell = nodes.find((n) => n.props.role === "cell")!;
  expect(cell.props.title).toBeUndefined();
  expect(cell.props.metadata).toHaveProperty("selectionRingOnly", true);
  expect(cell.props.style).toHaveProperty("borderRadius", { token: "metrics.control_radius" });
  const dot = find(root, "Open in the timeline");
  expect(dot.props.style).toHaveProperty("right", { token: "metrics.media_open_dot_inset" });
  expect(dot.props.style).toHaveProperty("bottom", { token: "metrics.media_open_dot_inset" });
  expect(
    nodes.filter((n) => metaFlag(n.props.metadata, "tooltipWhenTruncated")).length,
  ).toBe(2);
  await root.dispose();
});

test("all media kinds rename inline in grid and list without opening the tile", async () => {
  for (const row of [asset(), comp(), folder()]) {
    for (const viewMode of ["grid", "list"] as const) {
      const { root, commits } = recorder();
      const inputs: Input[] = [];
      let view = projection([{ ...row, focused: true }]);
      const render = () =>
        root.render(
          <ProjectView
            view={view}
            input={(i) => inputs.push(i)}
            menu={() => {}}
            page={() => {}}
            native={native}
            layout={layout}
            viewMode={viewMode}
          />,
        );
      await render();
      for (const key of ["F2", "Enter"]) {
        await event(root, find(root, "Project media").id, "keydown", { key });
        expect(inputs.at(-1)).toEqual({ BeginRename: row.id });
      }
      const name = root
        .inspect()
        .nodes.find(
          (n) =>
            metaFlag(n.props.metadata, "tooltipWhenTruncated") &&
            n.props.title ===
              ("Asset" in row.data
                ? row.data.Asset[0].name
                : "Composition" in row.data
                  ? row.data.Composition.name
                  : row.data.Folder.name),
        )!;
      inputs.length = 0;
      await event(root, name.id, "doubleclick");
      expect(inputs).toEqual([{ BeginRename: row.id }]);
      view = { ...view, renaming: row.id };
      await render();
      // The first published field must contain the name: native focus
      // selects its prefix before a later value update could fill it.
      for (const report of replay(commits)) {
        for (const node of Object.values(report.nodes) as any[]) {
          if (node.props.metadata?.inlineRename)
            expect(node.props.value).toBe(name.props.title);
        }
      }
      const field = root
        .inspect()
        .nodes.find(
          (n) => n.type === "input" && metaFlag(n.props.metadata, "inlineRename"),
        )!;
      expect(field).toBeDefined();
      expect(field.props.metadata).toHaveProperty("cancelChange", true);
      expect(field.props.value).toBe(name.props.title);
      await event(root, field.id, "input", { value: "Draft name" });
      view = structuredClone(view); // A thumbnail/projection publication.
      await render();
      expect(
        root.inspect().nodes.find((n) => n.id === field.id)?.props.value,
      ).toBe("Draft name");
      if ("Asset" in row.id) expect(field.props.metadata).toHaveProperty("selectionEnd", 1);
      await event(root, field.id, "change", { value: "New name" });
      expect(inputs.at(-1)).toEqual({
        CommitRename: { id: row.id, value: "New name" },
      });
      await event(root, field.id, "keydown", { key: "Escape" });
      expect(inputs.at(-1)).toBe("CancelRename");
      await root.dispose();
    }
  }
});
