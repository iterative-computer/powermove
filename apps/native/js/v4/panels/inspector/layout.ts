import type { Row, Section, SectionAction, VectorAction } from "./contracts";

/** What stands in a value's leading square: an axis letter or a glyph. */
export type Prefix = { text: string } | { symbol: string };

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
/** What acts on a whole line, at the end of its names. */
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
/** A line of the grid under its names, one to a place (one alone names the
 * line), or a property beside its name. */
export type Line =
  | { names?: string[]; slots: Slot[]; action?: LineAction }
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
  /** Shows and hides what the part does, from its heading. */
  eye?: Row;
  /** Turns the part on (a plus) and off (a minus), from its heading. */
  power?: Power;
}

const marks: Record<string, Prefix> = {
  position: { text: "XYZ" },
  scale: { text: "WHD" },
  rotation: { symbol: "angle" },
  rotation3d: { text: "XYZ" },
  orientation: { text: "XYZ" },
  target: { text: "XYZ" },
  anchor: { text: "XYZ" },
  skew: { symbol: "skew" },
  perspective: { symbol: "camera" },
  opacity: { symbol: "circle.lefthalf.filled" },
  "content.size": { symbol: "textformat.size" },
  "content.leading": { symbol: "text.leading" },
  "content.tracking": { symbol: "text.tracking" },
  "content.w": { text: "W" },
  "content.h": { text: "H" },
  "content.points": { symbol: "star" },
  "content.radius": { symbol: "corner.top.left" },
  "content.smoothing": { symbol: "app" },
  "content.radiusTL": { symbol: "corner.top.left" },
  "content.radiusTR": { symbol: "corner.top.right" },
  "content.radiusBL": { symbol: "corner.bottom.left" },
  "content.radiusBR": { symbol: "corner.bottom.right" },
  "content.stroke": { symbol: "stroke.width" },
  "content.gain": { symbol: "speaker.wave.2" },
  "content.audioGain": { symbol: "speaker.wave.2" },
  "content.fadeIn": { symbol: "fade.in" },
  "content.fadeOut": { symbol: "fade.out" },
  "content.speed": { symbol: "speed" },
  "content.trim": { symbol: "timeline.trim" },
  "mask.x": { text: "X" },
  "mask.y": { text: "Y" },
  "mask.w": { text: "W" },
  "mask.h": { text: "H" },
  "mask.rotation": { symbol: "angle" },
  "mask.feather": { symbol: "feather" },
  width: { text: "W" },
  height: { text: "H" },
  duration: { symbol: "clock.fill" },
  fps: { symbol: "speed" },
};
/** A mask's rows are `m.<mask>.<field>`: every mask is laid out alike. */
const role = (id: string) => id.replace(/^m\..+\.([^.]+)$/, "mask.$1");

