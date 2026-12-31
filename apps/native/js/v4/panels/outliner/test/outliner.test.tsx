import { expect, test } from "bun:test";
import { replay } from "../../../eval/native-wire";
import { recorder } from "../../../test/helpers";
import {
  lines,
  OutlinerModel,
  pick,
  type Part,
  type SceneRow,
  type SceneState,
} from "../model";
import { OutlinerPanel, ROWS } from "../panel";

const row = (id: string, props: Partial<SceneRow> = {}): SceneRow => ({
  id,
  label: id,
  kind: "model3d",
  depth: 0,
  parent: null,
  children: 0,
  visible: true,
  locked: false,
  selected: false,
  parts: [],
  ...props,
});
const part = (v: string, props: Partial<Part> = {}): Part => ({
  v,
  label: v,
  depth: 0,
  parent: null,
  children: 0,
  visible: true,
  edited: false,
  ...props,
});
const scene = (
  rows: SceneRow[],
  active: SceneState["part"] = null,
): SceneState => ({ open: true, rows, part: active });
const view = (
  query = "",
  original = false,
  open: [string, boolean][] = [],
) => ({
  query,
  original,
  open: new Map(open),
});
const names = (state: SceneState, v = view()) =>
  lines(state, v).map((l) => `${"  ".repeat(l.depth)}${l.label}`);

const camera = [
  part("0", {
    label: "Lens0",
    raw: "CAD_Lens0",
    alias: "Lens",
    group: "Camera",
    material: "Glass",
  }),
  part("1", { label: "Body", group: "Frame" }),
];

test("layers nest under what carries them and close with it", () => {
  const state = scene([
    row("rig", { kind: "null", children: 1 }),
    row("lamp", { kind: "light3d", depth: 1, parent: "rig" }),
    row("cam", { kind: "camera3d" }),
  ]);
  expect(names(state)).toEqual(["rig", "  lamp", "cam"]);
  expect(names(state, view("", false, [["layer:rig", false]]))).toEqual([
    "rig",
    "cam",
  ]);
  const hidden = lines(
    scene([{ ...state.rows[0], visible: false }, ...state.rows.slice(1)]),
    view(),
  );
  expect(hidden.map((l) => [l.visible, l.dimmed])).toEqual([
    [false, false],
    [true, true],
    [true, false],
  ]);
});

test("parts stand in folders under their model, or as its file nests them", () => {
  const phone = row("phone", { parts: camera });
  // The only model stands open, two wait to be asked.
  expect(names(scene([phone]))).toEqual(["phone", "  Camera", "  Frame"]);
  const two = scene([phone, row("pad", { parts: [part("a"), part("b")] })]);
  expect(names(two)).toEqual(["phone", "pad"]);
  expect(names(two, view("", true, [["layer:phone", true]]))).toEqual([
    "phone",
    "  CAD_Lens0",
    "  Body",
    "pad",
  ]);
  // A part picked in the viewer opens the way to itself.
  const picked = lines(
    scene([{ ...phone, selected: true }, two.rows[1]], {
      layer: "phone",
      key: "0",
    }),
    view(),
  );
  expect(picked.map((l) => [l.label, l.selected])).toEqual([
    ["phone", false],
    ["Camera", false],
    ["Lens", true],
    ["Frame", false],
    ["pad", false],
  ]);
});

test("a row says how many it holds, or what it is", () => {
  const state = scene([
    row("phone", { parts: camera }),
    row("rig", { kind: "null", children: 1 }),
    row("lamp", { kind: "light3d", depth: 1, parent: "rig" }),
    row("empty", { kind: "null" }),
  ]);
  const open = view("", false, [
    ["layer:phone", true],
    ["folder:phone:Camera", true],
  ]);
  expect(lines(state, open).map((l) => [l.label, l.detail])).toEqual([
    ["phone", "2"],
    ["Camera", "1"],
    ["Lens", "Glass"],
    ["Frame", "1"],
    ["rig", "1"],
    ["lamp", "Light"],
    ["empty", "Null"],
  ]);
});

test("a part named after its material does not say it twice", () => {
  const parts = [
    part("0", { label: "Glass #2", material: "Glass" }),
    part("1", { label: "Lens", material: "Glass" }),
  ];
  expect(
    lines(scene([row("m", { parts })]), view()).map((l) => l.detail),
  ).toEqual(["2", "", "Glass"]);
});

test("a nested part's parents open with it, and only children open themselves", () => {
  const tree = [
    part("0", { children: 2 }),
    part("0_0", { parent: "0", depth: 1, children: 1 }),
    part("0_0_0", { parent: "0_0", depth: 2 }),
    part("0_1", { parent: "0", depth: 1 }),
  ];
  const model = row("m", { parts: tree, selected: true });
  expect(names(scene([model]))).toEqual(["m", "  0", "    0_0", "    0_1"]);
  expect(names(scene([model], { layer: "m", key: "0_0_0" }))).toEqual([
    "m",
    "  0",
    "    0_0",
    "      0_0_0",
    "    0_1",
  ]);
});

