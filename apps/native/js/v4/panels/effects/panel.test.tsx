import { expect, test } from "bun:test";
import { Evaluation } from "../../eval/harness";
import { EffectsPanel } from "./panel";
import { ids } from "./model";
import { fixture, itemRow, items } from "./fixtures";
import { replay, surfaceWire } from "../../eval/native-wire";
import { recorder } from "../../test/helpers";
import { changes, read } from "../../test/reader";

const bindings = {
  search: "local:effects:search",
  scope: "local:effects:scope",
};
type Fixture = ReturnType<typeof fixture>;
async function show(arrange: (f: Fixture) => void | Promise<void> = () => {}) {
  const f = fixture();
  f.model.setTarget({ id: "layer", effects: [] });
  await arrange(f);
  const { root, commits } = recorder();
  await root.render(<EffectsPanel model={f.model} bindings={bindings} />);
  const reading = read(commits);
  const { nodes } = root.inspect();
  const list = nodes.find((n) => n.props.id === ids.list)?.props.metadata;
  // What the host starts a drag from.
  const drags = JSON.stringify(commits).includes('"dragstart"');
  f.model.dispose();
  await root.dispose();
  return { ...reading, nodes, list, drags };
}
const usual = await show();
const DRAG =
  "(Drag onto a layer, or double-click to apply to the selected layer.)";
const BLUR = [
  'TreeItem "Blur & Sharpen, 1 effects, expanded" open',
  '"Blur & Sharpen"',
  '"1"',
  `TreeItem "Gaussian Blur, effect, Blur & Sharpen" ${DRAG}`,
  '"fx"',
  '"Gaussian Blur"',
  'Button "Add Gaussian Blur"',
];
const STYLIZE = [
  'TreeItem "Stylize, 1 effects, expanded" open',
  '"Stylize"',
  '"1"',
  `TreeItem "Glow, effect, Stylize" ${DRAG}`,
  '"fx"',
  '"Glow"',
  'Button "Add Glow"',
];

test("every installed effect, under its category", () => {
  expect(usual.lines).toEqual([
    'TextInput "Search effects" = ""',
    'Tree "Effects"',
    ...BLUR,
    ...STYLIZE,
  ]);
  expect(usual.tabStops).toEqual([
    "Search effects",
    "Effects",
  ]);
  expect(usual.list).toMatchObject({
    acceptsDrops: false,
    selectionMode: "single",
  });
});

test.each<[string, (f: Fixture) => void | Promise<void>, string[]]>([
  [
    "the selected effect can be added",
    ({ model }) => model.select(itemRow(model).key),
    [
      `~ TreeItem "Gaussian Blur, effect, Blur & Sharpen" selected ${DRAG}`,
    ],
  ],
  [
    "so can the one under the pointer",
    ({ model }) => model.hover(itemRow(model).key),
    [],
  ],
  [
    "and the one the keyboard is on",
    ({ model }) => {
      model.focused = itemRow(model).key;
      model.setFocus("list");
    },
    [],
  ],
  [
    "with no layer to add to, Add says so",
    ({ model }) => {
      model.select(itemRow(model).key);
      model.setTarget(null);
    },
    [
      `~ TreeItem "Gaussian Blur, effect, Blur & Sharpen" selected ${DRAG}`,
      '~ Button "Add Gaussian Blur" disabled (Select a layer first)',
      '- Button "Add Glow"',
    ],
  ],
  [
    "selecting another effect replaces the selection",
    ({ model }) => {
      model.select(itemRow(model).key);
      model.select(itemRow(model, "glow").key);
    },
    [
      `~ TreeItem "Glow, effect, Stylize" selected ${DRAG}`,
    ],
  ],
  [
    "a closed category hides its effects",
    ({ model }) => model.toggle(model.rows()[0].key, false),
    [
      '- TreeItem "Blur & Sharpen, 1 effects, expanded"',
      '+ TreeItem "Blur & Sharpen, 1 effects, collapsed" closed',
      '- TreeItem "Gaussian Blur, effect, Blur & Sharpen"',
      '- "fx"',
      '- "Gaussian Blur"',
      '- Button "Add Gaussian Blur"',
    ],
  ],
])("%s", async (_, arrange, expected) => {
  expect(changes(usual, await show(arrange))).toEqual(expected);
});

