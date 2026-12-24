import { expect, test } from "bun:test";
import type { Row, Section } from "../contracts";
import { arrange, compose, type Line, type Part, prefixOf } from "../layout";
import { binding, numberRow } from "./fixture";

const rows = (...ids: string[]) => ids.map((id) => numberRow(id, id));
/** A value with these axes. */
const axes = (id: string, ...names: string[]): Row => {
  const row = numberRow(id, id);
  if (row.control.kind !== "number") throw new Error("expected a number");
  const [value] = row.control.axes;
  row.control.axes = names.map((axis) => ({ ...value, axis }));
  return row;
};
const toggle = (id: string, label: string, value = false): Row => ({
  id,
  label,
  control: { kind: "toggle", value, binding: binding(id) },
});
/** What stands where: "position.1", "|link" beside its name, "=name" beside
 * its label. */
const read = (lines: Line[]) =>
  lines.map((line) =>
    "labelled" in line
      ? `=${line.labelled.id}`
      : [
          ...line.slots.map((slot) =>
            "row" in slot
              ? `${slot.row.id}${slot.axis ? `.${slot.axis}` : ""}`
              : "align" in slot
                ? `align.${slot.align}`
                : Object.keys(slot)[0],
          ),
          ...(line.action ? [`|${Object.keys(line.action)[0]}`] : []),
        ],
  );
const names = (lines: Line[]) =>
  lines.flatMap((line) => ("name" in line && line.name ? [line.name] : []));
const tools = (part: Part) =>
  (part.tools ?? []).flatMap((tool) => Object.keys(tool));
const find = (parts: Part[], title: string) =>
  parts.find((part) => part.title === title)!;
const section = (id: string, title: string, rows: Row[]): Section => ({
  id,
  title,
  collapsed: false,
  rows,
});
const titles = (parts: Part[]) => parts.map(({ title }) => title);

const transform = section("transform", "Transform", [
  axes("position", "X", "Y"),
  { ...axes("scale", "X", "Y"), linked: true },
  ...rows("rotation", "skew", "opacity"),
  axes("anchor", "X", "Y"),
]);

test("a layer's place and its size say what they are by their marks", () => {
  const [place, size] = compose([transform], "text", 1);
  expect(place.title).toBe("Position");
  expect(read(place.lines)).toEqual([
    ["align.x", "align.y"],
    ["position", "position.1", "rotation"],
    ["anchor", "anchor.1", "flips"],
  ]);
  expect(size.title).toBe("Layout");
  expect(read(size.lines)).toEqual([["scale", "scale.1", "skew"]]);
  expect(tools(size)).toEqual(["link"]);
  expect(names([...place.lines, ...size.lines])).toEqual([]);
});

test("three layers can be spread out, and what is in no frame lines up with nothing", () => {
  const first = (count: number) =>
    read(compose([transform], "text", count)[0].lines)[0];
  expect(first(3)).toEqual(["align.x", "align.y", "distribute"]);
  expect(first(0)).toEqual(["position", "position.1", "rotation"]);
});

test("a value whose marks another has too keeps its name", () => {
  const lines = compose([
    section("transform", "Transform", [
      axes("position", "X", "Y", "Z"),
      axes("target", "X", "Y", "Z"),
      axes("rotation3d", "X", "Y", "Z"),
      axes("orientation", "X", "Y", "Z"),
    ]),
  ]).flatMap(({ lines }) => lines);
  expect(names(lines)).toEqual(["target", "orientation"]);
  expect(names(arrange(transform.rows))).toEqual(["Scale"]);
});

test("a line holds three values at most, and none is lost or drawn twice", () => {
  const given = [
    axes("position", "X", "Y", "Z"),
    axes("scale", "X", "Y", "Z"),
    axes("rotation3d", "X", "Y", "Z"),
    axes("orientation", "X", "Y", "Z"),
    axes("anchor", "X", "Y", "Z"),
    ...rows("rotation", "skew", "perspective", "made.up"),
    toggle("a", "On"),
    toggle("b", "A long name for a switch"),
  ];
  for (const lines of [
    arrange(given),
    compose([section("transform", "Transform", given)]).flatMap(
      ({ lines }) => lines,
    ),
  ]) {
    for (const line of lines)
      if ("slots" in line) expect(line.slots.length).toBeLessThanOrEqual(3);
    const drawn = lines.flatMap((line) =>
      "labelled" in line
        ? [line.labelled.id]
        : line.slots.flatMap((slot) =>
            "row" in slot ? [`${slot.row.id}.${slot.axis ?? 0}`] : [],
          ),
    );
    expect(new Set(drawn).size).toBe(drawn.length);
    for (const { id } of given)
      expect(drawn.some((name) => name.startsWith(id))).toBe(true);
  }
});

