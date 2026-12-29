import { flow, LONG_CHECK, MARKS, type Mark } from "../../src/components";
import type { Row, Section, SectionAction, VectorAction } from "./contracts";

/** One place on the panel's grid of two equal columns. Three on a line share
 * it in thirds. */
export type Slot = { span?: 1 | 2 } & (
  | { row: Row; axis?: number }
  /** Both ways to flip what this scales, in one well. */
  | { flips: Row }
  /** Lining up across or down, in one well of three. */
  | { align: "x" | "y" }
  | { distribute: true }
  | { action: VectorAction }
);
/** What acts on several values at once, from their heading or their name. */
export type LineAction =
  | { link: Row }
  /** One radius for the shape, or one for each corner. */
  | { corners: Row };
/** What turns a part on and off, and the value that switches it. */
export interface Power {
  row: Row;
  on: boolean;
  set: number | boolean;
}
/** A line of the grid, or a property beside its name. Marks say what a line's
 * values are; one that marks cannot tell apart from another has its name over
 * it. */
export type Line =
  | { name?: string; slots: Slot[]; action?: LineAction }
  | { labelled: Row };

/** What the panel draws as one section. The model's sections say what can be
 * edited; these say it by what it does to the picture. */
export interface Part {
  id: string;
  title: string;
  /** The model's section that carries what is not a row (masks, parts …).
   * A part cut out of another has none, and folds in the panel. */
  section?: Section;
  lines: Line[];
  actions: SectionAction[];
  /** What acts on several of its values, from its heading. */
  tools?: LineAction[];
  alignAcross?: boolean;
  /** Shows and hides what the part does, from its heading. */
  eye?: Row;
  /** Turns the part on (a plus) and off (a minus), from its heading. */
  power?: Power;
}

const xyz: Mark[] = [MARKS.x, MARKS.y, MARKS.z];
/** What marks each of the panel's values, or each of its axes: the kit's
 * marks (`MARKS`), and a few only a shape's own settings need. */
const marks: Record<string, Mark | Mark[]> = {
  position: xyz,
  scale: xyz,
  rotation: MARKS.angle,
  rotation3d: xyz,
  orientation: xyz,
  target: xyz,
  anchor: xyz,
  skew: MARKS.skew,
  perspective: MARKS.perspective,
  opacity: MARKS.opacity,
  "content.size": MARKS.textSize,
  "content.leading": MARKS.leading,
  "content.tracking": MARKS.tracking,
  "content.w": MARKS.width,
  "content.h": MARKS.height,
  "content.points": { symbol: "star" },
  "content.radius": MARKS.radius,
  "content.smoothing": { symbol: "app" },
  "content.radiusTL": MARKS.radius,
  "content.radiusTR": { symbol: "corner.top.right" },
  "content.radiusBL": { symbol: "corner.bottom.left" },
  "content.radiusBR": { symbol: "corner.bottom.right" },
  "content.stroke": MARKS.stroke,
  "content.gain": MARKS.volume,
  "content.audioGain": MARKS.volume,
  "content.fadeIn": MARKS.fadeIn,
  "content.fadeOut": MARKS.fadeOut,
  "content.speed": MARKS.speed,
  "content.trim": MARKS.trim,
  "mask.x": MARKS.x,
  "mask.y": MARKS.y,
  "mask.w": MARKS.width,
  "mask.h": MARKS.height,
  "mask.rotation": MARKS.angle,
  "mask.feather": MARKS.feather,
  width: MARKS.width,
  height: MARKS.height,
  duration: MARKS.duration,
  fps: MARKS.speed,
};
/** A mask's rows are `m.<mask>.<field>`: every mask is laid out alike. */
const role = (id: string) => id.replace(/^m\..+\.([^.]+)$/, "mask.$1");

export function axesOf(row: Row) {
  return "axes" in row.control ? row.control.axes : [];
}
/** What marks axis `index` of `row` where it stands without its name. */
export function prefixOf(row: Row, index = 0): Mark | undefined {
  const mark = marks[role(row.id)];
  if (!mark) {
    const axis = axesOf(row)[index]?.axis;
    return axis ? { text: axis } : undefined;
  }
  return Array.isArray(mark) ? mark[index] : mark;
}

