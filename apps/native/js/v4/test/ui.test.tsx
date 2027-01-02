import { test, expect } from "bun:test";
import { recorder } from "./helpers";
import * as UI from "../src/ui";
import * as Kit from "../src/components";
import { json, validateJson, cloneJson } from "../src/protocol";
test("all tagged public controls and new compositional controls export native semantic trees", async () => {
  const { root } = recorder();
  await root.render(
    <div>
      <UI.BackTitle title="Back" onBack={() => {}} />
      <UI.Disclosure label="Layer" open>
        body
      </UI.Disclosure>
      <UI.Row label="Value">
        <UI.NumField value={1} binding="n" />
      </UI.Row>
      <UI.Section title="Group" />
      <UI.ColorField value="#abcdef" binding="c" />
      <UI.FillField value={{ type: "none" }} binding="f" />
      <UI.FontField value="System" binding="font" options={["System"]} />
      <UI.PointField value={[1, 2]} binding="p" xBinding="x" yBinding="y" />
      <UI.RampField
        value={[{ id: "a", color: "#000", position: 0 }]}
        binding="r"
      />
      <UI.Segmented
        options={[{ id: "a", label: "A" }]}
        value="a"
        onChange={() => {}}
      />
      <UI.SelectField
        value={null}
        binding="s"
        options={[{ v: null, label: "None" }]}
      />
      <UI.SliderField value={30} binding="angle" angle />
      <UI.TextField value="text" binding="t" />
      <UI.ToggleField value={false} binding="toggle" />
      <UI.FieldMenu
        anchor={1}
        open
        items={[{ id: "a", label: "A", onSelect: () => {} }]}
      />
      <UI.ToolbarItem label="Run" />
      <UI.Glass surface="Toolbar" />
    </div>,
  );
  const kinds = [...root.host.nodes.values()]
    .map((n) => n.props.control)
    .filter(Boolean);
  for (const kind of [
    "back-title",
    "disclosure",
    "row",
    "section",
    "number",
    "color",
    "fill",
    "font",
    "point",
    "ramp",
    "select",
    "angle",
    "text",
    "toggle",
    "field-menu",
    "menu",
    "toolbar-item",
  ])
    expect(kinds).toContain(kind);
  // Segmented uses the compositional kit's group and individual radio buttons.
  const component = (name: string) =>
    [...root.host.nodes.values()].find(
      (n) => n.props["data-pm-component"] === name,
    )?.props;
  expect(component("segmented-control")?.role).toBe("radiogroup");
  expect(component("segment")).toMatchObject({
    role: "radio",
    label: "A",
    "aria-checked": true,
  });
});
test("changing a Glass material keeps its mounted children", async () => {
  const { root } = recorder();
  const render = (material: "liquidGlass" | "flat") =>
    root.render(
      <UI.Glass surface="Toolbar" material={material}>
        <UI.ToolbarItem label="Review" />
      </UI.Glass>,
    );
  await render("liquidGlass");
  const group = root.host.root.firstChild!;
  expect(group.props.material).toBe("liquidGlass");
  const child = group.firstChild!;
  expect(child.props.label).toBe("Review");
  await render("flat");
  expect(root.host.root.firstChild!.props.material).toBe("flat");
  expect(root.host.root.firstChild!.firstChild!.id).toBe(child.id);
});
test("menu navigation skips disabled entries and activates typed callback", async () => {
  const { root } = recorder();
  const selected: string[] = [];
  await root.render(
    <UI.Menu
      items={[
        { id: "a", label: "A", onSelect: () => selected.push("a") },
        {
          id: "b",
          label: "B",
          disabled: true,
          onSelect: () => selected.push("b"),
        },
        { id: "c", label: "C", onSelect: () => selected.push("c") },
      ]}
    />,
  );
  const menu = root.host.root.firstChild!;
  const event = (key: string) =>
    root.dispatch(
      {
        revision: root.inspect().revision,
        target: menu.id,
        preventDefault: true,
        deliveries: [{ id: menu.id, capture: false }],
      },
      "keydown",
      { key },
    );
  await event("ArrowDown");
  await event("Enter");
  expect(selected).toEqual(["c"]);
});
test("numeric parser retains tagged arithmetic intent and rejects code/nonfinite input", () => {
  expect(UI.parseArithmetic("(2+3)*4")).toBe(20);
  expect(UI.parseArithmetic("-2")).toBe(-2);
  for (const value of ["alert(1)", "1/0", "1e309", "1;2", ""])
    expect(Number.isNaN(UI.parseArithmetic(value))).toBe(true);
});
test("JSON serializer rejects nonfinite, cyclic data, accessors and class instances", () => {
  let touched = false;
  const input = {
    get value() {
      touched = true;
      return 1;
    },
  };
  expect(() => json(input)).toThrow("accessors");
  expect(touched).toBe(false);
  const cycle: { self?: unknown } = {};
  cycle.self = cycle;
  for (const value of [NaN, Infinity, cycle, new Date(), 1n])
    expect(() => json(value)).toThrow();
});
test("sparse arrays are accepted and keep their holes", () => {
  // eslint-disable-next-line no-sparse-arrays
  const sparse = [1, , 3];
  expect(() => validateJson(sparse)).not.toThrow();
  expect(() => validateJson({ rows: sparse })).not.toThrow();
  const copy = json({ rows: sparse }) as { rows: unknown[] };
  expect(copy.rows.length).toBe(3);
  expect(1 in copy.rows).toBe(false);
  expect(copy.rows[2]).toBe(3);
  const cloned = cloneJson(copy as never) as { rows: unknown[] };
  expect(1 in cloned.rows).toBe(false);
  expect(JSON.stringify(cloned)).toBe('{"rows":[1,null,3]}');
});
test("a literal __proto__ key stays data through json and cloneJson", () => {
  const input = JSON.parse('{"meta":{"__proto__":{"polluted":true},"a":1}}');
  const copy = json(input) as Record<string, Record<string, unknown>>;
  expect(Object.keys(copy.meta)).toEqual(["__proto__", "a"]);
  const cloned = cloneJson(copy as never) as Record<
    string,
    Record<string, unknown>
  >;
  expect(Object.keys(cloned.meta)).toEqual(["__proto__", "a"]);
  expect(Object.getPrototypeOf(cloned.meta)).toBe(Object.prototype);
  expect(
    Object.getOwnPropertyDescriptor(cloned.meta, "__proto__")?.value,
  ).toEqual({
    polluted: true,
  });
  expect(({} as Record<string, unknown>).polluted).toBeUndefined();
});
test("inspected metadata keeps sparse arrays and literal __proto__ keys", async () => {
  const { root } = recorder();
  const metadata = JSON.parse('{"__proto__":{"x":1},"rows":[1]}');
  metadata.rows[2] = 3;
  await root.render(<div metadata={metadata} />);
  const node = root.inspect().acceptedNodes.find((n) => "metadata" in n.props)!;
  const meta = node.props.metadata as Record<string, unknown>;
  expect(Object.keys(meta)).toEqual(["__proto__", "rows"]);
  expect(Object.getOwnPropertyDescriptor(meta, "__proto__")?.value).toEqual({
    x: 1,
  });
  expect(1 in (meta.rows as unknown[])).toBe(false);
});
test("a field takes the label of either kind of row", async () => {
  const { root } = recorder();
  await root.render(
    <div>
      <UI.Row label="Public">
        <Kit.NumberField id="kit" value={1} binding="k" />
      </UI.Row>
      <Kit.InspectorRow label="Kit">
        <UI.NumField id="public" value={1} binding="p" />
      </Kit.InspectorRow>
    </div>,
  );
  const nodes = [...root.host.nodes.values()];
  for (const field of ["kit", "public"]) {
    const labelledBy = nodes.find((n) => n.props.id === field)!.props
      .labelledBy;
    expect(nodes.find((n) => n.props.id === labelledBy)?.type).toBe("text");
  }
});
test("a section opens with a quiet heading, its action trailing on the heading's row", async () => {
  const { root } = recorder();
  await root.render(
    <UI.Section title="Network" action={<button label="Check">Check</button>}>
      <text>Body</text>
    </UI.Section>,
  );
  const nodes = [...root.host.nodes.values()];
  const heading = nodes.find((n) => n.props.role === "heading");
  expect(heading?.props.style).toMatchObject({
    color: { token: "colors.secondary" },
    fontSize: { token: "typography.label" },
  });
  const section = nodes.find((n) => n.props.control === "section");
  expect(section?.props.style).toMatchObject({ flexDirection: "column" });
});
