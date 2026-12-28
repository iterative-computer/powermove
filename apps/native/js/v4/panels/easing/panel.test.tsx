import { expect, test } from "bun:test";
import { replay } from "../../eval/native-wire";
import { recorder } from "../../test/helpers";
import { EasingModel, type EasingState } from "./model";
import { EasingPanel, type MenuItem } from "./panel";

async function fixture(count = 0, detailed = true) {
  let state: EasingState = {
    open: true,
    count,
    presets: [{ id: "easeOut", curve: [0, 0, 0.58, 1] }],
  };
  const actions: unknown[] = [];
  const model = new EasingModel(
    () => state,
    async (a) => {
      actions.push(a);
    },
    (e) => {
      throw e;
    },
  );
  model.refresh();
  // The More menu answers with `choices`, in turn.
  const choices: string[] = [];
  const menus: MenuItem[][] = [];
  const { root, commits } = recorder();
  await root.render(
    <EasingPanel
      model={model}
      menu={async (items) => {
        menus.push(items);
        return choices.shift() ?? null;
      }}
      bindings={{ curve: "c", outX: "x", inX: "i" }}
    />,
  );
  const node = (id: string) =>
    [...root.host.nodes.values()].find((n) => n.props.id === id)!;
  const fire = async (
    id: string,
    type: string,
    detail: { key?: string; value?: string | number | number[] } = {},
  ) => {
    const n = node(id);
    await root.dispatch(
      {
        revision: root.inspect().revision,
        target: n.id,
        preventDefault: false,
        deliveries: [{ id: n.id, capture: false }],
      },
      type,
      detail,
    );
    await root.flush();
  };
  // The curve alone by default; its controls and presets on request.
  if (detailed) await fire("easing:details", "click");
  return {
    root,
    commits,
    actions,
    node,
    fire,
    menus,
    /** Chooses a row of the More menu. */
    choose: async (id: string) => {
      choices.push(id);
      await fire("easing:more", "click");
      await new Promise((r) => setTimeout(r, 0));
      await root.flush();
    },
    select: async (count: number) => {
      state = { ...state, count };
      model.refresh();
      await root.flush();
    },
    refresh: async (patch: Partial<EasingState>) => {
      state = { ...state, ...patch };
      model.refresh();
      await root.flush();
    },
    settle: () => model.settled(),
  };
}
test("the panel shows the curve alone until its controls are asked for", async () => {
  const f = await fixture(1, false);
  expect(f.node("easing:curve")).toBeDefined();
  for (const id of ["more", "group", "preset:easeOut", "influence:outgoing"])
    expect(f.node(`easing:${id}`)).toBeUndefined();
  expect(f.node("easing:details").props["aria-expanded"]).toBe(false);
  await f.fire("easing:details", "click");
  expect(f.node("easing:details").props["aria-expanded"]).toBe(true);
  expect(f.node("easing:preset:easeOut")).toBeDefined();
  await f.root.dispose();
});

test("the header and the headings publish symbols the native renderer reads", async () => {
  const f = await fixture(1);
  await f.fire("easing:curve", "input", { value: [0.2, 0.1, 0.8, 0.9] });
  const symbols = {
    copy: "square.on.square",
    more: "ellipsis",
    apply: "return",
    mirror: "flip.horizontal",
    undo: "arrow.uturn.backward",
    redo: "arrow.uturn.forward",
    "save-preset": "plus",
  };
  await f.choose("auto-apply");
  await f.fire("easing:curve", "change", { value: [0.2, 0.1, 0.8, 0.9] });
  for (const [id, symbol] of Object.entries(symbols)) {
    const { metadata, attr } = f.node(`easing:${id}`).props;
    expect({ ...metadata, ...attr }).toHaveProperty("symbol", symbol);
    expect(metadata).not.toHaveProperty("pmKit.symbol");
  }
  await f.root.dispose();
});

test("the More menu holds the one-step curves and how a curve is applied", async () => {
  const f = await fixture();
  await f.fire("easing:more", "click");
  const rows = f.menus[0];
  expect(rows.map((r) => r?.label ?? "")).toEqual([
    "Easy Ease",
    "Ease In",
    "Ease Out",
    "Reset Curve",
    "",
    "Paste Easing",
    "Apply Curve",
    "Auto Apply",
    "",
    "Ease Between Keyframes",
    "Ease All Sides",
  ]);
  const row = (id: string) => f.menus.at(-1)!.find((r) => r?.id === id)!;
  expect(row("apply").disabled).toBe(true);
  expect(row("auto-apply").checked).toBe(true);
  expect(row("between").checked).toBe(true);
  await f.choose("auto-apply");
  await f.choose("all");
  await f.fire("easing:more", "click");
  expect(row("auto-apply").checked).toBe(false);
  expect(row("between").checked).toBe(false);
  expect(row("all").checked).toBe(true);
  await f.root.dispose();
});