export function axesOf(row: Row) {
  return "axes" in row.control ? row.control.axes : [];
}
/** What marks axis `index` of `row` where it stands without its name. */
export function prefixOf(row: Row, index = 0): Prefix | undefined {
  const mark = marks[role(row.id)];
  if (!mark) {
    const axis = axesOf(row)[index]?.axis;
    return axis ? { text: axis } : undefined;
  }
  return "text" in mark && mark.text.length > 1
    ? { text: mark.text[index] }
    : mark;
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
  /** One value on its own line, an axis to a column, under its name. */
  line(id: string, name?: string): Line[] {
    const row = this.take(id);
    if (!row) return [];
    const count = axesOf(row).length;
    return [
      {
        names: [name ?? row.label],
        slots:
          count > 1
            ? axesOf(row).map((_, axis) => ({ row, axis }))
            : [{ row, axis: 0 }],
      },
    ];
  }
  /** Two values side by side, each under its own name. */
  pair(first: [string, string?], second: [string, string?]): Line[] {
    const found = [first, second].flatMap(([id, name]) => {
      const row = this.take(id);
      return row ? [{ row, name: name ?? row.label }] : [];
    });
    return found.length
      ? [
          {
            names: found.map(({ name }) => name),
            slots: found.map(({ row }) => ({ row })),
          },
        ]
      : [];
  }
  /** Two halves of one value (a width and a height) under one name. */
  halves(name: string, ...ids: string[]): Line[] {
    const slots = ids.flatMap((id) => this.one(id));
    return slots.length ? [{ names: [name], slots }] : [];
  }
  one(id: string, span?: 1 | 2): Slot[] {
    const row = this.take(id);
    return row ? [{ row, ...(span ? { span } : {}) }] : [];
  }
  /** What has no place of its own: named lines, and switches two up. */
  rest(): Line[] {
    const lines: Line[] = [];
    let open: Slot[] | null = null;
    for (const row of this.left.splice(0)) {
      if (row.control.kind !== "toggle") {
        open = null;
        lines.push({ labelled: row });
        continue;
      }
      // Its name follows its box, so a long one takes the line.
      const long = row.label.length > 13;
      if (open && !long) {
        open.push({ row });
        open = null;
      } else {
        const slots: Slot[] = [{ row, ...(long ? { span: 2 as const } : {}) }];
        lines.push({ slots });
        open = long ? null : slots;
      }
    }
    return lines;
  }
}
const lines = (...all: Slot[][]): Line[] =>
  all.filter((slots) => slots.length > 0).map((slots) => ({ slots }));

/** Where a layer is, and which way it faces. Under a heading that says
 * Position, the first line needs no name. */