const only = (item: object) => (f: Fixture) =>
  f.model.replaceRegistry({ items: [{ ...items[0], ...item }], groups: [] });
test.each<[string, (f: Fixture) => void | Promise<void>, string[]]>([
  [
    "nothing installed",
    ({ model }) => model.replaceRegistry({ items: [], groups: [] }),
    [
      'Group "Effects"',
      'TextInput "Search effects" = "" disabled',
      'Group "No Effects"',
      '"Installed effects appear here."',
    ],
  ],
  [
    "an effect that could not load",
    only({ failed: true }),
    [
      'TextInput "Search effects" = ""',
      'Tree "Effects"',
      ...BLUR.slice(0, -1).map((line) => line.replace(DRAG, "(This effect couldn’t load.)")),
    ],
  ],
  [
    "a preset",
    only({ kind: "preset" }),
    [
      'TextInput "Search effects" = ""',
      'Tree "Effects"',
      ...BLUR.slice(0, 3),
      `TreeItem "Gaussian Blur, preset, Blur & Sharpen" ${DRAG}`,
      'Button "Animation preset" disabled',
      '"Gaussian Blur"',
      'Button "Add Gaussian Blur"',
    ],
  ],
  [
    "a search that finds nothing",
    ({ model }) => model.setQuery("absent"),
    [
      'Group "Effects"',
      'TextInput "Search effects" = "absent"',
      'ComboBox "Category, All" = "All" (Show Category): All | — | Blur & Sharpen | Stylize',
      '"No effects match “absent”"',
    ],
  ],
  [
    "a search marks what matched and names the category",
    ({ model }) => model.setQuery("BLUR"),
    [
      'TextInput "Search effects" = "BLUR"',
      'ComboBox "Category, All" = "All" (Show Category): All | — | Blur & Sharpen | Stylize',
      'Tree "Effects"',
      `TreeItem "Gaussian Blur, effect, Blur & Sharpen" ${DRAG}`,
      '"fx"',
      '"Gaussian Blur"',
      '"Gaussian "',
      '"Blur"',
      '"Blur & Sharpen"',
      'Button "Add Gaussian Blur"',
    ],
  ],
  [
    "an empty category",
    ({ model }) => {
      model.replaceRegistry({
        items,
        groups: ["Blur & Sharpen", "Stylize", "Empty"],
      });
      model.pickScope("group:Empty");
    },
    [
      'Group "Effects"',
      'TextInput "Search effects" = ""',
      'ComboBox "Category, Empty" = "Empty" (Show Category): All | — | Blur & Sharpen | Stylize | Empty',
      '"Nothing here yet"',
    ],
  ],
  [
    "recent effects, latest first, without categories",
    ({ model }) => {
      model.restoreSettings(["glow", "blur"], []);
      model.pickScope("recent");
    },
    [
      'TextInput "Search effects" = ""',
      'ComboBox "Category, Recent" = "Recent" (Show Category): All | Recent | — | Blur & Sharpen | Stylize',
      'Tree "Effects"',
      ...STYLIZE.slice(3, -1),
      '"Stylize"',
      ...STYLIZE.slice(-1),
      ...BLUR.slice(3, -1),
      '"Blur & Sharpen"',
      ...BLUR.slice(-1),
    ],
  ],
])("%s", async (_, arrange, expected) => {
  expect((await show(arrange)).lines).toEqual(expected);
});

test("first opened, the panel lists its categories closed", () => {
  const { model } = fixture();
  model.foldGroups();
  expect(model.rows().map((row) => row.type)).toEqual(["group", "group"]);
  model.toggle(model.rows()[0].key);
  expect(model.rows().map((row) => row.type)).toEqual(["group", "item", "group"]);
  model.dispose();
});