test("a preset group is chosen by name, and the menu starts a new one", async () => {
  const f = await fixture();
  await f.refresh({
    library: {
      stateRevision: "1",
      source: {
        version: 1,
        active: "fav",
        groups: [{ id: "fav", name: "Favorites", presets: [] }],
      },
    },
  });
  const group = () => f.node("easing:group").props;
  expect(JSON.stringify(group())).toContain("Group 1");
  expect(group().value).toBe("fav");
  expect(f.node("easing:preset:easeOut")).toBeUndefined();
  await f.fire("easing:group", "change", { value: "default" });
  expect(group().value).toBe("default");
  expect(f.node("easing:preset:easeOut")).toBeDefined();
  await f.fire("easing:group", "change", { value: "new-group" });
  expect(group().value).toBe("default");
  expect(f.node("easing:group-name").props.value).toBe("Group 3");
  await f.root.dispose();
});

test("the dock can scroll the full panel body as selection changes", async () => {
  const f = await fixture();
  const layout = () =>
    [...f.root.host.nodes.values()].map((n) => [
      n.id,
      Object.fromEntries(
        Object.entries(n.props.style ?? {}).filter(([key]) => key !== "color"),
      ),
    ]);
  const before = layout();
  const body = f.node("easing:content");
  expect(body.props.style).toMatchObject({
    flexGrow: 1,
    flexShrink: 0,
    paddingBottom: { token: "metrics.inset" },
  });
  expect(body.props.style).not.toHaveProperty("overflowY");
  expect([...f.root.host.nodes.values()].some((n) => n.type === "scroll")).toBe(
    false,
  );
  expect(body.children.at(-1)).toBe(f.node("easing:status"));
  await f.select(1);
  expect(layout()).toEqual(before);
  await f.select(5);
  expect(layout()).toEqual(before);
  await f.root.dispose();
});
test("presets load into the editable graph with no selection", async () => {
  const f = await fixture();
  expect(f.node("easing:curve").props.disabled).not.toBe(true);
  await f.fire("easing:preset:easeOut", "click");
  expect(f.actions).toEqual([]);
  expect(f.node("easing:curve").props.value).toEqual([0, 0, 0.58, 1]);
  expect(f.node("easing:status").props.label).toBe(
    "Select keyframes to apply easing",
  );
  await f.select(1);
  await f.fire("easing:apply", "click");
  await f.settle();
  expect(f.actions).toEqual([{ type: "curve", curve: [0, 0, 0.58, 1] }]);
  await f.root.dispose();
});
test("hover never applies; click sends one action and selects the matching tile", async () => {
  const f = await fixture(2);
  await f.fire("easing:preset:easeOut", "pointerenter");
  expect(f.actions).toEqual([]);
  expect(f.node("easing:status").props.label).toBe("Ease Out · 0% / 42%");
  expect(
    (f.node("easing:curve").props.metadata as { pmKit: { preview?: number[] } })
      .pmKit.preview,
  ).toEqual([0, 0, 0.58, 1]);
  await f.fire("easing:preset:easeOut", "pointerleave");
  expect(
    (f.node("easing:curve").props.metadata as { pmKit: { preview?: number[] } })
      .pmKit.preview,
  ).toBeUndefined();
  await f.fire("easing:preset:easeOut", "click");
  await f.settle();
  await f.root.flush();
  expect(f.actions).toEqual([{ type: "preset", preset: "easeOut" }]);
  expect(f.node("easing:preset:easeOut").props["aria-selected"]).toBe(true);
  await f.root.dispose();
});

test("native surface validator accepts selection, preview and apply publications", async () => {
  const f = await fixture();
  await f.select(2);
  await f.fire("easing:preset:easeOut", "pointerenter");
  await f.fire("easing:preset:easeOut", "click");
  await f.settle();
  await f.root.flush();
  await f.fire("easing:save-preset", "click");
  await f.fire("easing:group", "change", { value: "new-group" });
  await f.refresh({
    library: {
      stateRevision: "1",
      source: {
        version: 1,
        active: "fav",
        groups: [{ id: "fav", name: "Favorites", presets: [] }],
      },
    },
  });
  await f.fire("easing:group", "change", { value: "default" });
  const rows = replay(f.commits);
  expect(rows.filter((r) => !r.accepted)).toEqual([]);
  expect(rows).toHaveLength(f.commits.length);
  await f.root.dispose();
});

test("interpolation and matching curve read back from the native selection", async () => {
  const f = await fixture(2);
  await f.refresh({ interpolation: "hold", curve: [0, 0, 1, 1] });
  expect(f.node("easing:interpolation").props.value).toBe("hold");
  await f.refresh({ interpolation: "continuous", curve: [0, 0, 0.58, 1] });
  expect(f.node("easing:interpolation").props.value).toBe("continuous");
  expect(f.node("easing:preset:easeOut").props["aria-selected"]).toBe(true);
  expect(f.actions).toEqual([]);
  await f.root.dispose();
});