/** Takes rows out of a section by name, so each is drawn once. */
class Rows {
  private left: Row[];
  constructor(rows: Row[]) {
    this.left = rows.filter((row) => !row.hidden);
  }
  take(id: string) {
    const at = this.left.findIndex((row) => role(row.id) === id);
    return at < 0 ? undefined : this.left.splice(at, 1)[0];
  }
  has(id: string) {
    return this.left.some((row) => role(row.id) === id);
  }
  /** Where the values of these go, an axis to a place. */
  slots(...ids: string[]): Slot[] {
    return ids.flatMap((id) => {
      const row = this.take(id);
      if (!row) return [];
      const axes = axesOf(row);
      return axes.length > 1
        ? axes.map((_, axis) => ({ row, axis }))
        : [{ row }];
    });
  }
  /** A value whose marks another on the panel has too, under its name. */
  named(id: string): Line[] {
    const name = this.left.find((row) => role(row.id) === id)?.label;
    const slots = this.slots(id);
    return slots.length ? [{ name, slots }] : [];
  }
  /** One value from edge to edge. */
  wide(id: string): Slot[] {
    return this.slots(id).map((slot) => ({ ...slot, span: 2 }));
  }
  /** What has no place of its own: named lines, and switches two up. */
  rest(): Line[] {
    // A switch's name follows its box, so a long one takes the line.
    const long = (row: Row) => row.label.length > LONG_CHECK;
    return flow(this.left.splice(0), (row) =>
      row.control.kind !== "toggle" || long(row) ? "wide" : "check",
    ).map((line): Line => {
      const [row] = line;
      if (row.control.kind !== "toggle") return { labelled: row };
      return {
        slots: line.map((row) => ({
          row,
          ...(long(row) ? { span: 2 as const } : {}),
        })),
      };
    });
  }
}
const lines = (...all: Slot[][]): Line[] =>
  all.filter((slots) => slots.length > 0).map((slots) => ({ slots }));

/** Where a layer is, and which way it faces. */
function placed(rows: Rows, scale?: Row): Line[] {
  const position = rows.slots("position");
  const rotation = rows.slots("rotation");
  const anchor = rows.slots("anchor");
  // A flip is a turn to whoever asks for one, so it stands by Rotation.
  const flips: Slot[] = scale && rotation.length ? [{ flips: scale }] : [];
  if (position.length === 2 && rotation.length === 1)
    position.push(...rotation.splice(0));
  const beside = rotation.length === 1 ? rotation : anchor;
  if (beside.length < 3) beside.push(...flips.splice(0));
  return [
    ...lines(position),
    ...rows.named("target"),
    ...lines(rows.slots("rotation3d"), rotation),
    ...rows.named("orientation"),
    ...lines(anchor, flips),
  ];
}
/** How large it is drawn, and which way round when no turn says that. */
function sized(rows: Rows, scale?: Row, flips?: boolean): Line[] {
  const size: Slot[] = scale
    ? axesOf(scale).map((_, axis) => ({ row: scale, axis }))
    : [];
  const shape: Slot[] = rows.slots("skew", "perspective");
  if (scale && flips) shape.push({ flips: scale });
  if (size.length === 2 && shape.length === 1) size.push(...shape.splice(0));
  return lines(size, shape);
}
const linked = (scale?: Row): LineAction[] =>
  scale?.linked === undefined ? [] : [{ link: scale }];
/** Any section's rows on the grid, by the names its rows go by. */
export function arrange(from: Row[]): Line[] {
  const rows = new Rows(from);
  const point = rows.slots("vector-point.position");
  const scale = rows.take("scale");
  const turns = rows.has("rotation");
  const [size, ...shape] = sized(rows, scale, !turns);
  const [link] = linked(scale);
  return [
    ...lines(point),
    ...placed(rows, scale),
    // With no heading of its own, a scale's link hangs on its name.
    ...(size && link && "slots" in size
      ? [{ ...size, name: "Scale", action: link }]
      : size
        ? [size]
        : []),
    ...shape,
    ...lines(
      rows.slots("mask.x", "mask.y", "mask.rotation"),
      rows.slots("mask.w", "mask.h", "mask.feather"),
      rows.slots("width", "height"),
      rows.slots("duration", "fps"),
    ),
    ...rows.rest(),
  ];
}

