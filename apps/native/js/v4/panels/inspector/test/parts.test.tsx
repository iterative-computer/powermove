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
    { id: "3d.part", title: "Part", collapsed: false, rows, parts },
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

test("the selected part shows its name, its reset and its transform", async () => {
  const parts: PartsSectionData = {
    layer: "parts-actions",
    active: "0_0",
    activeName: "Body",
    activeEdited: true,
    items: [
      part("0_0", { label: "Body", parent: "0", depth: 1, edited: true }),
    ],
  };
  const f = fixture(state(parts, transforms)),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
    const { lines } = read(p.commits);
    const shown = lines.slice(lines.indexOf('DisclosureTriangle "Part" open'));
    const line = (label: string, ...values: string[]) => [
      `Button "Keyframe, ${label}" = "not animated"`,
      `"${label}"`,
      ...values,
    ];
    const axes = (label: string, unit = "") =>
      line(
        label,
        ...["X", "Y", "Z"].map(
          (axis) => `NumberInput "${label} ${axis}" = "0${unit}"`,
        ),
      );
    // The tree and its search are the Outliner's.
    expect(shown).toEqual([
      'DisclosureTriangle "Part" open',
      '"Body"',
      'Button "Reset Body" (Put Body back where the model file has it)',
      '"Reset"',
      'Button "Hide Body" off',
      'Button "Select Whole Model"',
      ...axes("Position"),
      ...axes("Rotation", " degrees"),
      ...line("Scale", 'NumberInput "Scale" = "100 percent"'),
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
    const asks = async (id: string, row: string, value: unknown) => {
      await p.drive(id, "click");
      expect(f.model.intents.at(-1)).toEqual({
        type: "set-value",
        row,
        value,
      } as never);
    };
    await asks("parts:visible:0_0", "3d.part.0_0.visible", false);
    await asks("parts:reset", "3d.part.0_0.reset", null);
    await asks("parts:whole", "3d.part.select", null);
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

test("a part's own name and group are edited apart from its source key", async () => {
  const parts: PartsSectionData = {
    layer: "grouped",
    active: "0",
    activeName: "Lens0",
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
    ],
  };
  const f = fixture(state(parts)),
    p = new Probe();
  await f.session.start();
  try {
    await p.render(<InspectorPanel session={f.session} />);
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
