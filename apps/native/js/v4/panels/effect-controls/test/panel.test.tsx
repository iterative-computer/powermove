import { expect, test } from "bun:test";
import { EffectControls } from "../panel";
import { states, selected, radius } from "./fixtures";
import { fixture, event, find, nodes, wire } from "./helpers";
import { projection, type Projection } from "../contract";
import { changes, read } from "../../../test/reader";
import type { EventDetail, Json } from "../../../src";

test("the dock header contains the visible Effect Controls title", async () => {
  const f = await fixture(selected());
  try {
    await f.root.render(
      <EffectControls controller={f.controller} rowHeight={24} />,
    );
    const header = find(f.root, (p) => p["data-pm-slot"] === "header");
    expect(
      header.children.filter((node) => node.textContent === "Effect Controls"),
    ).toHaveLength(1);
    expect(
      header.children.some((node) => node.props.label === "Add Effect"),
    ).toBe(true);

    await f.root.render(
      <EffectControls controller={f.controller} rowHeight={24} embedded />,
    );
    expect(
      nodes(f.root).some((node) => node.props["data-pm-slot"] === "header"),
    ).toBe(false);
  } finally {
    await f.root.dispose();
    await f.controller.dispose();
  }
});

type Fixture = Awaited<ReturnType<typeof fixture>>;
async function show(
  value: Projection,
  props: {
    increaseContrast?: boolean;
    reduceMotion?: boolean;
    keyboardFocus?: boolean;
  } = {},
  act: (f: Fixture) => Promise<void> = async () => {},
) {
  const f = await fixture(value);
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} {...props} />,
  );
  await act(f);
  const reading = read(f.commits);
  const { nodes } = f.root.inspect();
  await f.root.dispose();
  await f.controller.dispose();
  const glow = nodes.find((n) => n.props.id === "layer-effects:effect:f1");
  return { ...reading, nodes, glow: glow?.props };
}
const usual = await show(selected());
const HEADER = [
  'Group "Effect Controls"',
  'Button "Add Effect"',
  'Heading "Headline · Text"',
  '"Headline"',
  '"· Text"',
];
const effect = (name: string, place: string, state: string) => [
  `ListItem "${name} effect, enabled, collapsed, ${place}"${state}`,
  `"${name}"`,
  `Button "Expand ${name}" closed`,
  `Button "Reset ${name}" (Reset Effect)`,
  `Button "Turn Off ${name}" (Turn Off)`,
  `Button "Remove ${name}" (Remove Effect)`,
];

test("a layer's effects in order, the open one with its parameter", () => {
  expect(usual.lines).toEqual([
    ...HEADER,
    'List "Effects"',
    'ListItem "Glow effect, enabled, expanded, 1 of 2" selected',
    '"Glow"',
    'Button "Collapse Glow" open',
    'Button "Reset Glow" (Reset Effect)',
    'Button "Turn Off Glow" (Turn Off)',
    'Button "Remove Glow" (Remove Effect)',
    'Group "Glow"',
    'NumberInput "Radius" = "24 pixels"',
    'Button "Keyframe, Radius" (not animated)',
    ...effect("Film Grain", "2 of 2", ""),
    'Button "Add Effect…"',
  ]);
  expect(usual.tabStops).toEqual([
    "Add Effect",
    "Effects",
    "Radius",
    "Keyframe, Radius",
    "Add Effect…",
  ]);
});

test("with nothing to show it says why", async () => {
  for (const [state, lines] of [
    [
      "no-project",
      ['Group "No Composition"', '"Open a project to start editing."'],
    ],
    [
      "no-selection",
      ['Group "No Selection"', '"Select a layer to see its effects."'],
    ],
    [
      "unsupported",
      [
        ...HEADER.slice(2),
        'Group "No Effects"',
        '"This kind of layer can’t have effects."',
      ],
    ],
  ] as const)
    expect((await show(states()[state])).lines).toEqual([HEADER[0], ...lines]);
  expect((await show(states()["no-effects"])).lines).toEqual([
    ...HEADER,
    '"No effects"',
  ]);
});