function placed(rows: Rows, scale?: Row, headed?: boolean): Line[] {
  const position = rows
    .line("position", "Position")
    .map((line) => ("slots" in line && headed ? { slots: line.slots } : line));
  const rotation = rows.line("rotation", "Rotation");
  const [turned] = rotation;
  // A flip is a turn to whoever asks for one, so it stands by Rotation.
  if (scale && turned && "slots" in turned) turned.slots.push({ flips: scale });
  return [
    ...position,
    ...rows.line("target"),
    ...rows.line("rotation3d"),
    ...rotation,
    ...rows.line("orientation"),
    ...rows.line("anchor", "Anchor Point"),
  ];
}
/** How large it is drawn, and which way round when no turn says that. */
function sized(rows: Rows, scale?: Row, flips?: boolean): Line[] {
  const shape = [
    { id: "skew", name: "Skew" },
    { id: "perspective", name: "Perspective" },
  ].flatMap(({ id, name }) => rows.one(id).map((slot) => ({ name, slot })));
  if (scale && flips) shape.push({ name: "Flip", slot: { flips: scale } });
  const lines: Line[] = scale
    ? [
        {
          names: ["Scale"],
          slots: axesOf(scale).map((_, axis): Slot => ({ row: scale, axis })),
          ...(scale.linked !== undefined ? { action: { link: scale } } : {}),
        },
      ]
    : [];
  for (let at = 0; at < shape.length; at += 2) {
    const pair = shape.slice(at, at + 2);
    lines.push({
      names: pair.map(({ name }) => name),
      slots: pair.map(({ slot }) => slot),
    });
  }
  return lines;
}
/** Any section's rows on the grid, by the names its rows go by. */
export function arrange(from: Row[]): Line[] {
  const rows = new Rows(from);
  const point = rows.line("vector-point.position", "Position");
  const scale = rows.take("scale");
  const turns = rows.has("rotation");
  return [
    ...point,
    ...placed(rows, scale),
    ...sized(rows, scale, !turns),
    ...rows.halves("Position", "mask.x", "mask.y"),
    ...rows.halves("Size", "mask.w", "mask.h"),
    ...rows.pair(["mask.rotation", "Rotation"], ["mask.feather", "Feather"]),
    ...rows.halves("Dimensions", "width", "height"),
    ...rows.pair(["duration"], ["fps"]),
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
  const size = rows.halves("Dimensions", "content.w", "content.h");
  const fill = rows.take("content.color");
  const stroke = rows.take("content.stroke");
  const ink = rows.one("content.strokeColor", 2);
  const each = rows.take("content.independentCorners");
  const independent = each?.control.kind === "toggle" && each.control.value;
  const corners: Line[] = independent
    ? [
        ...rows.halves("Corner Radius", "content.radiusTL", "content.radiusTR"),
        ...lines([
          ...rows.one("content.radiusBL"),
          ...rows.one("content.radiusBR"),
        ]),
        ...rows.pair(["content.smoothing", "Smoothing"], ["content.radius"]),
      ]
    : rows.pair(
        ["content.radius", "Corner Radius"],
        ["content.smoothing", "Smoothing"],
      );
  if (each && corners[0] && "slots" in corners[0])
    corners[0].action = { corners: each };
  else if (each) corners.push({ slots: [{ row: each, span: 2 }] });
  const sound = () => [
    ...rows.pair(["content.audioGain", "Volume"], ["content.gain", "Volume"]),
    ...rows.pair(
      ["content.fadeIn", "Fade In"],
      ["content.fadeOut", "Fade Out"],
    ),
  ];
  const mute = type === "audio" ? undefined : rows.take("content.audioMuted");
  const heard = type === "audio" ? [] : sound();
  const main: Line[] = [
    ...lines(rows.one("content.text", 2), rows.one("content.font", 2), [
      ...rows.one("content.weight"),
      ...rows.one("content.size"),
    ]),
    ...rows.pair(
      ["content.leading", "Line Height"],
      ["content.tracking", "Letter Spacing"],
    ),
    ...rows.line("content.align", "Alignment"),
    ...lines([
      ...rows.one("content.shape"),
      ...(edit ? [{ action: edit } as Slot] : []),
    ]),
    ...rows.pair(["content.speed", "Speed"], ["content.trim", "Trim"]),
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
    const weight: Line = { names: ["Weight"], slots: [{ row: stroke }] };
    parts.push(
      part("stroke", "Stroke", on ? [...lines(ink), weight] : [], {
        power: { row: stroke, on, set: on ? 0 : 2 },
      }),
    );
  } else if (ink.length) parts.push(part("stroke", "Stroke", lines(ink)));
  if (heard.length || mute)
    parts.push(part("sound", "Sound", heard, { eye: mute }));
  return { parts, size, corners };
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
    const turns = rows.has("rotation");
    const where = placed(rows, scale, true);
    const large = [...(inside?.size ?? []), ...sized(rows, scale, !turns)];
    const lined: Line[] = align
      ? [
          { slots: [{ align: "x" }, { align: "y" }] },
          ...(align > 2
            ? [{ names: ["Distribute"], slots: [{ distribute: true } as Slot] }]
            : []),
        ]
      : [];
    // A sound stands nowhere in the frame.
    if (type !== "audio" || where.length)
      first.push(
        part(
          transform.id,
          "Position",
          [...lined, ...where, ...(large.length ? [] : rows.rest())],
          {
            section: transform,
            actions:
              transform.actions ?? (transform.action ? [transform.action] : []),
          },
        ),
      );
    if (large.length)
      first.push(part("layout", "Layout", [...large, ...rows.rest()]));
    const looks = [
      ...(opacity ? [{ row: opacity, name: "Opacity" }] : []),
      ...(blend ? [{ row: blend, name: "Blend Mode" }] : []),
    ];
    if (looks.length || eye || inside?.corners.length)
      first.push(
        part(
          "appearance",
          "Appearance",
          [
            ...(looks.length
              ? [
                  {
                    names: looks.map(({ name }) => name),
                    slots: looks.map(({ row }) => ({ row })),
                  },
                ]
              : []),
            ...(inside?.corners ?? []),
          ],
          { eye },
        ),
      );
  }
  const rest: Part[] = [];
  for (const section of sections) {
    if (merged.includes(section) || section === transform) continue;
    if (section === own) {
      // With no place in the frame, what it is says all there is of it.
      if (!transform && inside)
        inside.parts[0].lines.push(...inside.size, ...inside.corners);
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
