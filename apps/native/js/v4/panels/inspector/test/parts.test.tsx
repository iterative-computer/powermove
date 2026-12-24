import { expect, test } from "bun:test";
import type { ModelPartItem, PartsSectionData, Row } from "../contracts";
import { InspectorPanel } from "../view";
import { binding, fixture, snapshot } from "./fixture";
import { Probe } from "./probe";
import { read } from "../../../test/reader";

function part(v: string, props: Partial<ModelPartItem> = {}): ModelPartItem {
  return {
    v,
    label: v,
    parent: null,
    depth: 0,
    children: 0,
    visible: true,
    edited: false,
    ...props,
  };
}
function state(parts: PartsSectionData, rows: Row[] = []) {
  const value = snapshot();
  if (value.target.kind !== "layers")
    throw new Error("Expected selected layer");
  value.target.first = {
    ...value.target.first,
    id: parts.layer,
    type: "3d",
    typeLabel: "3D",
    studio: true,
  };
  value.sections = [
    { id: "3d.part", title: "Parts", collapsed: false, rows, parts },
  ];
  return value;
}
const partAxes: [string, string, string[], string, number][] = [
  ["position", "Position", ["x", "y", "z"], "", 0.01],
  ["rotation", "Rotation", ["rx", "ry", "rz"], "°", 1],
  ["scale", "Scale", ["scale"], "%", 1],
];
const transforms: Row[] = partAxes.map(([id, label, fields, unit, step]) => ({
  id: `3d.part.0_0.${id}`,
  label,
  animation: "static",
  control: {
    kind: "number",
    axes: fields.map((field, index) => ({
      axis: fields.length > 1 ? ["X", "Y", "Z"][index] : undefined,
      binding: binding(`3d.part.0_0.${field}`),
      value: id === "scale" ? 100 : 0,
      unit,
      step,
      precision: 2,
    })),
  },
}));