test.each<[string, string, string[]]>([
  [
    "disabled",
    "an effect switched off keeps its parameter editable",
    [
      '- ListItem "Glow effect, enabled, expanded, 1 of 2"',
      '+ ListItem "Glow effect, disabled, expanded, 1 of 2" selected',
      '- Button "Turn Off Glow"',
      '+ Button "Turn On Glow" (Turn On)',
    ],
  ],
  [
    "error",
    "an effect that is not installed shows its value, read only",
    [
      '+ "Not installed" (Glow isn’t installed. The layer draws without it, and exports stop until it’s installed or removed.)',
      '~ Button "Reset Glow" disabled (Reset Effect)',
      '- NumberInput "Radius"',
      '+ Group "Radius"',
      '+ "Radius, custom value, read only"',
      '+ "Custom value"',
      '~ Button "Keyframe, Radius" disabled (not animated)',
    ],
  ],
  [
    "collapsed",
    "a closed effect hides its parameter",
    [
      '- ListItem "Glow effect, enabled, expanded, 1 of 2"',
      '+ ListItem "Glow effect, enabled, collapsed, 1 of 2" selected',
      '- Button "Collapse Glow"',
      '+ Button "Expand Glow" closed',
      '- Group "Glow"',
      '- NumberInput "Radius"',
      '- Button "Keyframe, Radius"',
    ],
  ],
  [
    "multi-select",
    "two effects selected",
    ['~ ListItem "Film Grain effect, enabled, collapsed, 2 of 2" selected'],
  ],
])("%s: %s", async (state, _, expected) => {
  expect(changes(usual, await show(states()[state]))).toEqual(expected);
});

test("on a locked layer everything can be read and nothing changed", async () => {
  const locked = await show(states().locked);
  expect(locked.tabStops).toEqual([]);
  // What a locked layer turns off is exactly what could be used before.
  const controls = /^(Button|CheckBox|NumberInput|List|ListItem) /;
  const [button, ...rest] = locked.lines
    .filter((line) => controls.test(line))
    .map((line) => `~ ${line}`);
  expect(changes(usual, locked)).toEqual([
    button,
    "+ (Locked layers can’t be edited.)",
    ...rest,
  ]);
  expect(
    locked.lines.filter((l) => controls.test(l) && !l.includes(" disabled")),
  ).toEqual([]);
});

test("60,000 effects draw only the rows in view, numbered from where they are", async () => {
  const large = await show(states()["60k"]);
  expect(large.lines).toEqual([
    ...HEADER,
    'List "Effects"',
    ...[30_001, 30_002, 30_003].flatMap((place) =>
      effect("Glow", `${place} of 60000`, ""),
    ),
    'Button "Add Effect…"',
  ]);
  expect(large.nodes.length).toBeLessThan(80);
  expect(
    large.nodes.find((n) => n.props.count === 60_000)!.props.range,
  ).toEqual([30_000, 30_003]);
});

// These read the same; the row is drawn differently.
const GLOW = "layer-effects:effect:f1";
const on = (id: string, type: string, detail?: EventDetail) => (f: Fixture) =>
  event(f.root, find(f.root, (p) => p.id === id).id, type, detail);
