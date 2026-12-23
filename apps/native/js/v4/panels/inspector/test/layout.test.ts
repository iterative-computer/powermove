import { expect, test } from "bun:test";
import { arrange, prefixOf } from "../layout";
import { numberRow } from "./fixture";

const rows = (...ids: string[]) => ids.map((id) => numberRow(id, id));
const drawn = (...ids: string[]) =>
  arrange(rows(...ids)).map((line) =>
    "row" in line ? line.row.id : line.cells.map((cell) => cell.id),
  );

test("values that read by their mark share a line; the rest keep their label", () => {
  expect(
    drawn("position", "scale", "rotation", "opacity", "skew", "anchor"),
  ).toEqual([
    ["position", "rotation"],
    ["scale", "opacity"],
    ["anchor", "skew"],
  ]);
  expect(drawn("trim", "position")).toEqual(["trim", ["position"]]);
  // Without the value that leads its line, one stands with its label.
  expect(drawn("rotation")).toEqual(["rotation"]);
});

test("every mask is laid out alike, whatever its id", () => {
  expect(drawn("m.a.b.x", "m.a.b.y", "m.a.b.opacity")).toEqual([
    ["m.a.b.x", "m.a.b.y"],
    "m.a.b.opacity",
  ]);
});

test("a mark stands on the first axis; scale names its own", () => {
  const [scale, anchor] = rows("scale", "anchor");
  for (const { control } of [scale, anchor]) {
    if (control.kind !== "number") throw new Error("expected a number");
    const [value] = control.axes;
    control.axes = ["X", "Y"].map((axis) => ({ ...value, axis }));
  }
  expect([0, 1].map((i) => prefixOf(scale, i))).toEqual([
    { text: "W" },
    { text: "H" },
  ]);
  expect([0, 1].map((i) => prefixOf(anchor, i))).toEqual([
    { symbol: "scope" },
    { text: "" },
  ]);
  expect(prefixOf(rows("trim")[0], 0)).toBeUndefined();
});
