import { test, expect } from "bun:test";
import { fileURLToPath } from "node:url";
import { createRoot, type Commit, type SnapshotNode } from "../../src/index";
import type { SurfaceRoot } from "../../src/renderer";
import { SettingsPanel, versionMeta } from "./index";
import { fixture, extension, bindings } from "./fixtures";
import type {
  Publication,
  SettingsModel,
  ShortcutRow,
  SpeechModel,
} from "./model";
import type { Row, Section } from "./catalogue";
import { read } from "../../test/reader";

function recorder() {
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  return { root, commits };
}
/** Settings open on `section`, its controls connected as the app connects them. */
async function show(
  section: Section,
  patch: Partial<Publication> = {},
  act: (model: SettingsModel) => void | Promise<void> = () => {},
) {
  const { model } = fixture();
  model.show(section);
  const rows = new Map<string, Row>(
    [...model.rows, ...(patch.rows ?? [])].map((row) => [row.id, row]),
  );
  model.publish({
    ...model.publication,
    revision: 2,
    ...patch,
    rows: [...rows.values()].map((row) => ({
      ...row,
      binding: `test-lease.${row.id}`,
    })),
  });
  await act(model);
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  const reading = read(commits);
  const { nodes } = root.inspect();
  root.dispose();
  model.dispose();
  return { ...reading, nodes };
}
const page = (title: string, ...rest: string[]) => [
  'Group "Settings"',
  `Group "${title}"`,
  ...rest,
];
const MEMORY_LIMIT = [
  'Group "Playback"',
  '"Frames kept in memory so replays are instant."',
  'ComboBox "Preview Memory Limit" = "256 MB": Off | 128 MB | 256 MB | 512 MB | 1 GB | 2 GB',
];

test("Providers: a sign-in waiting on the browser takes its code, reopens its page or stops", async () => {
  const waiting: Row = {
    id: "providers.claude",
    section: "providers",
    group: "Anthropic (Claude Code)",
    label: "Sign in with Claude",
    detail: "Finish signing in in your browser.",
    control: "action",
    action: "providers.claude.cancel",
    actionLabel: "Cancel",
    secondaryAction: "providers.claude.open-sign-in",
    secondaryActionLabel: "Open Sign-In Page",
  };
  const buttons = async (row: Row) =>
    (await show("providers", { rows: [row] })).lines.filter((line) =>
      /"(Enter Code…|Open Sign-In Page|Cancel)"/.test(line),
    );
  expect(await buttons(waiting)).toEqual(['Button "Open Sign-In Page"', 'Button "Cancel"']);
  expect(
    await buttons({
      ...waiting,
      codeAction: "providers.claude.enter-code",
      codeActionLabel: "Enter Code…",
    }),
  ).toEqual(['Button "Enter Code…"', 'Button "Open Sign-In Page"', 'Button "Cancel"']);
});

test("Project: old notes can be shown or deleted, and say where they may remain", async () => {
  const project = { id: "P", name: "Launch Film" };
  const notes: Row = {
    id: "project.notes",
    section: "project",
    group: "Project Notes",
    label: "Old Notes",
    detail: "Save backups and earlier undo history may still contain them after you delete them.",
    control: "action",
    action: "notes.delete",
    actionLabel: "Delete Notes…",
    secondaryAction: "notes.show",
    secondaryActionLabel: "Show…",
  };
  const lines = async (rows: Row[]) =>
    (await show("project", { project, rows })).lines.filter((line) => /Notes|Show…|backups/.test(line));
  expect(await lines([])).toEqual([]);
  const shown = await lines([notes]);
  expect(shown).toContain('Button "Show…"');
  expect(shown).toContain('Button "Delete Notes…"');
  expect(shown.join("\n")).toContain("backups");
});

test("General: each choice with its value, in groups", async () => {
  const general = await show("general");
  // The sections and the search field are AppKit's, beside the page.
  expect(general.lines).toEqual(
    page(
      "General",
      'RadioGroup "Appearance"',
      'RadioButton "Match System" on',
      'RadioButton "Light" off',
      'RadioButton "Dark" off',
      ...MEMORY_LIMIT,
      'Group "Windows"',
      'RadioGroup "Open Projects In"',
      'RadioButton "Tabs" off',
      'RadioButton "Separate Windows" on',
      'Switch "Reopen Last Project on Launch" on',
    ),
  );
  expect(general.tabStops).toEqual([
    "Match System",
    "Preview Memory Limit",
    "Separate Windows",
    "Reopen Last Project on Launch",
  ]);
});

test("a search leaves the matching rows, or says there are none", async () => {
  const search = (text: string) =>
    show("general", {}, (model) => model.search(text));
  expect((await search("instant")).lines).toEqual(
    page("General", ...MEMORY_LIMIT),
  );
  expect((await search("no-fixture-match")).lines).toEqual(
    page("General", 'Group "No Results"', '"Try a different search."'),
  );
});

const account = (id: string, label: string, patch: Partial<Row>): Row => ({
  id: `account.${id}`,
  section: "agents",
  group: "API or Local Model",
  label,
  control: "status",
  ...patch,
});
test("Agents: accounts, then the API; a key is never shown, a check in progress and a failure are", async () => {
  const agents = await show("agents", {
    rows: [
      account("chatgpt", "ChatGPT", { group: "Subscriptions", busy: true }),
      account("url", "API Base URL", {
        control: "text",
        value: "https://fixture.invalid/v1",
        detail: "Base URL of the API, ending in /v1.",
      }),
      account("key", "API Key", { control: "secure" }),
      account("status", "Status", {
        error: "Couldn’t connect. Check the address and model.",
      }),
    ],
  });
  expect(agents.lines).toEqual(
    page(
      "MCP",
      'Group "Subscriptions"',
      'Group "Aerolite"',
      'Group "ChatGPT"',
      'ProgressIndicator "Checking…"',
      'Group "Claude"',
      'Group "API or Local Model"',
      'Group "Connection Type"',
      'TextInput "API Base URL" = "https://fixture.invalid/v1"',
      'PasswordInput "API Key"',
      'Group "Model Name"',
      'Group "This Model Supports Images"',
      'Group "Status"',
      'Status "Couldn’t connect. Check the address and model."',
    ),
  );
  expect(agents.tabStops).toEqual(["API Base URL", "API Key"]);
  // What a row is for travels with its control.
  const url = agents.nodes.find(
    (n) => n.props.label === "API Base URL" && n.props.binding,
  );
  expect(url!.props.attr).toEqual({
    "aria-description": "Base URL of the API, ending in /v1.",
  });
  const locked = await show("agents", {
    rows: [account("key", "API Key", { control: "secure", disabled: true })],
  });
  expect(locked.lines).toContain('PasswordInput "API Key" disabled');
  expect(locked.lines).toContain('Button "Test and Connect" disabled');
  expect(locked.tabStops).toEqual([]);
});