test("60,000 effects draw only the rows in view", async () => {
  const now = await show(({ model }) => {
    model.replaceRegistry({
      items: Array.from({ length: 60000 }, (_, i) => ({
        ...items[0],
        id: `fx-${i}`,
        label: `Effect ${i}`,
      })),
      groups: [],
    });
    model.setViewport(30000, 2);
  });
  expect(now.lines.filter((line) => line.startsWith('"Eff'))).toEqual(
    [29997, 29998, 29999, 30000, 30001, 30002].map((i) => `"Effect ${i}"`),
  );
  // Each visible effect includes its persistent Add action.
  expect(now.nodes.length).toBeLessThan(65 + 4 * 6);
  expect(now.list).toMatchObject({ rowCount: 60001, range: [29998, 30004] });
});

test("an effect that could not load cannot be dragged out", async () => {
  expect(usual.drags).toBe(true);
  expect((await show(only({ failed: true }))).drags).toBe(false);
});

test("a category's chevron leads its name and points the way it opens", async () => {
  const closed = await show(({ model }) =>
    model.toggle(model.rows()[0].key, false),
  );
  for (const [{ nodes }, symbol] of [
    [usual, "chevron.down"],
    [closed, "chevron.right"],
  ] as const) {
    const around = (id: number) => nodes.find((n) => n.children.includes(id))!;
    const name = around(nodes.find((n) => n.text === "Blur & Sharpen")!.id);
    const [first, , last] = around(name.id).children;
    expect(last).toBe(name.id);
    expect(nodes.find((n) => n.id === first)!.props.attr).toEqual({ symbol });
  }
});

test("an effect is dragged by its id and name; nothing can be dropped here", () => {
  const { model } = fixture();
  expect(model.drag("blur")).toEqual({
    kind: "effect",
    id: "blur",
    label: "Gaussian Blur",
  });
  expect(model.inspect().acceptsDrops).toBe(false);
  model.dispose();
});