test("an effect row shows the pointer, the keyboard and what is dragged over it", async () => {
  const idle = selected();
  idle.selectedCount = 0;
  for (const row of idle.rows) if (row.kind === "effect") row.selected = false;
  const plain = await show(idle);
  expect(plain.glow!.style).not.toHaveProperty("background");
  const hovered = await show(idle, {}, on(GLOW, "pointermove"));
  expect(changes(plain, hovered)).toEqual([]);
  expect(hovered.glow!.style).toMatchObject({
    background: { token: "colors.hover" },
  });

  for (const [act, metadata] of [
    [on("layer-effects:list", "focus"), { focused: true }],
    [on(GLOW, "dragstart"), { dragging: true, dragOpacity: 0.5 }],
    [
      on(GLOW, "dragover", {
        drag: {
          types: ["application/x-powermove-effect-definition"],
          data: { "application/x-powermove-effect-definition": "blur" },
          effect: "copy",
        },
      }),
      { dragging: false, insertBefore: true },
    ],
  ] as const) {
    const now = await show(selected(), { keyboardFocus: true }, act);
    expect(changes(usual, now)).toEqual([]);
    expect(now.glow!.metadata).toMatchObject(metadata);
  }
  expect(usual.glow!.metadata).toMatchObject({
    focused: false,
    dragging: false,
    insertBefore: false,
  });
});

test("more contrast adds outlines; less motion reaches every row", async () => {
  const contrast = await show(selected(), { increaseContrast: true });
  expect(changes(usual, contrast)).toEqual([]);
  expect(
    contrast.nodes.find((n) => n.props.id === "layer-effects")!.props.style,
  ).toMatchObject({ borderColor: { token: "colors.separator" } });
  const still = await show(selected(), { reduceMotion: true });
  expect(changes(usual, still)).toEqual([]);
  const rows = still.nodes.filter((n) => n.props.role === "listitem");
  expect(rows.map((n) => (n.props.metadata as any).reduceMotion)).toEqual([
    true,
    true,
  ]);
});
test("§2/5/6 one list stop, stable value column, exact names and separate parameter controls", async () => {
  const f = await fixture(selected());
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const list = find(f.root, (p) => p.id === "layer-effects:list");
  expect(list.props.tabIndex).toBe(0);
  for (const row of nodes(f.root).filter((n) => n.props.role === "listitem"))
    expect(row.props.tabIndex).toBe(-1);
  const row = find(f.root, (p) => p["data-pm-component"] === "inspector-row");
  const value = nodes(f.root).find(
    (n) => n.parentNode === row && n.props["data-pm-slot"] === "value",
  )!;
  // The host sizes the columns of every row alike: the slot pins no width.
  expect(value.props.style).toBeUndefined();
  expect(find(f.root, (p) => p.label === "Turn Off Glow").props.title).toBe(
    "Turn Off",
  );
  expect(find(f.root, (p) => p.label === "Reset Glow").props.title).toBe(
    "Reset Effect",
  );
  expect(find(f.root, (p) => p.label === "Remove Glow").props.title).toBe(
    "Remove Effect",
  );
  expect(find(f.root, (p) => p.label === "Keyframe, Radius").props.title).toBe(
    "not animated",
  );
  await f.root.dispose();
  await f.controller.dispose();
});
test("the effect rows keep their height in a short dock: the list asks for them", async () => {
  const f = await fixture(selected());
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const list = find(f.root, (p) => p.id === "layer-effects:list");
  const count = find(f.root, (p) => p.itemSize === 24).props.count as number;
  expect(count).toBeGreaterThan(1);
  // A body shorter than the rows scrolls the panel, never squeezes the list.
  expect((list.props.metadata as Record<string, unknown>).rowFloor).toBe(count);
  await f.root.dispose();
  await f.controller.dispose();
});
test("model projection rejects invalid windows, duplicate ids, values and control schemas", () => {
  for (const mutate of [
    (p: any) => (p.range = [0, 99]),
    (p: any) => (p.rows[1].id = "f1"),
    (p: any) => (p.rows[1].parameter.value = false),
    (p: any) => (p.rows[1].parameter.control = "made-up"),
    (p: any) => (p.selectedCount = 9),
  ]) {
    const p = selected();
    mutate(p);
    expect(() => projection(p as unknown as Json)).toThrow();
  }
});