test("preset keyboard activation uses Enter and leaves Space to transport", async () => {
  const f = await fixture(2);
  await f.fire("easing:preset:easeOut", "keydown", { key: " " });
  await f.settle();
  expect(f.actions).toEqual([]);
  await f.fire("easing:preset:easeOut", "keydown", { key: "Enter" });
  await f.settle();
  expect(f.actions).toEqual([{ type: "preset", preset: "easeOut" }]);
  await f.root.dispose();
});

test("curve and influence drags preview locally and commit once", async () => {
  const f = await fixture(2);
  await f.fire("easing:curve", "input", { value: [0.2, 0.1, 0.8, 0.9] });
  await f.fire("easing:curve", "input", { value: [0.3, 0.1, 0.8, 0.9] });
  expect(f.node("easing:curve").props.value).toEqual([0.3, 0.1, 0.8, 0.9]);
  expect(f.actions).toEqual([]);
  await f.fire("easing:curve", "change", { value: [0.3, 0.1, 0.8, 0.9] });
  await f.settle();
  expect(f.actions).toEqual([{ type: "curve", curve: [0.3, 0.1, 0.8, 0.9] }]);
  const n = await fixture(2);
  await n.fire("easing:influence:outgoing", "input", { value: "50" });
  await n.fire("easing:influence:outgoing", "input", { value: "70" });
  expect(n.actions).toEqual([]);
  expect(n.node("easing:curve").props.value).toEqual([0.7, 0, 1, 1]);
  await n.fire("easing:influence:outgoing", "change", { value: 70 });
  await n.settle();
  expect(n.actions).toEqual([{ type: "curve", curve: [0.7, 0, 1, 1] }]);
  await f.root.dispose();
  await n.root.dispose();
});

test("manual drag, mirror and undo stay local until Apply", async () => {
  const f = await fixture(2);
  await f.choose("auto-apply");
  await f.fire("easing:curve", "input", { value: [0.1, 0, 0.6, 1] });
  await f.fire("easing:curve", "input", { value: [0.2, 0, 0.6, 1] });
  await f.fire("easing:curve", "change", { value: [0.2, 0, 0.6, 1] });
  await f.refresh({ curve: [0, 0, 1, 1] });
  expect(f.node("easing:curve").props.value).toEqual([0.2, 0, 0.6, 1]);
  await f.fire("easing:undo", "click");
  expect(f.node("easing:curve").props.value).toEqual([0, 0, 1, 1]);
  expect(f.node("easing:undo").props.disabled).toBe(true);
  await f.fire("easing:redo", "click");
  await f.fire("easing:mirror", "click");
  expect(f.node("easing:curve").props.value).toEqual([0.4, 0, 0.8, 1]);
  expect(f.actions).toEqual([]);
  await f.fire("easing:apply", "click");
  await f.settle();
  expect(f.actions).toEqual([{ type: "curve", curve: [0.4, 0, 0.8, 1] }]);
  await f.root.dispose();
});

test("copy uses the selected keys and paste applies their curve to another selection", async () => {
  const f = await fixture(1);
  const from = [0.25, 0, 0.75, 1] as const;
  await f.refresh({ selection: [1, ["a"], []], curve: [...from] });
  await f.choose("auto-apply");
  await f.fire("easing:curve", "change", { value: [0.4, 0, 0.6, 1] });
  await f.fire("easing:copy", "click");
  await f.refresh({ selection: [1, ["b"], []], curve: [0, 0, 1, 1] });
  await f.choose("paste");
  await f.settle();
  expect(f.actions).toEqual([{ type: "curve", curve: [...from] }]);
  expect(f.node("easing:curve").props.value).toEqual([...from]);
  await f.root.dispose();
});

test("multi-keyframe mixed curves unify on edit and support scope toggle", async () => {
  const f = await fixture(3);
  await f.refresh({
    count: 3,
    segments: 2,
    mixed: true,
    curve: [0, 0, 0.58, 1],
  });
  expect(f.node("easing:status").props.label).toBe(
    "3 keyframes selected · 2 segments · Mixed curves",
  );
  // Preset tile is not falsely marked active when curves are mixed.
  expect(f.node("easing:preset:easeOut").props["aria-selected"]).toBe(false);
  // Clicking the preset applies to all selected segments.
  await f.fire("easing:preset:easeOut", "click");
  await f.settle();
  expect(f.actions).toEqual([{ type: "preset", preset: "easeOut" }]);
  // Toggling scope in More tools sends explicit scope:"all".
  await f.choose("all");
  await f.fire("easing:preset:easeOut", "click");
  await f.settle();
  expect(f.actions[1]).toEqual({
    type: "preset",
    preset: "easeOut",
    scope: "all",
  });
  await f.root.dispose();
});