const named: Record<string, string> = {
  text: "Text",
  shape: "Shape",
  image: "Image",
  video: "Video",
  precomp: "Pre-comp",
  audio: "Audio",
};
const part = (
  id: string,
  title: string,
  drawn: Line[],
  extra?: Partial<Part>,
): Part => ({ id, title, lines: drawn, actions: [], ...extra });
const numeric = (row?: Row) =>
  axesOf(row ?? ({ control: {} } as Row))[0]?.value;
const still = (row: Row) =>
  (row.animation ?? "static") === "static" && !row.expression;

/** A layer's own content, by what each value does: its text or shape, the
 * fill, the stroke, the sound. Its size and its corners are drawn with the
 * layer's own (`size`, `corners`). */
function content(section: Section, type: string, merged: Section[]) {
  const rows = new Rows(section.rows);
  const parts: Part[] = [];
  const typeface = merged.find(({ id }) => id === "type");
  const path = merged.find(({ id }) => id === "vector-path");
  const open = path?.vectorActions?.[0];
  const edit = open && { ...open, label: "Edit Path" };
  const size = lines(rows.slots("content.w", "content.h"));
  const fill = rows.take("content.color");
  const stroke = rows.take("content.stroke");
  const ink = rows.wide("content.strokeColor");
  const each = rows.take("content.independentCorners");
  const independent = each?.control.kind === "toggle" && each.control.value;
  const corners = independent
    ? lines(
        rows.slots("content.radiusTL", "content.radiusTR"),
        rows.slots("content.radiusBL", "content.radiusBR"),
        rows.slots("content.smoothing", "content.radius"),
      )
    : lines(rows.slots("content.radius", "content.smoothing"));
  const tools: LineAction[] = each ? [{ corners: each }] : [];
  const sound = () =>
    lines(
      rows.slots(
        "content.audioGain",
        "content.gain",
        "content.fadeIn",
        "content.fadeOut",
      ),
    );
  const mute = type === "audio" ? undefined : rows.take("content.audioMuted");
  const heard = type === "audio" ? [] : sound();
  const main: Line[] = [
    ...lines(
      rows.wide("content.text"),
      rows.wide("content.font"),
      rows.slots("content.weight", "content.size"),
      rows.slots("content.leading", "content.tracking", "content.align"),
      [
        ...rows.slots("content.shape"),
        ...(edit ? [{ action: edit } as Slot] : []),
      ],
      rows.slots("content.speed", "content.trim"),
    ),
    ...sound(),
  ];
  parts.push(
    part(
      section.id,
      named[type] ?? section.title,
      [...main, ...rows.rest(), ...(typeface ? arrange(typeface.rows) : [])],
      {
        section,
        actions: [
          ...(section.actions ?? (section.action ? [section.action] : [])),
          ...(typeface?.action ? [typeface.action] : []),
        ],
      },
    ),
  );
  if (fill) parts.push(part("fill", "Fill", lines([{ row: fill, span: 2 }])));
  if (stroke) {
    const on = numeric(stroke) !== 0 || !still(stroke);
    parts.push(
      part("stroke", "Stroke", on ? lines(ink, [{ row: stroke }]) : [], {
        power: { row: stroke, on, set: on ? 0 : 2 },
      }),
    );
  } else if (ink.length) parts.push(part("stroke", "Stroke", lines(ink)));
  if (heard.length || mute)
    parts.push(part("sound", "Sound", heard, { eye: mute }));
  return { parts, size, corners, tools };
}

/** The panel's sections in reading order: where the layer is, how large, how
 * it blends, what it is, what is done to it. `align`: how many layers there
 * are to line up, none when they stand in no frame. */
