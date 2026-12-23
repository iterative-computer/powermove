import type { Row } from "./contracts";

/** What stands in a value's leading square: an axis letter or a glyph. */
export type Prefix = { text: string } | { symbol: string };

/** Properties that read by their mark alone, side by side with no label
 * column. A group shows as a line of cells while its first row is there;
 * the second takes a line of its own when the panel is too narrow. */
const groups: readonly (readonly string[])[] = [
  ["content.text"],
  ["content.font"],
  ["content.weight", "content.size"],
  ["content.leading", "content.tracking"],
  ["content.align", "content.color"],
  ["content.w", "content.h"],
  ["content.radius", "content.smoothing"],
  ["content.radiusTL", "content.radiusTR"],
  ["content.radiusBL", "content.radiusBR"],
  ["position", "rotation"],
  ["scale", "opacity"],
  ["orientation"],
  ["rotation3d"],
  ["anchor", "skew"],
  ["mask.x", "mask.y"],
  ["mask.w", "mask.h"],
  ["mask.rotation", "mask.feather"],
  ["width", "height"],
];
const marks: Record<string, Prefix> = {
  "content.size": { symbol: "textformat.size" },
  "content.leading": { symbol: "text.leading" },
  "content.tracking": { symbol: "text.tracking" },
  "content.w": { text: "W" },
  "content.h": { text: "H" },
  "content.radius": { symbol: "corner.top.left" },
  "content.smoothing": { symbol: "app" },
  "content.radiusTL": { symbol: "corner.top.left" },
  "content.radiusTR": { symbol: "corner.top.right" },
  "content.radiusBL": { symbol: "corner.bottom.left" },
  "content.radiusBR": { symbol: "corner.bottom.right" },
  rotation: { symbol: "angle" },
  rotation3d: { symbol: "angle" },
  orientation: { symbol: "cube" },
  opacity: { symbol: "circle.lefthalf.filled" },
  anchor: { symbol: "scope" },
  skew: { symbol: "skew" },
  "mask.x": { text: "X" },
  "mask.y": { text: "Y" },
  "mask.w": { text: "W" },
  "mask.h": { text: "H" },
  "mask.rotation": { symbol: "angle" },
  "mask.feather": { symbol: "circle.dashed" },
  width: { text: "W" },
  height: { text: "H" },
};
/** A mask's rows are `m.<mask>.<field>`: every mask is laid out alike. */
const role = (id: string) => id.replace(/^m\..+\.([^.]+)$/, "mask.$1");

export function axesOf(row: Row) {
  return "axes" in row.control ? row.control.axes : [];
}
/** What marks axis `index` of `row` when it stands without its label. */
export function prefixOf(row: Row, index: number): Prefix | undefined {
  const mark = marks[role(row.id)];
  // Its other axes keep the square clear, so values stand in columns.
  if (mark) return index === 0 ? mark : { text: "" };
  if (row.id === "scale")
    return { text: axesOf(row).length === 2 ? "WH"[index] : "XYZ"[index] };
  const axis = axesOf(row)[index]?.axis;
  return axis ? { text: axis } : undefined;
}
/** The rows in the order they are drawn: one alone keeps its label column,
 * a line of several (or of one that needs no label) is cells. */
export function arrange(rows: Row[]): ({ row: Row } | { cells: Row[] })[] {
  const byRole = new Map(rows.map((row) => [role(row.id), row]));
  const placed = new Set<Row>();
  const out: ({ row: Row } | { cells: Row[] })[] = [];
  for (const row of rows) {
    if (placed.has(row)) continue;
    const group = groups.find(
      (ids) => ids.includes(role(row.id)) && byRole.has(ids[0]),
    );
    if (!group) {
      out.push({ row });
      continue;
    }
    const cells = group.flatMap((id) => byRole.get(id) ?? []);
    out.push({ cells });
    cells.forEach((cell) => placed.add(cell));
  }
  return out;
}