test("Project: the composition, the colour depth and the export defaults of the open project", async () => {
  const project = await show("project", {
    project: { id: "p", name: "Fixture" },
  });
  expect(project.lines).toEqual(
    page(
      "Project",
      'Group "Name"',
      'Group "Composition"',
      'Group "Size"',
      'Group "Width"',
      'Group "Height"',
      'Group "Frame Rate"',
      'Group "Duration"',
      'Group "Color Depth"',
      '"Precision per color channel. Applies to every composition in this project."',
      'Group "Export defaults"',
      'Group "Format"',
      'Group "Resolution"',
      'Group "Frame Rate"',
      'Group "Range"',
      'Group "Quality"',
      'Group "Motion Blur"',
      'Group "Include Audio"',
      'Group "Transparent Background"',
    ),
  );
});

// The status filter reads its names alone (the list shows what is there),
// and only while something is installed.
const extensionsPage = (installed: boolean, ...rest: string[]) =>
  page(
    "Panels & Effects",
    'TextInput "Search panels & effects" = ""',
    ...(installed
      ? [
          'RadioGroup "Extension status"',
          'RadioButton "All" on',
          'RadioButton "Enabled" off',
          'RadioButton "Off" off',
        ]
      : []),
    ...rest,
    'Group "Store"',
    'Group "Powermove Store"',
    '"Discover community themes, interface mods, panels, and effects."',
    'Button "Browse Store"',
  );
test.each<[NonNullable<Publication["extensionsState"]>, string[]]>([
  ["ready", ['Group "No Extensions Yet"', '"There are none on this Mac."']],
  ["loading", ['ProgressIndicator "Loading extensions…"']],
  ["error", ['Group "Extensions couldn’t be loaded."', 'Button "Try Again"']],
  ["unavailable", ['Group "Extensions are unavailable in this session."']],
])("Extensions, %s: the Store stays below", async (extensionsState, middle) => {
  const extensions = await show("extensions", { extensionsState });
  expect(extensions.lines).toEqual(extensionsPage(false, ...middle));
});

test("With none of them, the page says where there are none", async () => {
  const extensionsEmpty = "There are none on this Mac or in Studio.";
  const none = await show("extensions", { extensionsEmpty });
  expect(none.lines).toContain(`"${extensionsEmpty}"`);
  const one = await show("extensions", { extensionsEmpty, extensions: [extension(0)] });
  expect(one.lines).not.toContain(`"${extensionsEmpty}"`);
});

test("60,000 extensions: an open category draws the rows around the ones in view", async () => {
  const many = await show(
    "extensions",
    { extensions: Array.from({ length: 60_000 }, (_, i) => extension(i)) },
    (model) => {
      model.setExtensionGroupOpen("Effects", true);
      model.viewport("Effects", 30_000, 20);
    },
  );
  expect(many.lines).toEqual(
    extensionsPage(
      true,
      'Button "Effects, 60000 extensions"',
      '"Effects · 60000"',
      'GenericContainer "Effects"',
      ...Array.from({ length: 60 }, (_, i) => `Fixture ${29_980 + i}`).flatMap(
        (name) => [
          `GenericContainer "${name}"`,
          `Button "${name}"`,
          '"Installed"',
          `Switch "${name}" on disabled`,
          `Button "Details for ${name}"`,
        ],
      ),
    ),
  );
  const list = many.nodes.find((n) => n.type === "virtual-list")!;
  expect(list.props).toMatchObject({
    count: 60_000,
    metadata: { rowCount: 60_000 },
  });
  expect(many.nodes.length).toBeLessThan(600);
});

test("an extension's page: its switch, what it holds, its files and how to remove it", async () => {
  const detail = await show("extensions", { extensions: [extension()] }, (m) =>
    m.viewExtension("fixture-0"),
  );
  expect(detail.lines).toEqual(
    page(
      "Panels & Effects",
      'Button "Extensions"',
      '"Installed · Effects"',
      'Switch "Fixture 0" on disabled',
      'Group "Details"',
      'Group "About"',
      '"Fixture detail"',
      'Group "Includes"',
      '"Fixture effect"',
      'Group "Files"',
      'Button "Show in Finder"',
      'Group "Remove"',
      'Group "Delete"',
      '"Delete Extension"',
      '"Its files move to the archive in your Powermove profile, and its settings are kept."',
      'Button "Delete…"',
    ),
  );
});

const shortcut = (
  id: string,
  label: string,
  keys: string[],
  patch: Partial<ShortcutRow> = {},
): ShortcutRow => ({
  id,
  menu: "Layer",
  label,
  keys,
  chords: [],
  changed: false,
  fixed: false,
  recording: false,
  ...patch,
});
const recording = (label: string) => [
  `Button "${label}"`,
  'Button "Type a shortcut. Escape cancels."',
  '"Type a shortcut…"',
];
const key = (label: string, keys: string) => [
  `Button "Change the shortcut for ${label}"`,
  `"${keys}"`,
];
const TRIM = "Ripple Trim In Point to Playhead";
const EXTEND = "Extend Edit to Playhead";
test("Shortcuts: a changed command, one taking a key, a menu bar key, one with no key, and a key two commands share", async () => {
  const shortcuts = await show("shortcuts", {
    shortcuts: {
      changed: true,
      rows: [
        shortcut("rippleTrimIn", TRIM, ["Q"], { changed: true }),
        shortcut("extendEdit", EXTEND, ["E"], { recording: true }),
        shortcut("quit", "Quit Powermove", ["⌘Q"], {
          menu: "Powermove",
          fixed: true,
        }),
        shortcut("prevEdge", "Previous Edge", [], { menu: "Playback" }),
      ],
      conflicts: [
        {
          keys: "⌥⇧S",
          chord: "alt+shift+s",
          labels: ["Add or Remove Scale Keyframe", "Audio Skimming"],
        },
      ],
    },
  });
  expect(shortcuts.lines).toEqual(
    page(
      "Shortcuts",
      'TextInput "Search Commands" = ""',
      'Group "Layer"',
      `Button "${TRIM}"`,
      'Button "Reset"',
      ...key(TRIM, "Q"),
      ...recording(EXTEND),
      'Group "Powermove"',
      'Group "Quit Powermove"',
      '"Quit Powermove: macOS\'s key, not assignable"',
      '"⌘Q"',
      'Group "Playback"',
      'Button "Previous Edge"',
      ...key("Previous Edge", "None"),
      'Group "Shared Keys"',
      'Group "⌥⇧S"',
      '"Tried in this order: Add or Remove Scale Keyframe, then Audio Skimming."',
    ),
  );
});
test("Shortcuts: a command given another's key asks before moving it", async () => {
  const shortcuts = await show("shortcuts", {
    shortcuts: {
      changed: false,
      rows: [
        shortcut("rippleTrimIn", TRIM, ["Q"]),
        shortcut("extendEdit", EXTEND, ["E"], {
          recording: true,
          asked: { keys: "Q", other: TRIM, menu: false },
        }),
      ],
      conflicts: [],
    },
  });
  expect(shortcuts.lines).toEqual(
    page(
      "Shortcuts",
      'TextInput "Search Commands" = ""',
      'Group "Layer"',
      `Button "${TRIM}"`,
      ...key(TRIM, "Q"),
      ...recording(EXTEND),
      'Status "Shortcut in use"',
      `"Q is used by ${TRIM}. Press it again to move it here, or Esc to cancel."`,
    ),
  );
});