test("native AX labels, selected/expanded/disabled values and single list Tab stop are projected", async () => {
  const { model } = fixture();
  model.select(itemRow(model).key);
  model.setFocus("search");
  const e = new Evaluation(surfaceWire());
  try {
    await e.render(<EffectsPanel model={model} bindings={bindings} />);
    const native = replay(e.commits).at(-1)!;
    const ax = (id: string) =>
      native.accessibility.find(
        (node: { id: number }) => node.id === e.node(id).id,
      );
    expect(ax(ids.panel)).toMatchObject({ role: "Group", label: "Effects" });
    expect(ax(ids.search)).toMatchObject({
      role: "TextInput",
      label: "Search effects",
    }); // SearchInput missing in kit.
    expect(ax(ids.scope)).toMatchObject({
      role: "ComboBox",
      label: "Category, All",
    });
    expect(ax(ids.list)).toMatchObject({ role: "Tree", label: "Effects" });
    const row = itemRow(model);
    expect(ax(ids.row(row.key))).toMatchObject({
      role: "TreeItem",
      label: "Gaussian Blur, effect, Blur & Sharpen",
      selected: true,
    });
    expect(ax(ids.add(row.key))).toMatchObject({
      role: "Button",
      label: "Add Gaussian Blur",
      disabled: true,
      actions: [],
    });
    expect(native.focusOrder).toEqual([
      e.node(ids.search).id,
      e.node(ids.scope).id,
      e.node(ids.list).id,
    ]);
  } finally {
    model.dispose();
    await e.dispose();
  }
});
test("surface row click only selects; Add stops propagation and double-click applies through the model", async () => {
  const { model, applied } = fixture();
  model.setTarget({ id: "layer", effects: [] });
  const e = new Evaluation(surfaceWire());
  try {
    await e.render(<EffectsPanel model={model} bindings={bindings} />);
    const row = itemRow(model);
    await e.event(ids.row(row.key), "click");
    expect(model.selected).toBe("blur");
    expect(applied).toHaveLength(0);
    await e.event(ids.add(row.key), "click");
    expect(applied).toHaveLength(1);
    // Recents adds another presentation; stable key still addresses the original.
    await e.event(ids.row(row.key), "doubleclick");
    expect(applied).toHaveLength(2);
    const secondClick = { key: "", clickCount: 2 };
    await e.event(ids.add(row.key), "click", secondClick);
    await e.event(ids.add(row.key), "doubleclick");
    expect(applied).toHaveLength(2);
  } finally {
    model.dispose();
    await e.dispose();
  }
});
test("a preset's menu, its new name and the undo of its deletion reach the host", async () => {
  const { model } = fixture();
  model.replaceRegistry({
    items: [{ ...items[0], id: "preset:a", label: "Soft", kind: "preset" }],
    groups: [],
  });
  model.hover(itemRow(model, "preset:a").key);
  const seen: unknown[] = [];
  model.presetMenu = async (id) => void seen.push(["menu", id]);
  model.presetAction = async (...args) => void seen.push(args);
  const { root, commits } = recorder();
  const render = () =>
    root.render(<EffectsPanel model={model} bindings={bindings} />);
  const press = (label: string, type = "click", detail = {}) =>
    root.drive(
      root
        .inspect()
        .nodes.find(
          (n) => n.props.label === label && n.props.role !== "treeitem",
        )!.id,
      type,
      detail,
    );
  await render();
  await press("More actions for Soft");
  model.renamingPreset = "preset:a";
  await render();
  await press("Preset name", "change", { value: "Softer" });
  model.renamingPreset = null;
  model.deletedPresetName = "Soft";
  await render();
  expect(read(commits).lines).toContain('"Deleted “Soft”"');
  await press("Undo delete preset");
  expect(seen).toEqual([
    ["menu", "preset:a"],
    ["preset:a", "rename", "Softer"],
    ["preset:", "undo"],
  ]);
  model.dispose();
  await root.dispose();
});
test("surface keyboard and search events use model state, focus requests and exact token highlighting", async () => {
  const { model, applied } = fixture();
  model.setTarget({ id: "layer", effects: [] });
  const e = new Evaluation(surfaceWire());
  try {
    await e.render(<EffectsPanel model={model} bindings={bindings} />);
    await e.event(ids.search, "focus");
    await e.event(ids.search, "input", { value: "BLUR" });
    expect(model.rows()).toHaveLength(1);
    await e.event(ids.search, "keydown", { key: "ArrowDown" });
    expect(model.focus).toBe("list");
    expect(model.focusRequest).toBe(ids.row(itemRow(model).key));
    await e.event(ids.list, "keydown", { key: "Enter" });
    expect(applied).toHaveLength(1);
    await e.event(ids.list, "keydown", { key: "Escape" });
    expect(model.focusRequest).toBe(ids.search);
  } finally {
    model.dispose();
    await e.dispose();
  }
});
test("Increase Contrast adds token-only outlines, with no literal visual values", async () => {
  const { model } = fixture();
  model.select(itemRow(model).key);
  const e = new Evaluation(surfaceWire());
  try {
    await e.render(
      <EffectsPanel model={model} bindings={bindings} increaseContrast />,
    );
    const native = replay(e.commits).at(-1)!;
    expect(native.diagnostics).toEqual([]);
    expect(e.node(ids.panel).props.style).toMatchObject({
      borderWidth: { token: "metrics.border" },
      borderColor: { token: "colors.separator" },
    });
    expect(e.node(ids.row(itemRow(model).key)).props.style).toMatchObject({
      background: { token: "colors.selected_fill" },
    });
  } finally {
    model.dispose();
    await e.dispose();
  }
});

test("native scope, disclosure and hover observations update the same model and keep Add visible for a selected layer", async () => {
  const { model } = fixture();
  model.setTarget({ id: "layer", effects: [] });
  const e = new Evaluation(surfaceWire());
  try {
    await e.render(<EffectsPanel model={model} bindings={bindings} />);
    await model.setQuery("blur");
    await e.flush();
    await e.event(ids.scope, "change", { value: "group:Stylize" });
    expect(model.query).toBe("");
    expect(model.scope).toBe("group:Stylize");
    expect(model.rows()).toHaveLength(1);
    await e.event(ids.scope, "change", { value: "all" });
    const row = itemRow(model);
    expect(e.find(ids.add(row.key))).toBeDefined();
    await e.event(ids.row(row.key), "pointermove");
    expect(e.find(ids.add(row.key))).toBeDefined();
    await e.event(ids.list, "pointermove");
    expect(e.find(ids.add(row.key))).toBeDefined();
    await e.event(ids.row(row.parent!), "click");
    expect(model.rows().some((other) => other.key === row.key)).toBe(false);
  } finally {
    model.dispose();
    await e.dispose();
  }
});