export function compose(sections: Section[], type = "", align = 0): Part[] {
  const by = new Map(sections.map((section) => [section.id, section]));
  const layer = new Rows(by.get("layer")?.rows ?? []);
  const own = by.get("content");
  // A shape drawn by its settings has one thing to say about its path.
  const plain = by.get("vector-path");
  const merged = [
    by.get("type"),
    own &&
    plain &&
    !plain.rows.length &&
    plain.vectorActions?.length === 1 &&
    own.rows.some(({ id }) => id === "content.shape")
      ? plain
      : undefined,
  ].filter((section): section is Section => !!section && !!own);
  const eye = layer.take("layer.visible");
  const blend = layer.take("layer.blend");
  const inside = own ? content(own, type, merged) : undefined;
  const transform = by.get("transform");
  const first: Part[] = [];
  if (transform) {
    const rows = new Rows(transform.rows);
    const opacity = rows.take("opacity");
    const scale = rows.take("scale");
    // Spatial layers expose the same transform stack as the timeline.
    // Keep the model's rows so expressions, resets and keyframes still bind.
    const spatial =
      !!scale ||
      rows.has("position") ||
      rows.has("anchor") ||
      rows.has("rotation");
    const stack = [
      rows.take("anchor"),
      rows.take("position"),
      rows.take("target"),
      scale,
      rows.take("orientation"),
      rows.take("rotation"),
      rows.take("rotation3d"),
      ...(spatial ? [opacity] : []),
    ].flatMap((row): Line[] => (row ? [{ labelled: row }] : []));
    const tools: Slot[] = [];
    if (align) tools.push({ align: "y" });
    if (align > 2) tools.push({ distribute: true });
    if (scale) tools.push({ flips: scale });
    const skew = rows.slots("skew");
    if (tools.length + skew.length <= 3) tools.push(...skew.splice(0));
    if (type !== "audio" || spatial)
      first.push(
        part(
          transform.id,
          spatial ? "Transform" : "Position",
          [
            ...stack,
            ...lines(tools, skew),
            ...rows.rest(),
          ],
          {
            section: transform,
            alignAcross: !!align,
            actions:
              transform.actions ?? (transform.action ? [transform.action] : []),
          },
        ),
      );
    if (inside?.size.length) first.push(part("layout", "Layout", inside.size));
    const looks = [spatial ? undefined : opacity, blend].flatMap((row) =>
      row ? [{ row }] : [],
    );
    if (looks.length || eye || inside?.corners.length)
      first.push(
        part(
          "appearance",
          "Appearance",
          [...lines(looks), ...(inside?.corners ?? [])],
          { eye, tools: inside?.tools },
        ),
      );
  }
  const rest: Part[] = [];
  for (const section of sections) {
    if (merged.includes(section) || section === transform) continue;
    if (section === own) {
      // With no place in the frame, what it is says all there is of it.
      if (!transform && inside) {
        inside.parts[0].lines.push(...inside.size, ...inside.corners);
        inside.parts[0].tools = inside.tools;
      }
      rest.push(...(inside?.parts ?? []));
      continue;
    }
    const actions = section.actions ?? (section.action ? [section.action] : []);
    if (section.id === "layer") {
      const kept = transform
        ? []
        : [eye, blend].filter((row): row is Row => !!row);
      const left = section.rows.filter(
        (row) => !["layer.visible", "layer.blend"].includes(row.id),
      );
      rest.push(
        part(
          section.id,
          section.title,
          arrange([
            ...kept,
            ...left.filter((row) => row.control.kind !== "toggle"),
            ...left.filter((row) => row.control.kind === "toggle"),
          ]),
          { section, actions },
        ),
      );
      continue;
    }
    if (section.id === "composition") {
      const bg = section.rows.find(({ id }) => id === "bg");
      rest.push(
        part(
          section.id,
          section.title,
          arrange(section.rows.filter((row) => row !== bg)),
          { section, actions },
        ),
      );
      if (bg)
        rest.push(
          part("background", "Background", lines([{ row: bg, span: 2 }])),
        );
      continue;
    }
    // A switch named as its section (Extrude) is the section's power.
    const [head] = section.rows;
    const power =
      head?.control.kind === "toggle" &&
      head.label === section.title &&
      !head.hidden
        ? { row: head, on: !!head.control.value, set: !head.control.value }
        : undefined;
    rest.push(
      part(
        section.id,
        section.title,
        section.parts
          ? []
          : arrange(power ? section.rows.slice(1) : section.rows),
        { section, actions, ...(power ? { power } : {}) },
      ),
    );
  }
  // What the pointer is on (a path's point, a group's controls) stays on top.
  const lead = rest.findIndex(
    ({ id }) => !["vector-point", "smart-controls"].includes(id),
  );
  const at = lead < 0 ? rest.length : lead;
  return [...rest.slice(0, at), ...first, ...rest.slice(at)];
}