test("Parts tree renders grouped controls, selects and edits through the inspector", async () => {
  const parts: PartsSectionData = {
    layer: "parts-actions",
    active: null,
    activeName: null,
    activeEdited: false,
    items: [
      part("0", { label: "Wrapper", children: 1 }),
      part("0_0", {
        label: "Body",
        parent: "0",
        depth: 1,
        edited: true,
        visible: false,
      }),
    ],
  };
  const f = fixture(state(parts)),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const partsOf = () => {
      const { lines } = read(p.commits);
      return lines.slice(lines.indexOf('DisclosureTriangle "Parts" open'));
    };
    expect(partsOf()).toEqual([
      'DisclosureTriangle "Parts" open',
      'TextInput "Find a part or material" = ""',
      'Button "Show original hierarchy" off',
      'GenericContainer "Model parts"',
      'TreeItem "Whole Model" selected',
      '"Whole Model"',
      'TreeItem "Wrapper" open',
      'Button "Collapse Wrapper"',
      '"Wrapper"',
      'Button "Hide Wrapper" off',
      'TreeItem "Body" = "Changed"',
      'Button "Show Body" on',
      '"Double-click the model in the viewer to pick a part, then drag it with the handles."',
    ]);

    await p.drive("parts:expand:0", "click");
    expect(() => p.node("parts:item:0_0")).toThrow();
    expect(f.model.intents).toEqual([]);
    await p.drive("parts:expand:0", "keydown", { key: "Enter" });
    expect(p.node("parts:item:0_0").props.value).toBe("Changed");
    expect(p.node("parts:visible:0_0").props["aria-pressed"]).toBe(true);
    await p.drive("parts:visible:0_0", "click");
    expect(f.model.intents).toEqual([
      { type: "set-value", row: "3d.part.0_0.visible", value: true },
    ]);
    await p.drive("parts:item:0_0", "keydown", { key: " " });
    expect(f.model.intents.at(-1)).toEqual({
      type: "set-value",
      row: "3d.part.select",
      value: "0_0",
    });

    parts.active = "0_0";
    parts.activeName = "Body";
    parts.activeEdited = true;
    parts.items[1].visible = true;
    f.model.value = state(parts, transforms);
    await f.publish();
    await f.session.settled();
    await p.flush();
    const axes = (name: string, unit = "") => [
      `"${name}"`,
      ...["X", "Y", "Z"].flatMap((a) => [
        `Group "${name}" (${name} ${a})`,
        `NumberInput "${name} ${a}" = "0${unit}"`,
        `Button "Keyframe, ${name}" = "not animated"`,
      ]),
    ];
    expect(partsOf().slice(8)).toEqual([
      '"Wrapper"',
      'Button "Hide Wrapper" off',
      'TreeItem "Body" = "Changed" selected',
      'Button "Hide Body" off',
      '"Body"',
      'Button "Reset Body" (Put Body back where the model file has it)',
      '"Reset"',
      ...axes("Position"),
      ...axes("Rotation", " degrees"),
      'NumberInput "Scale" = "100 percent"',
      'Button "Keyframe, Scale" = "not animated"',
    ]);
    for (const row of transforms) {
      if (row.control.kind !== "number")
        throw new Error("Expected number axes");
      for (const [index, axis] of row.control.axes.entries())
        expect(
          p.node(`value:${row.id}:${axis.axis ?? index}`).props.binding,
        ).toBe(axis.binding.handle);
      await p.drive(`key:${row.id}`, "click");
      expect(f.model.intents.at(-1)).toEqual({
        type: "key",
        row: row.id,
        removeAnimation: false,
      });
    }
    await p.drive("parts:reset", "click");
    expect(f.model.intents.at(-1)).toEqual({
      type: "set-value",
      row: "3d.part.0_0.reset",
      value: null,
    });
    await p.drive("parts:whole", "click");
    expect(f.model.intents.at(-1)).toEqual({
      type: "set-value",
      row: "3d.part.select",
      value: null,
    });
    expect(
      await f.session.dispatch({
        type: "set-value",
        row: "3d.part.unknown.visible",
        value: false,
      }),
    ).toBe(false);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
    expect(f.errors).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("Parts tree auto-expands small roots, only children and the path to an active part", async () => {
  const parts: PartsSectionData = {
    layer: "parts-auto-open",
    active: null,
    activeName: null,
    activeEdited: false,
    items: [
      part("0", { children: 2 }),
      part("0_0", { parent: "0", depth: 1, children: 1 }),
      part("0_0_0", { parent: "0_0", depth: 2 }),
      part("0_1", { parent: "0", depth: 1 }),
      part("1", { children: 1 }),
      part("1_0", { parent: "1", depth: 1, children: 1 }),
      part("1_0_0", { parent: "1_0", depth: 2 }),
    ],
  };
  const f = fixture(state(parts)),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.node("parts:item:0_0").props["aria-expanded"]).toBe(false);
    expect(p.node("parts:item:1_0").props["aria-expanded"]).toBe(true);
    expect(p.node("parts:item:1_0_0")).toBeDefined();
    expect(() => p.node("parts:item:0_0_0")).toThrow();

    parts.items.push(
      ...Array.from({ length: 24 }, (_, index) => part(String(index + 2))),
    );
    parts.active = "0_0_0";
    parts.activeName = "0_0_0";
    f.model.value = state(parts);
    await f.publish();
    await f.session.settled();
    await p.flush();
    expect(p.node("parts:item:0_0_0").props["aria-selected"]).toBe(true);
    expect(() => p.node("parts:item:1_0")).toThrow();
    await p.drive("parts:expand:0", "click");
    expect(() => p.node("parts:item:0_0_0")).toThrow();

    await p.render(<InspectorPanel session={f.session} key="remount" />);
    expect(() => p.node("parts:item:0_0_0")).toThrow();
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("organized parts keep source keys, search materials, and separate presentation edits", async () => {
  const parts: PartsSectionData = {
    layer: "grouped",
    active: null,
    activeName: null,
    activeEdited: false,
    editableLabels: true,
    items: [
      part("0", {
        label: "Lens0",
        raw: "CAD_Lens0",
        alias: "Lens 0",
        group: "Camera",
        material: "Glass",
      }),
      part("1", {
        label: "Lens1",
        alias: "Lens 1",
        group: "Camera",
        material: "Glass",
      }),
      part("2", { label: "Body", group: "Frame" }),
    ],
  };
  const f = fixture(state(parts)),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
    expect(() => p.node("parts:item:0")).toThrow();
    await p.drive("parts:folder:group:Camera", "click");
    expect(p.node("parts:item:0").props.label).toBe("Lens 0");
    expect(f.model.intents).toEqual([]);
    await p.drive("parts:item:0", "click");
    expect(f.model.intents.at(-1)).toEqual({
      type: "set-value",
      row: "3d.part.select",
      value: "0",
    });
    parts.active = "0";
    parts.activeName = "Lens0";
    f.model.value = state(parts);
    await f.publish();
    await f.session.settled();
    await p.flush();
    await p.drive("parts:search", "input", { value: "glass" });
    expect(() => p.node("parts:folder:group:Frame")).toThrow();
    expect(p.node("parts:item:1")).toBeDefined();
    await p.drive("parts:search", "input", { value: "CAD_Lens0" });
    expect(() => p.node("parts:item:1")).toThrow();
    await p.drive("parts:original", "click");
    expect(p.node("parts:item:0").props.label).toBe("CAD_Lens0");
    await p.drive("parts:original", "click");
    await p.drive("parts:edit", "click");
    await p.drive("parts:group", "change", { value: "Optics" });
    expect(f.model.intents.at(-1)).toEqual({
      type: "set-value",
      row: "3d.organize.0.group",
      value: "Optics",
    });
    expect(
      await f.session.dispatch({
        type: "set-value",
        row: "3d.organize.1.group",
        value: "Wrong",
      }),
    ).toBe(false);
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});

test("large groups render a window and still search every original name", async () => {
  const parts: PartsSectionData = {
    layer: "large-parts",
    active: null,
    activeName: null,
    activeEdited: false,
    fields: { "parts.search": "builtin:inspector:1:parts.search" },
    items: Array.from({ length: 3000 }, (_, i) =>
      part(String(i), {
        raw: `Screw_${i}`,
        alias: `Screw ${i}`,
        group: "Hardware",
        swatch: "#8792AF",
      }),
    ),
  };
  const f = fixture(state(parts)),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    await p.drive("parts:folder:group:Hardware", "click");
    expect(p.node("parts:scroll").props.count).toBe(3002);
    expect(p.node("parts:search").props.binding).toBe(
      parts.fields!["parts.search"],
    );
    expect(() => p.node("parts:item:2500")).toThrow();
    await p.drive("parts:scroll", "rangechange", { range: [2500, 2510] });
    expect(p.node("parts:item:2500").props.label).toBe("Screw 2500");
    expect(() => p.node("parts:item:0")).toThrow();
    await p.drive("parts:search", "input", { value: "Screw_2999" });
    expect(p.node("parts:scroll").props.count).toBe(3);
    expect(p.node("parts:item:2999").props.label).toBe("Screw 2999");
    expect(p.result.diagnostics).toEqual([]);
    expect(p.result.wireDiagnostics).toEqual([]);
  } finally {
    await p.dispose();
    await f.session.dispose();
  }
});