test("a value the grid has no place for keeps its name", () => {
  expect(read(arrange(rows("trim")))).toEqual(["=trim"]);
});

test("every mask is laid out alike, whatever its id", () => {
  const mask = (id: string) =>
    read(
      arrange(
        ["x", "y", "rotation", "w", "h", "feather"].map((field) =>
          numberRow(`m.${id}.${field}`, field),
        ),
      ),
    );
  expect(mask("a.b")).toEqual([
    ["m.a.b.x", "m.a.b.y", "m.a.b.rotation"],
    ["m.a.b.w", "m.a.b.h", "m.a.b.feather"],
  ]);
  expect(mask("c").flat()).toEqual(
    mask("a.b")
      .flat()
      .map((id) => id.replace("a.b", "c")),
  );
});

test("each axis says what it is by its mark", () => {
  const scale = axes("scale", "X", "Y");
  const anchor = axes("anchor", "X", "Y");
  expect([0, 1].map((i) => prefixOf(scale, i))).toEqual([
    { symbol: "scale.horizontal" },
    { symbol: "scale.vertical" },
  ]);
  expect([0, 1].map((i) => prefixOf(anchor, i))).toEqual([
    { symbol: "scope" },
    { symbol: "scope" },
  ]);
  expect(prefixOf(rows("trim")[0], 0)).toBeUndefined();
});

test("sections say what they do to the picture, in one order", () => {
  const parts = compose(
    [
      section("transform", "Transform", [
        axes("position", "X", "Y"),
        ...rows("opacity"),
      ]),
      section("content", "Content", [
        ...rows("content.w", "content.h", "content.radius", "content.stroke"),
        {
          id: "content.color",
          label: "Fill",
          control: {
            kind: "colour",
            value: "#FFFFFF",
            binding: binding("fill"),
          },
        },
      ]),
      section("layer", "Layer", [
        toggle("layer.visible", "Visible", true),
        ...rows("layer.parent"),
      ]),
    ],
    "shape",
  );
  expect(titles(parts)).toEqual([
    "Position",
    "Layout",
    "Appearance",
    "Shape",
    "Fill",
    "Stroke",
    "Layer",
  ]);
  expect(find(parts, "Appearance").eye?.id).toBe("layer.visible");
  // A shape's size and its corners stand with what they say about it.
  expect(read(find(parts, "Layout").lines)).toEqual([
    ["content.w", "content.h"],
  ]);
  expect(read(find(parts, "Appearance").lines)).toEqual([
    ["opacity"],
    ["content.radius"],
  ]);
  // Only the first part of a model's section carries it.
  const carried = parts.flatMap(({ section }) => section?.id ?? []);
  expect(new Set(carried).size).toBe(carried.length);
});

test("a stroke of no width turns on from its heading, and off again", () => {
  const stroke = (value: number) => {
    const row = numberRow("content.stroke", "Stroke");
    if (row.control.kind === "number") row.control.axes[0].value = value;
    return compose(
      [section("content", "Content", [...rows("content.w"), row])],
      "shape",
    ).find(({ title }) => title === "Stroke")!;
  };
  expect(stroke(0)).toMatchObject({ power: { on: false, set: 2 }, lines: [] });
  expect(stroke(4)).toMatchObject({ power: { on: true, set: 0 } });
  expect(read(stroke(4).lines)).toEqual([["content.stroke"]]);
});

test("a switch named as its section is the section's power", () => {
  const [extrude] = compose([
    section("extrude", "Extrude", [
      toggle("extrude.on", "Extrude"),
      ...rows("extrude.depth"),
    ]),
  ]);
  expect(extrude.power).toMatchObject({ on: false, set: true });
  expect(read(extrude.lines).flat()).not.toContain("extrude.on");
});

test("a sound has no place in the frame", () => {
  const sound = section("transform", "Transform", rows("opacity"));
  expect(titles(compose([sound], "audio"))).toEqual(["Appearance"]);
  expect(titles(compose([sound], "text"))).toEqual(["Position", "Appearance"]);
});