test("§6 native AccessKit exposes selected rows, what each switch does, and numeric spoken units", async () => {
  const f = await fixture(selected());
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const ax = wire(f.commits).accessibility;
  expect(ax.find((n: any) => n.label === "Effects")).toMatchObject({
    role: "List",
  });
  expect(
    ax.find((n: any) => n.role === "ListItem" && n.selected),
  ).toMatchObject({ label: "Glow effect, enabled, expanded, 1 of 2" });
  expect(ax.find((n: any) => n.label === "Turn Off Glow")).toMatchObject({
    role: "Button",
  });
  expect(ax.find((n: any) => n.role === "NumberInput")).toMatchObject({
    label: "Radius",
    numericValue: 24,
    value: "24 pixels",
  });
  await f.root.dispose();
  await f.controller.dispose();
});

// U2: a grade's wheel is one summary row: its master a field (its binding
// registered), red, green and blue in their inks, and Open in Color, which
// restores a maximised Effect Controls and shows the Color panel.
test("a colour wheel sums up on one row and opens in the Color panel", async () => {
  const channel = (key: string, value: number) => ({
    ...radius,
    id: `{"layer":"a","path":"w.${key}"}`,
    effect: "w",
    key,
    label: key,
    binding: `w.${key}`,
    value,
  });
  const p = {
    ...selected(),
    count: 2,
    effectCount: 1,
    range: [0, 2] as [number, number],
    rows: [
      { ...selected().rows[0], id: "w", label: "Color Wheels", effectCount: 1 },
      {
        kind: "summary" as const,
        id: "summary:w:lift",
        effect: "w",
        group: "lift",
        label: "Lift",
        parameters: [
          channel("liftMaster", -0.03),
          channel("liftRed", -0.02),
          channel("liftGreen", 0),
          channel("liftBlue", 0.06),
        ],
        effectLabel: "Color Wheels",
        enabled: true,
      },
    ],
  } as unknown as Parameters<typeof fixture>[0];
  const f = await fixture(p);
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const master = find(f.root, (q) => q.binding === "w.liftMaster");
  expect(master.props.value).toBe(-0.03);
  expect(nodes(f.root).some((n) => n.textContent === "−0.02")).toBe(true);
  const open = nodes(f.root).find(
    (n) => n.props.id === "layer-effects:open-color:summary:w:lift",
  )!;
  await event(f.root, open.id, "click");
  expect(f.kit.commands).toEqual(["restorePanel", "panel:activate:color"]);
  await f.root.dispose();
  await f.controller.dispose();
});

test("empty effects is one quiet row and shows a wash only for accepted drops", async () => {
  const f = await fixture(states()["no-effects"]!);
  await f.root.render(
    <EffectControls controller={f.controller} rowHeight={24} />,
  );
  const review = process.env.PM_EFFECT_REVIEW_STATES;
  if (review) await Bun.write(`${review}/empty.json`, JSON.stringify(f.commits));
  const empty = () => find(f.root, (p) => p.id === "layer-effects:empty");
  expect(nodes(f.root).some((n) => n.textContent === "No effects")).toBe(true);
  expect(
    nodes(f.root).some((n) => n.props.id === "layer-effects:add-bottom"),
  ).toBe(false);
  expect(empty().props.style).toMatchObject({
    minHeight: { token: "metrics.inspector_row" },
    color: { token: "colors.muted" },
    fontSize: { token: "typography.body" },
  });
  await event(f.root, empty().id, "dragover", {
    drag: {
      types: ["application/x-powermove-effect-definition"],
      data: { "application/x-powermove-effect-definition": "blur" },
      effect: "copy",
    },
  });
  expect(
    nodes(f.root).some((n) => n.textContent === "Drop to add effect"),
  ).toBe(true);
  expect(empty().props.style).toMatchObject({
    background: { token: "colors.selected_fill" },
  });
  if (review) await Bun.write(`${review}/drop.json`, JSON.stringify(f.commits));
  await event(f.root, empty().id, "dragleave");
  expect(nodes(f.root).some((n) => n.textContent === "No effects")).toBe(true);
  await f.root.dispose();
  await f.controller.dispose();
});