test("Settings has nothing to drag, drop or select several of", async () => {
  for (const section of ["general", "agents", "extensions"] as const)
    for (const { props } of (await show(section)).nodes)
      expect(
        Object.keys(props).filter((k) => /drag|drop|multiselect/i.test(k)),
      ).toEqual([]);
});
function find(
  root: SurfaceRoot,
  label: string,
  component?: string,
): SnapshotNode {
  const n = root
    .inspect()
    .nodes.find(
      (n) =>
        n.props.label === label &&
        (!component || n.props["data-pm-component"] === component),
    );
  if (!n) throw new Error(`Missing fixture node ${label}`);
  return n;
}
async function event(
  root: SurfaceRoot,
  target: number,
  type: string,
  detail = {},
) {
  await root.dispatch(
    {
      revision: root.inspect().revision,
      target,
      preventDefault: true,
      deliveries: [{ id: target, capture: false }],
    },
    type,
    detail,
  );
}
test("the window's native search and sidebar reach the model; its shortcuts stay on the page", async () => {
  const { model, effects } = fixture();
  model.show();
  const { root, commits } = recorder();
  const render = () =>
    root.render(<SettingsPanel model={model} bindings={bindings} />);
  await render();
  // AppKit's search field and source list (PM-375) act on the model.
  expect(root.inspect().nodes.some((n) => n.props.label === "Search")).toBe(
    false,
  );
  await model.search("instant");
  await render();
  expect(model.visibleSections).toEqual(["general"]);
  await model.search("");
  await render();
  model.select("agents");
  await render();
  expect(model.active).toBe("agents");
  await event(root, find(root, "Settings").id, "keydown", {
    key: "f",
    metaKey: true,
  });
  expect(effects.at(-1)).toEqual(["focus"]);
  await event(root, find(root, "Settings").id, "keydown", { key: "Escape" });
  await render();
  expect(root.inspect().nodes).toHaveLength(1);
  read(commits);
  root.dispose();
  model.dispose();
});
test("leased native preference control writes through the model and v4 host, not a JS document", async () => {
  const f = fixture();
  f.model.show();
  f.model.publish({
    ...f.model.publication,
    revision: 2,
    rows: [
      {
        ...f.model.rows.find((row) => row.id === "appearance")!,
        binding: "test-lease.appearance",
      },
    ],
  });
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  // Appearance is a short exclusive choice: a segmented control.
  const appearance = find(root, "Appearance", "segmented-control");
  await event(root, find(root, "Dark", "segment").id, "click");
  await Promise.resolve();
  await f.host.getSetting("themeMode");
  expect(f.settings.get("themeMode")).toBe("dark");
  expect(appearance.props.attr).toEqual({
    "aria-description":
      "Follow your system setting, or pick a light or dark theme.",
  });
  read(commits);
  root.dispose();
  f.model.dispose();
});
test("extension categories start collapsed as dropdowns and toggle on click", async () => {
  const f = fixture({
    extensions: [
      { ...extension(0), type: "Effects" },
      { ...extension(1), type: "Panels" },
    ],
  });
  f.model.show();
  f.model.select("extensions");
  const { root, commits } = recorder();
  const render = () =>
    root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  await render();
  // Both categories render collapsed dropdown headers with no rows mounted yet.
  expect(root.inspect().nodes.some((n) => n.type === "virtual-list")).toBe(false);
  const effectsToggle = find(root, "Effects, 1 extension", "push-button");
  expect(effectsToggle.props.attr).toEqual({ "aria-expanded": false });
  await event(root, effectsToggle.id, "click");
  await render();
  expect(f.model.extensionGroupOpen("Effects")).toBe(true);
  expect(f.model.extensionGroupOpen("Panels")).toBe(false);
  expect(find(root, "Effects, 1 extension", "push-button").props.attr).toEqual({
    "aria-expanded": true,
  });
  expect(find(root, "Details for Fixture 0", "push-button")).toBeDefined();
  await event(root, find(root, "Effects, 1 extension", "push-button").id, "click");
  await render();
  expect(root.inspect().nodes.some((n) => n.type === "virtual-list")).toBe(false);
  read(commits);
  root.dispose();
  f.model.dispose();
});
test("extension row enters details, back returns without clearing search, Delete routes archive", async () => {
  const f = fixture({ extensions: [extension()] });
  f.model.show();
  f.model.select("extensions");
  f.model.setExtensionGroupOpen("Effects", true);
  f.model.viewport("Effects", 0, 10);
  const { root, commits } = recorder();
  const render = () =>
    root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  await render();
  await event(
    root,
    find(root, "Details for Fixture 0", "push-button").id,
    "click",
  );
  expect(f.model.detailId).toBe("fixture-0");
  await render();
  await event(root, find(root, "Delete…", "push-button").id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([
    { type: "extension.history", id: "fixture-0" },
    { type: "extension.archive", id: "fixture-0" },
  ]);
  await f.model.search("Fixture");
  await render();
  await event(root, find(root, "Extensions", "push-button").id, "click");
  expect(f.model.detailId).toBeUndefined();
  expect(f.model.query).toBe("Fixture");
  read(commits);
  root.dispose();
  f.model.dispose();
});
test("an extension's History lists its versions and restores an earlier one", async () => {
  const at = Date.UTC(2026, 0, 2, 12);
  const f = fixture({
    extensions: [
      {
        ...extension(),
        history: [
          { id: "b".repeat(40), summary: "Edited on this Mac", author: "You", at, releases: [], current: true },
          { id: "a".repeat(40), summary: "Installed 1.0.0 from the Store", author: "Powermove Store", at, releases: ["1.0.0"], current: false },
          { id: "d".repeat(40), summary: "Deleted", author: "You", at, releases: [], current: false, deleted: true },
        ],
      },
    ],
  });
  f.model.show("extensions");
  f.model.viewExtension("fixture-0");
  await Promise.resolve();
  f.actions.length = 0;
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  find(root, "Edited on this Mac");
  const restores = root
    .inspect()
    .nodes.filter((n) => n.props.label === "Restore…" && n.props["data-pm-component"] === "push-button");
  expect(restores.length).toBe(1);
  await event(root, restores[0]!.id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([{ type: "extension.restore", id: "fixture-0", version: "a".repeat(40) }]);
  // The version it is now, a deletion, or one it never had, isn't restored.
  find(root, "Deleted");
  for (const version of ["b".repeat(40), "c".repeat(40), "d".repeat(40)])
    expect(await f.model.perform({ type: "extension.restore", id: "fixture-0", version })).toBe(false);
  expect(
    versionMeta({ author: "Powermove Store", at, releases: ["1.0.0"], current: false }, at + 86_400_000 * 3, () => 0),
  ).toBe("Powermove Store · Jan 2, 2026 · Version 1.0.0");
  root.dispose();
  f.model.dispose();
});
test("an extension of a shared project says whose it is and what can be done there", async () => {
  const row = {
    id: "workspaces.held.fixture-0",
    section: "extensions",
    label: "An Earlier Version",
    detail: "This project keeps its own copy. Changes to the library don’t reach it.",
    reading: true,
    control: "action",
    action: "workspaces.use-newest",
    actionLabel: "Use the Newest…",
  } as unknown as Row;
  const own = { ...row, id: "workspaces.library.studio.together.fixture-0.page", group: "Workspace", label: "Kept Together with Studio’s", actionLabel: "Keep Separate…" };
  const f = fixture({ extensions: [{ ...extension(), source: "From Studio", project: [own, row] }] });
  f.model.show("extensions");
  f.model.viewExtension("fixture-0");
  await Promise.resolve();
  f.actions.length = 0;
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  find(root, "In This Project");
  // Its own card for the workspace it is in.
  find(root, "Workspace");
  find(root, "Keep Separate…");
  await event(root, find(root, "Use the Newest…").id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([{ type: "row", id: row.id, action: "workspaces.use-newest" }]);
  root.dispose();
  f.model.dispose();
});
test("a name somebody gave wraps, and what stands beside it keeps its words", async () => {
  const link: Row = { id: "fixture.link.1", section: "general", group: "Review Links", label: "Alder", control: "status", value: "Off", wraps: true };
  const f = fixture({ rows: [link, { ...link, id: "fixture.link.2", label: "Harbour", wraps: undefined }] });
  f.model.show("general");
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  const nodes = root.inspect().nodes;
  const props = (n?: SnapshotNode) => (n?.props ?? {}) as { metadata?: { wrapTitle?: number }; style?: { whiteSpace?: string } };
  const above = (n?: SnapshotNode) => nodes.find((of) => n && of.children.includes(n.id));
  const wraps = (text: string) => props(above(above(nodes.find((n) => n.text === text)))).metadata?.wrapTitle;
  expect([wraps("Alder"), wraps("Harbour")]).toEqual([2, undefined]);
  expect(nodes.filter((n) => n.text === "Off").map((n) => props(above(n)).style?.whiteSpace)).toEqual(["nowrap", undefined]);
  root.dispose();
  f.model.dispose();
});
test("an extension only the project has is listed without a switch or files of one's own", async () => {
  const mine = { ...extension(), type: "Effects" as const, name: "Mine" };
  const theirs = { ...mine, id: "theirs", name: "Theirs", source: "From Studio" as const, outside: true };
  const f = fixture({ extensions: [mine, theirs] });
  f.model.show("extensions");
  f.model.setExtensionGroupOpen("Effects", true);
  f.model.viewport("Effects", 0, 10);
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  find(root, "Mine", "switch");
  expect(() => find(root, "Theirs", "switch")).toThrow();
  f.actions.length = 0;
  await event(root, find(root, "Details for Theirs").id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([]);
  find(root, "Details");
  expect(() => find(root, "Theirs", "switch")).toThrow();
  expect(() => find(root, "Show in Finder")).toThrow();
  root.dispose();
  f.model.dispose();
});
test("the list says which workspace each is in, offers what only a workspace has, and shows one workspace's", async () => {
  const take = (label: string) =>
    ({ id: `workspaces.library.studio.${label}.page`, section: "extensions", group: "Workspace", label, detail: "Ana Reyes changed it.", control: "action",
      action: "workspaces.library.take", actionLabel: label }) as unknown as Row;
  const here = { ...extension(), type: "Effects" as const };
  const f = fixture({
    extensions: [
      { ...here, name: "Mine", author: "Jo", source: "AI-created", places: ["On This Mac Only"] },
      { ...here, id: "changed", name: "Changed", places: ["Studio"], project: [take("Update")] },
      { ...here, id: "away", name: "Away", type: "Other", author: "Ana Reyes", source: "From Studio", enabled: false, outside: true, away: true,
        places: ["Studio"], project: [take("Add")] },
    ],
  });
  f.model.show("extensions");
  const { root } = recorder();
  const drawn = async () => {
    for (const group of f.model.categories) f.model.viewport(group, 0, 10);
    await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
    return JSON.stringify(root.inspect().nodes);
  };
  expect(f.model.categories).toEqual(["Not on This Mac", "Effects"]);
  // What isn't here is in view without a press, and neither on nor off.
  expect(await drawn()).toContain("Ana Reyes · Studio");
  expect(() => find(root, "Away", "switch")).toThrow();
  expect(f.model.extensionCounts).toMatchObject({ all: 3, enabled: 2, off: 0 });
  f.model.setExtensionGroupOpen("Effects", true);
  const all = await drawn();
  expect(all).toContain("Jo · AI-created · On This Mac Only");
  expect(all).toContain("Ana Reyes changed it.");
  f.actions.length = 0;
  await event(root, find(root, "Add", "push-button").id, "click");
  await event(root, find(root, "Update", "push-button").id, "click");
  await Promise.resolve();
  expect(f.actions.map((action: any) => action.id)).toEqual(["workspaces.library.studio.Add.page", "workspaces.library.studio.Update.page"]);
  // Its own page has no empty Details; that of one on this Mac has.
  f.model.viewExtension("away");
  expect(await drawn()).not.toContain("Details");
  f.model.closeDetail();
  f.model.viewExtension("changed");
  expect(await drawn()).toContain("Details");
  f.model.closeDetail();
  // One workspace's, whatever was hidden before.
  expect(f.model.extensionPlaceOptions).toEqual(["All workspaces", "Studio", "On This Mac Only"]);
  f.model.setExtensionFilter("off");
  f.model.openExtensions("Studio");
  expect(f.model.extensions.map((e) => e.id)).toEqual(["changed", "away"]);
  expect(f.model.extensionGroupOpen("Effects")).toBe(true);
  // One with nothing in the list shows all of it.
  f.model.openExtensions("Elsewhere");
  expect(f.model.extensions.length).toBe(3);
  root.dispose();
  f.model.dispose();
});
test("an extension waiting on the person's OK says so and asks with Allow…", async () => {
  const waiting = "Waiting for your OK to use the clipboard";
  const f = fixture({ extensions: [{ ...extension(), waiting }, { ...extension(), id: "fixture-1", name: "Other" }] });
  f.model.show("extensions");
  f.model.viewExtension("fixture-0");
  await Promise.resolve();
  f.actions.length = 0;
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  find(root, "Extension status");
  expect(JSON.stringify(root.inspect().nodes)).toContain(waiting);
  await event(root, find(root, "Allow…", "push-button").id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([{ type: "extension.allow", id: "fixture-0" }]);
  // One that waits on nothing isn't asked.
  expect(await f.model.perform({ type: "extension.allow", id: "fixture-1" })).toBe(false);
  root.dispose();
  f.model.dispose();
});
test("a row waiting on the person's OK reads quietly; one that couldn't start reads as an error", async () => {
  const waiting = "Waiting for your OK to use the internet";
  const f = fixture({
    extensions: [
      { ...extension(), type: "Effects", waiting },
      { ...extension(), id: "fixture-1", name: "Broken", type: "Effects", attention: "error" as const },
    ],
  });
  f.model.show();
  f.model.select("extensions");
  f.model.setExtensionGroupOpen("Effects", true);
  f.model.viewport("Effects", 0, 10);
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  const nodes = root.inspect().nodes;
  // A text node's words are its child's.
  const words = (node: any) => node.children.map((id: number) => nodes.find((n: any) => n.id === id)?.text).join("");
  const status = (text: string) =>
    nodes.find((node: any) => node.props?.role === "status" && words(node).includes(text)) as any;
  expect(status(waiting).props.metadata.settingsLayout).toBe("secondary");
  expect(status("Couldn't start").props.metadata.settingsLayout).toBe("error");
  root.dispose();
  f.model.dispose();
});
test("a Store extension's row shows the Store's picture of it and what it does, else who made it", async () => {
  const f = fixture({
    extensions: [
      { ...extension(), type: "Effects", store: true, about: "Adds a note layer at the playhead.", author: "@mara" },
      { ...extension(), id: "fixture-1", name: "Quiet", type: "Effects", store: true, about: "", author: "@mara" },
      { ...extension(), id: "fixture-2", name: "Local", type: "Effects", author: "You", source: "Custom" },
    ],
  });
  f.model.show();
  f.model.select("extensions");
  f.model.setExtensionGroupOpen("Effects", true);
  f.model.viewport("Effects", 0, 10);
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  const nodes = root.inspect().nodes;
  const row = (id: string) => nodes.find((node: any) => node.props?.id === `settings.extension.${id}`) as any;
  expect(row("fixture-0").props.metadata.extensionArt).toBe("fixture-0");
  expect(row("fixture-2").props.metadata.extensionArt).toBeUndefined();
  const text = JSON.stringify(nodes);
  expect(text).toContain("Adds a note layer at the playhead.");
  expect(text).not.toContain("@mara · Installed");
  expect(text).toContain("You · Custom");
  root.dispose();
  f.model.dispose();
});
test("an extension's row turns it on or off with its own switch, without opening its page", async () => {
  const f = fixture({
    extensions: [
      {
        ...extension(),
        type: "Effects",
        binding: "test-lease.extension.fixture-0",
      },
    ],
  });
  f.model.show();
  f.model.select("extensions");
  f.model.setExtensionGroupOpen("Effects", true);
  f.model.viewport("Effects", 0, 10);
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  const toggle = find(root, "Fixture 0", "switch");
  expect(toggle.props["aria-checked"]).toBe(true);
  await event(root, toggle.id, "change", { value: false });
  await Promise.resolve();
  expect(f.actions).toEqual([
    { type: "extension.enabled", id: "fixture-0", enabled: false },
  ]);
  expect(f.model.extensionCounts).toEqual({ all: 1, enabled: 0, off: 1, attention: 0 });
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  expect(find(root, "Fixture 0", "switch").props["aria-checked"]).toBe(false);
  expect(f.model.detailId).toBeUndefined();
  root.dispose();
  f.model.dispose();
});
test("a speech model another app has offers its copy, through Download", async () => {
  const f = fixture({
    speech: [
      {
        id: "m",
        name: "Fixture speech",
        size: "Fixture size · Already in Handy",
        state: "available",
        foundIn: "Handy",
      },
    ],
  });
  f.model.show();
  f.model.select("transcription");
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  expect(() => find(root, "Download", "push-button")).toThrow();
  await event(root, find(root, "Use Handy’s Copy", "push-button").id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([{ type: "speech", id: "m", action: "download" }]);
  root.dispose();
  f.model.dispose();
});
test("the Models group carries its quiet line only when published", async () => {
  for (const speechNote of ["Switching to Cohere Transcribe 2 Nano once it’s downloaded.", null]) {
    const f = fixture({
      speech: [{ id: "m", name: "Fixture speech", size: "Fixture size", state: "available" }],
      speechNote,
    });
    f.model.show();
    f.model.select("transcription");
    const { root } = recorder();
    await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
    const texts = root.inspect().nodes.map((n) => n.text ?? "");
    expect(texts.includes("Switching to Cohere Transcribe 2 Nano once it’s downloaded.")).toBe(!!speechNote);
    expect(() => find(root, "Download", "push-button")).not.toThrow();
    root.dispose();
    f.model.dispose();
  }
});
test("drawn model download errors follow Retry on their own line", async () => {
  const f = fixture({
    drawn: true,
    speech: [{
      id: "m", name: "Speech", size: "1 GB", state: "error",
      error: "Install the missing program and try again.",
    }],
  });
  f.model.show();
  f.model.select("transcription");
  const { root } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  const row = find(root, "Speech");
  const retry = find(root, "Retry", "push-button");
  const error = find(root, "Install the missing program and try again.");
  expect(row.children[2]).toBe(error.id);
  await event(root, retry.id, "click");
  await Promise.resolve();
  expect(f.actions).toEqual([{ type: "speech", id: "m", action: "retry" }]);
  root.dispose();
  f.model.dispose();
});
const SIZE = '"Fixture size"';
test.each<[SpeechModel["state"], Partial<SpeechModel>, string[]]>([
  ["available", {}, ['Group "Fixture speech"', SIZE, 'Button "Download"']],
  [
    "downloading",
    { progress: 0.25 },
    [SIZE, 'ProgressIndicator "Fixture speech" = "0.25"', 'Button "Cancel"'],
  ],
  [
    "installed",
    {},
    ['Group "Fixture speech"', SIZE, 'Button "Use"', 'Button "Delete…"'],
  ],
  [
    "error",
    { error: "Fixture service error" },
    [
      'Group "Fixture speech"',
      SIZE,
      'Status "Fixture service error"',
      'Button "Retry"',
    ],
  ],
])("a speech model, %s", async (state, patch, row) => {
  const item = { id: "m", name: "Fixture speech", size: "Fixture size" };
  const { lines } = await show("transcription", {
    speech: [{ ...item, state, ...patch }],
  });
  expect(lines).toEqual(page("Transcription", 'Group "Models"', ...row));
});
test("under Cloud only the models that transcribe are out of use", async () => {
  const one = { size: "Fixture size", state: "available" as const };
  const { lines } = await show("transcription", {
    speechLocal: false,
    speech: [
      { ...one, id: "m", name: "Fixture speech" },
      { ...one, id: "s", name: "Fixture subjects", always: true },
    ],
  });
  expect(lines.filter((line) => line.startsWith('Button "Download"'))).toEqual([
    'Button "Download" disabled',
    'Button "Download"',
  ]);
});
const speech = (state: SpeechModel["state"]): Partial<Publication> => ({
  speech: [{ id: "m", name: "Speech", size: "1 GB", state }],
});
const keys = {
  rows: ["import", "export"].map(
    (name): Row => ({
      id: `shortcuts.${name}`,
      section: "shortcuts",
      group: "Keys",
      label: name,
      control: "action",
      action: `shortcuts.${name}`,
    }),
  ),
  shortcuts: {
    changed: true,
    rows: [shortcut("split", "Split", ["S"], { changed: true })],
    conflicts: [],
  },
};
test("Playback has one title in its window and in search", async () => {
  const { model } = fixture({ drawn: true });
  model.show("playback");
  const { root } = recorder();
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  const titles = () => root.inspect().nodes.filter((node) => node.text === "Playback");
  // The window already names the page. In search the panel names it.
  expect(titles()).toHaveLength(0);
  expect(root.inspect().nodes.some((node) => node.props.id === "settings.row.preview-memory")).toBe(true);
  await model.search("preview memory");
  await root.flush();
  expect(titles()).toHaveLength(1);
  root.dispose();
  model.dispose();
});
test("a command opened by ID is visible even after filtering Shortcuts", async () => {
  const { model, effects } = fixture({ ...keys, drawn: true });
  model.show("shortcuts");
  const { root } = recorder();
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  const target = "settings.shortcut.split";
  const present = () => root.inspect().nodes.some(n => n.props.id === target);
  expect(present()).toBe(true);
  await event(root, find(root, "Search Commands").id, "input", { value: "xyz" });
  await root.flush();
  expect(present()).toBe(false);
  expect(model.showRow(target)).toBe(true);
  await root.flush();
  expect(present()).toBe(true);
  expect(effects.at(-1)).toEqual(["scroll", { section: target, reduceMotion: true }]);
  const section = "settings.row.shortcuts.share";
  expect(root.inspect().nodes.some(n => n.props.id === section)).toBe(true);
  for (const id of [section, "settings.row.shortcuts.import", "settings.row.shortcuts.export"]) {
    expect(model.showRow(id)).toBe(true);
    expect(effects.at(-1)).toEqual(["scroll", { section, reduceMotion: true }]);
  }
  root.dispose();
  model.dispose();
});
const one = { extensions: [extension()] };
const row = (id: string) => ({ type: "row", id, action: id });
const model = (action: string) => ({ type: "speech", id: "m", action });
const onSplit = (op: string) => ({ type: "shortcut", op, id: "split" });
test.each<[Section, Partial<Publication>, string, object]>([
  ["transcription", speech("downloading"), "Cancel", model("cancel")],
  ["transcription", speech("installed"), "Use", model("use")],
  ["transcription", speech("installed"), "Delete…", model("remove")],
  ["transcription", speech("error"), "Retry", model("retry")],
  [
    "extensions",
    { extensionsState: "error" },
    "Try Again",
    { type: "extensions.retry" },
  ],
  ["extensions", {}, "Browse Store", { type: "store.open" }],
  [
    "extensions",
    one,
    "Show in Finder",
    { type: "extension.finder", id: "fixture-0" },
  ],
  ["shortcuts", keys, "Import…", row("shortcuts.import")],
  ["shortcuts", keys, "Export…", row("shortcuts.export")],
  ["shortcuts", keys, "Split", onSplit("record")],
  ["shortcuts", keys, "Change the shortcut for Split", onSplit("record")],
  ["shortcuts", keys, "Reset", onSplit("reset")],
])(
  "%s: pressing a button asks for its own action (%#)",
  async (section, patch, label, action) => {
    const f = fixture(patch);
    f.model.show(section);
    if (patch.extensions) {
      f.model.viewExtension("fixture-0");
      await Promise.resolve();
      f.actions.length = 0;
    }
    const { root } = recorder();
    await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
    await event(root, find(root, label, "push-button").id, "click");
    await Promise.resolve();
    expect(f.actions as object[]).toEqual([action]);
    await root.dispose();
    f.model.dispose();
  },
);
test("panel browser bundle mounts without Node, Chromium or DOM globals", async () => {
  const { runInNewContext } = await import("node:vm");
  const build = await Bun.build({
    entrypoints: [
      fileURLToPath(new URL("./nodefree-fixture.tsx", import.meta.url)),
    ],
    target: "browser",
    format: "iife",
    minify: true,
  });
  expect(build.success).toBe(true);
  const context: {
    settingsProbe?: Promise<unknown>;
    structuredClone: typeof structuredClone;
  } = { structuredClone };
  runInNewContext(await build.outputs[0].text(), context);
  expect(await context.settingsProbe).toEqual({
    revision: 1,
    node: "undefined",
    window: "undefined",
    document: "undefined",
    buffer: "undefined",
  });
});

test("frozen-contract native key delivery never requests retroactive cancellation", async () => {
  const f = fixture();
  f.model.show();
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  // Plan cancellation from actual accepted listener flags instead of marking
  // every synthetic event already canceled. Modifier-aware native planning is
  // a shell/API request, not a synchronous JS decision.
  const target = find(root, "Settings").id;
  await root.drive(target, "keydown", { key: "f", metaKey: true });
  expect(f.effects.at(-1)).toEqual(["focus"]);
  expect(root.inspect().fenced).toBe(false);
  await root.drive(target, "keydown", { key: "f" });
  expect(f.model.open).toBe(true);
  read(commits);
  root.dispose();
  f.model.dispose();
});

test("a search matching hundreds of commands lists a page the host takes: forty rows a section and the rest counted", async () => {
  const { model } = fixture();
  model.show();
  const rows = Array.from({ length: 400 }, (_, i) => ({
    id: `command${i}`,
    menu: ["File", "Edit", "Layer", "Playback"][i % 4],
    label: `Play Command ${i}`,
    keys: [`⌥⌘${i % 10}`],
    chords: [],
    changed: i % 3 === 0,
    fixed: false,
    recording: false,
  }));
  model.publish({
    ...model.publication,
    revision: 2,
    shortcuts: { changed: true, rows, conflicts: [] },
  });
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  await model.search("p");
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  const nodes = root.inspect().nodes;
  const shown = nodes.filter((n) =>
    String(n.props.id ?? "").startsWith("settings.shortcut."),
  );
  expect(shown).toHaveLength(40);
  expect(
    nodes.some(
      (n) =>
        n.text === "360 more in Shortcuts. Keep typing to narrow the search.",
    ),
  ).toBe(true);
  // Every commit fits the host's argument quota (1 MiB) with room.
  for (const commit of commits)
    expect(JSON.stringify(commit).length).toBeLessThan(512 * 1024);
  root.dispose();
  model.dispose();
});

test("the installed extensions take their rows' height (PM-386): every row up to forty in the page, a forty-row list past that", async () => {
  for (const [count, floor] of [
    [39, 39],
    [60_000, 40],
  ] as const) {
    const f = fixture({
      extensions: Array.from({ length: count }, (_, i) => extension(i)),
    });
    f.model.show("extensions");
    f.model.setExtensionGroupOpen("Effects", true);
    const { root } = recorder();
    await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
    const list = root
      .inspect()
      .nodes.find((n) => n.props.id === "settings.extensions.Effects");
    expect((list?.props.metadata as { rowFloor?: number })?.rowFloor).toBe(
      floor,
    );
    root.dispose();
    f.model.dispose();
  }
});
test("every command on Shortcuts arrives in commits the host's 1 MiB argument quota accepts", async () => {
  const { model } = fixture();
  model.show();
  const rows = Array.from({ length: 400 }, (_, i) => ({
    id: `c${i}`,
    menu: ["Layer", "Edit", "View", "Playback"][i % 4]!,
    label: `Command ${i}`,
    keys: ["⌘⇧K"],
    chords: [],
    changed: false,
    fixed: false,
    recording: false,
  }));
  model.publish({
    ...model.publication,
    revision: 2,
    shortcuts: { changed: false, rows, conflicts: [] },
  });
  model.show("shortcuts");
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  const settle = async () => {
    for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 1));
    await root.render(<SettingsPanel model={model} bindings={bindings} />);
    await root.flush();
  };
  await settle();
  // Searching and clearing the search brings every command back the same
  // way (each re-render had re-sent every row's style).
  await model.search("Command 1");
  await settle();
  await model.search("");
  await settle();
  const sizes = commits.map((c) => JSON.stringify(c).length);
  expect(Math.max(...sizes)).toBeLessThan(1024 * 1024);
  const groups = root
    .inspect()
    .nodes.filter((n) =>
      String(n.props.id ?? "").startsWith("settings.shortcut."),
    );
  expect(groups).toHaveLength(400);
  root.dispose();
  model.dispose();
});
test("opening Shortcuts with 260 commands sends one commit, not five", async () => {
  const { model } = fixture();
  model.show();
  const rows = Array.from({ length: 260 }, (_, i) => ({
    id: `c${i}`,
    menu: ["Layer", "Edit", "View", "Playback"][i % 4]!,
    label: `Command ${i}`,
    keys: ["⌘⇧K"],
    chords: [],
    changed: false,
    fixed: false,
    recording: false,
  }));
  model.publish({
    ...model.publication,
    revision: 2,
    shortcuts: { changed: false, rows, conflicts: [] },
  });
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  await root.flush();
  const before = commits.length;
  model.show("shortcuts");
  // Give any chunked follow-up renders their turns, as the host would.
  for (let i = 0; i < 20; i++) {
    await new Promise((r) => setTimeout(r, 1));
    await root.render(<SettingsPanel model={model} bindings={bindings} />);
    await root.flush();
  }
  const opened = commits.slice(before).filter((c) => c.ops.length > 0);
  expect(opened).toHaveLength(1);
  expect(
    root
      .inspect()
      .nodes.filter((n) => String(n.props.id ?? "").startsWith("settings.shortcut.")),
  ).toHaveLength(260);
  root.dispose();
  model.dispose();
});

test("General lets the user choose GPT Sol on Aero for imported parts", async () => {
  const f = fixture({
    rows: [
      {
        id: "modelPartOrganizer",
        section: "general",
        group: "3D Models",
        label: "Organize Parts on Import",
        binding: "builtin:settings:1:modelPartOrganizer",
        control: "choice",
        value: "auto",
        options: [
          { v: "auto", label: "Automatic" },
          { v: "claude", label: "Sonnet · Claude" },
          { v: "chatgpt", label: "GPT Terra · ChatGPT" },
          { v: "aero-sol", label: "GPT Sol · Aero" },
          { v: "aero-sonnet", label: "Sonnet · Aero" },
          { v: "local", label: "Local only" },
        ],
      },
    ],
  });
  f.model.show();
  const { root, commits } = recorder();
  await root.render(<SettingsPanel model={f.model} bindings={bindings} />);
  const picker = root.inspect().nodes.find(
    (n) => n.props.binding === "builtin:settings:1:modelPartOrganizer",
  )!;
  expect(picker.props.label).toBe("Organize Parts on Import");
  await event(root, picker.id, "change", { value: "aero-sol" });
  expect(f.actions).toEqual([
    { type: "write", id: "modelPartOrganizer", value: "aero-sol" },
  ]);
  read(commits);
  root.dispose();
  f.model.dispose();
});

test("Mods & Extensions: an interface is chosen by its picture, and where it is used, here", async () => {
  const card = (patch: object = {}) => ({
    id: "mod.studio",
    name: "After Effects",
    subtitle: "Whole window",
    detail: "Made in Untitled 13",
    picture: "/tmp/ae.jpg",
    kind: "chrome" as const,
    enabled: true,
    versions: [{ id: "mod.shelf:spare-3", name: "Today at 1:43 PM" }],
    ...patch,
  });
  const other = card({ id: "mod.shelf:project-61", name: "Mockup Studio", detail: "Made in Phone Ad", enabled: false, versions: [] });
  const seen = async (mods: object[], press?: string) => {
    const { model, actions } = fixture();
    model.show("interface");
    model.publish({ ...model.publication, revision: 2, interfaceMods: { mods, used: "On in every project." } as never });
    const { root } = recorder();
    await root.render(<SettingsPanel model={model} bindings={bindings} />);
    const nodes = root.inspect().nodes;
    const meta = (node: SnapshotNode) => (node.props.metadata ?? {}) as { settingsLayout?: string; on?: boolean };
    const out = {
      cards: nodes.filter((node) => meta(node).settingsLayout === "interface").map((node) => [node.props.label, meta(node).on]),
      scope: nodes.some((node) => node.props.id === "settings.interface.used"),
    };
    if (press) await event(root, find(root, press).id, "click");
    root.dispose();
    model.dispose();
    return press ? actions.filter((action) => action.type.startsWith("mod.")) : out;
  };
  // Powermove's own first, one chosen, and where only while one is on.
  expect(await seen([card({ everywhere: true }), other])).toEqual({
    cards: [["Powermove", false], ["After Effects", true], ["Mockup Studio", false]],
    scope: true,
  });
  expect(await seen([card({ enabled: false, everywhere: true }), other])).toEqual({
    cards: [["Powermove", true], ["After Effects", false], ["Mockup Studio", false]],
    scope: false,
  });
  // With no project open there is nowhere else to use it.
  expect(await seen([card()])).toMatchObject({ scope: false });
  // Stock remains visible before the first custom interface.
  expect(await seen([])).toEqual({ cards: [["Powermove", true]], scope: false });
  // Another one is used where the one in use was; with none on, the app says.
  const here = [card({ everywhere: false }), other];
  expect(await seen(here, "Use Mockup Studio")).toEqual([{ type: "mod.use", id: other.id, everywhere: false }]);
  expect(await seen(here, "Today at 1:43 PM")).toEqual([{ type: "mod.use", id: "mod.shelf:spare-3", everywhere: false }]);
  expect(await seen(here, "Use Powermove")).toEqual([{ type: "mod.use", id: "standard" }]);
  expect(await seen([other], "Use Mockup Studio")).toEqual([{ type: "mod.use", id: other.id }]);
  expect(await seen([other], "Rename…")).toEqual([{ type: "mod.rename", id: other.id }]);
  expect(await seen([other], "Delete…")).toEqual([{ type: "mod.delete", id: other.id }]);
  // One an extension brings is used like the others; its extension manages it.
  const brought = card({ id: "mod.window:edit-desk", name: "Edit Desk", detail: "From an extension", enabled: false, versions: undefined, installed: true });
  expect(await seen([brought], "Use Edit Desk")).toEqual([{ type: "mod.use", id: brought.id }]);
  await expect(seen([brought], "Delete…")).rejects.toThrow();
  expect(await seen(here, "All Projects")).toEqual([{ type: "mod.everywhere", id: "mod.studio", on: true }]);
});
test("Effects follows registry groups, scopes packs once, and keeps switches when a group closes", async () => {
  const effects = [
    { id: "tint", label: "Tint", group: "Stylize", order: 1, recent: 1 },
    { id: "blur", label: "Lens Blur", group: "Blur & Sharpen", order: 0, recent: 2 },
    { id: "transition:fade", label: "Fade", group: "Transitions", order: 2, recent: 0 },
  ];
  const { model, actions } = fixture({
    extensions: [
      { ...extension(0), name: "Studio Pack", effects: effects.slice(0, 2), binding: "lease.pack" },
      { ...extension(1), name: "Focus", effects: [effects[1]!], binding: "lease.focus" },
      { ...extension(2), name: "Cuts", effects: [effects[2]!], binding: "lease.cuts" },
      { ...extension(3), type: "Panels" },
    ],
  });
  const { root, commits } = recorder();
  const render = () => root.render(<SettingsPanel model={model} bindings={bindings} />);
  model.show("extensions");
  await render();
  expect(model.effectSections.map((s) => s.title)).toEqual(["Blur & Sharpen", "Stylize", "Transitions"]);
  expect(root.inspect().nodes.filter((n) => n.props.id === "settings.extension.fixture-0")).toHaveLength(1);
  const group = find(root, "Stylize, 1 extension", "push-button");
  expect(group.props.metadata).toMatchObject({ effectGroup: true, count: 1 });
  await event(root, group.id, "click");
  await render();
  expect(root.inspect().nodes.some((n) => n.props.label === "Details for Studio Pack")).toBe(false);
  const scope = () => find(root, "Effect category", "pop-up-button");
  await event(root, scope().id, "change", { value: "group:Blur & Sharpen" });
  await render();
  expect(find(root, "Details for Studio Pack")).toBeDefined();
  expect(find(root, "Details for Focus")).toBeDefined();
  await event(root, find(root, "Panels, 1 extension", "push-button").id, "click");
  await render();
  expect(find(root, "Details for Fixture 3")).toBeDefined();
  const panel = root.inspect().nodes.find(n => n.props.id === "settings.extension.fixture-3");
  expect(panel?.props.metadata).toMatchObject({ panelPreview: "fixture-3", panelEnabled: true });
  await event(root, scope().id, "change", { value: "recent" });
  await render();
  expect(model.extensionList(model.effectSections[0]!.key).rows.map((e) => e.name))
    .toEqual(["Cuts", "Studio Pack", "Focus"]);
  model.filterExtensions("tint");
  await render();
  expect(find(root, "Details for Studio Pack")).toBeDefined();
  expect(model.extensions.map((e) => e.name)).toEqual(["Studio Pack"]);
  await event(root, find(root, "Studio Pack", "switch").id, "change", { value: false });
  expect(actions.at(-1)).toEqual({ type: "extension.enabled", id: "fixture-0", enabled: false });
  model.filterExtensions("");
  model.pickEffectScope("all");
  await render();
  expect(find(root, "Stylize, 1 extension").props.attr).toEqual({ "aria-expanded": false });
  read(commits);
  root.dispose();
  model.dispose();
});

test("stock tweak actions stay beside the title, including Delete", async () => {
  const facts = {
    revision: 1, activeName: "Powermove", activeSubtitle: "", hasMods: false,
    accent: "#FFFFFF", windowBg: "#161618", panelBg: "#242428", flatChrome: false,
    mods: [], keepPanels: true, keepBinding: "test.keep",
    tweaks: [{
      id: "rightRail", name: "Quick Edits", subtitle: "Right rail", enabled: true,
      fields: { toggle: "test.toggle", menu: "test.menu", name: "test.name" },
    }],
  };
  const { model, actions } = fixture({ interfaceMods: facts });
  const { root, commits } = recorder();
  const render = () => root.render(<SettingsPanel model={model} bindings={bindings} />);
  model.show("interface");
  await render();
  const menu = () => find(root, "Manage Quick Edits", "pop-up-button");
  const nodes = root.inspect().nodes;
  const row = nodes.find(n => n.props.id === "settings.modrow.rightRail")!;
  expect(nodes.find(n => n.id === row.children[0])!.children).toContain(menu().id);
  await event(root, menu().id, "change", { value: "rename" });
  await render();
  await event(root, find(root, "Tweak name", "text-field").id, "input", { value: " My tools " });
  await render();
  await event(root, find(root, "Save", "push-button").id, "click");
  await render();
  await event(root, menu().id, "change", { value: "toggle" });
  await event(root, menu().id, "change", { value: "delete" });
  model.publish({ ...model.publication, revision: 10, interfaceMods: { ...facts, tweaks: [] } });
  await render();
  expect(root.inspect().nodes.some(n => n.props.label === "Manage Quick Edits")).toBe(false);
  await event(root, find(root, "Keep open extension panels", "switch").id, "change", { value: false });
  expect(actions).toEqual([
    { type: "tweak.rename", id: "rightRail", name: "My tools" },
    { type: "tweak.toggle", id: "rightRail", enabled: false },
    { type: "tweak.delete", id: "rightRail" },
    { type: "tweak.keep", enabled: false },
  ]);
  read(commits);
  root.dispose();
  model.dispose();
});

test("interface packages stay separate from panel and effect filters", async () => {
  const { model } = fixture({
    extensions: [
      { ...extension(0), type: "Appearance", name: "Moonlight" },
      { ...extension(1), type: "Built-in Forks" },
      { ...extension(2), type: "Panels" },
      extension(3),
    ],
  });
  model.show("extensions");
  expect(model.extensionCounts.all).toBe(2);
  model.filterExtensions("Fixture", "Effects");
  const { root } = recorder();
  const render = () => root.render(<SettingsPanel model={model} bindings={bindings} />);
  const groups = () => root.inspect().nodes.filter((n) =>
    (n.props.metadata as { settingsLayout?: string } | undefined)?.settingsLayout === "disclosureRow");
  // Browsing shows the interfaces and tweaks alone, no lists to open.
  model.show("interface");
  await render();
  expect(groups()).toEqual([]);
  expect(root.inspect().nodes.some((n) => n.props.label === "Details for Moonlight")).toBe(false);
  await model.search("Moonlight");
  expect(model.visibleSections).toEqual(["interface"]);
  await render();
  expect(groups()).toEqual([]);
  expect(find(root, "Details for Moonlight")).toBeDefined();
  model.openExtension("fixture-0");
  expect(model.active).toBe("interface");
  expect(model.detail?.name).toBe("Moonlight");
  root.dispose();
  model.dispose();
});