test("search finds layers, original names and materials, and keeps their place", () => {
  const state = scene([
    row("rig", { kind: "null", children: 1 }),
    row("phone", { depth: 1, parent: "rig", parts: camera }),
    row("lamp", { kind: "light3d" }),
  ]);
  for (const query of ["glass", "CAD Lens0"])
    expect(names(state, view(query))).toEqual([
      "rig",
      "  phone",
      "    Camera",
      "      Lens",
    ]);
  expect(names(state, view("lamp"))).toEqual(["lamp"]);
  expect(names(state, view("nothing"))).toEqual([]);
});

test("a click selects one, Command adds or takes one, Shift takes the span", () => {
  const state = scene([
    row("a", { selected: true }),
    row("b"),
    row("c", { selected: true }),
  ]);
  const shown = lines(state, view());
  expect(pick(state, shown, shown[1], "a", {})).toEqual(["b"]);
  expect(pick(state, shown, shown[1], "a", { command: true })).toEqual([
    "a",
    "c",
    "b",
  ]);
  expect(pick(state, shown, shown[2], "a", { command: true })).toEqual(["a"]);
  expect(pick(state, shown, shown[2], "a", { shift: true })).toEqual([
    "a",
    "b",
    "c",
  ]);
});

async function fixture(first: SceneState) {
  let state = first;
  const actions: unknown[] = [];
  const pointed: (string | null)[] = [];
  const revealed: number[] = [];
  const model = new OutlinerModel(
    () => state,
    async (action) => void actions.push(action),
    (error) => {
      throw error;
    },
  );
  model.refresh();
  const { root, commits } = recorder();
  await root.render(
    <OutlinerPanel
      model={model}
      bindings={{ search: "s", rename: "r" }}
      rowHeight={34}
      point={(line) => pointed.push(line && line.key)}
      reveal={(index) => revealed.push(index)}
    />,
  );
  const node = (id: string) =>
    [...root.host.nodes.values()].find((n) => n.props.id === id);
  return {
    actions,
    pointed,
    revealed,
    node,
    async fire(id: string, type: string, detail: object = {}) {
      const target = node(id)!;
      await root.dispatch(
        {
          revision: root.inspect().revision,
          target: target.id,
          preventDefault: false,
          deliveries: [
            { id: target.id, capture: true },
            { id: target.id, capture: false },
          ],
        },
        type,
        detail,
      );
      await root.flush();
      await model.settled();
      await root.flush();
    },
    async show(next: SceneState) {
      state = next;
      model.refresh();
      await root.flush();
    },
    end() {
      const result = replay(commits as never).at(-1)!;
      expect(result.diagnostics).toEqual([]);
      expect(result.wireDiagnostics).toEqual([]);
    },
  };
}

test("rows select, hide, outline and rename what they stand for", async () => {
  const f = await fixture(
    scene([row("phone", { parts: camera }), row("lamp", { kind: "light3d" })]),
  );
  await f.fire("outliner:layer:lamp", "click");
  await f.fire("outliner:folder:phone:Frame", "click");
  await f.fire("outliner:part:phone:1", "click");
  await f.fire("outliner:eye:part:phone:1", "click");
  await f.fire("outliner:eye:layer:lamp", "click");
  expect(f.actions).toEqual([
    { type: "select", layers: ["lamp"] },
    { type: "select", layers: ["phone"], part: "1" },
    { type: "visible", layer: "phone", part: "1", value: false },
    { type: "visible", layer: "lamp", value: false },
  ]);
  await f.fire("outliner:part:phone:1", "pointerenter");
  await f.fire(ROWS, "pointerleave");
  expect(f.pointed).toEqual(["part:phone:1", null]);
  await f.fire("outliner:original", "click");
  expect(f.node("outliner:folder:phone:Frame")).toBeUndefined();
  expect(f.node("outliner:part:phone:1")).toBeDefined();
  await f.fire("outliner:name:layer:lamp", "doubleclick");
  await f.fire("outliner:rename:lamp", "change", { value: "Key Light" });
  expect(f.actions.at(-1)).toEqual({
    type: "rename",
    layer: "lamp",
    name: "Key Light",
  });
  expect(f.node("outliner:rename:lamp")).toBeUndefined();
  f.end();
});

test("a selection made elsewhere scrolls into view; its own does not", async () => {
  const rows = Array.from({ length: 300 }, (_, i) => row(`l${i}`));
  const f = await fixture(scene(rows));
  expect(f.node(ROWS)!.props.count).toBe(300);
  expect(f.node("outliner:layer:l250")).toBeUndefined();
  const at = (i: number) =>
    scene(rows.map((r, n) => (n === i ? { ...r, selected: true } : r)));
  await f.show(at(250));
  expect(f.revealed).toEqual([250]);
  expect(f.node("outliner:layer:l250")).toBeDefined();
  await f.fire("outliner:layer:l251", "click");
  await f.show(at(251));
  expect(f.revealed).toEqual([250]);
  f.end();
});

test("a composition without a 3D scene says what appears here", async () => {
  const f = await fixture(scene([]));
  expect(f.node(ROWS)).toBeUndefined();
  f.end();
});
