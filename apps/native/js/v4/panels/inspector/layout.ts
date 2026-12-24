import type { Row, Section, SectionAction, VectorAction } from "./contracts";

/** What stands in a value's leading square: an axis letter or a glyph. */
export type Prefix = { text: string } | { symbol: string };

/** One place on the panel's grid of three equal columns. */
export type Slot = { span?: 1 | 2 | 3 } & (
  | { row: Row; axis?: number }
  /** Scale's lock and flips, one well of three. */
  | { scale: Row }
  /** One radius for the shape, or one for each corner. */
  | { corners: Row }
  | { action: VectorAction }
);
/** A line of the grid, or a property that needs its name beside it. */
export type Line = { slots: Slot[] } | { labelled: Row };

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
  power?: { row: Row; on: boolean; set: number | boolean };
  align?: boolean;
}

const marks: Record<string, Prefix> = {
  position: { text: "XYZ" },
  scale: { text: "WHD" },
  rotation: { symbol: "angle" },
  rotation3d: { symbol: "angle" },
  orientation: { symbol: "cube" },
  target: { symbol: "scope" },
  anchor: { symbol: "scope" },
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
  /** Every axis of a value, one to a column. */
  axes(id: string): Slot[] {
    const row = this.take(id);
    return row ? axesOf(row).map((_, axis) => ({ row, axis })) : [];
  }
  one(id: string, span?: 1 | 2 | 3): Slot[] {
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
      const span: 1 | 2 | 3 = row.label.length > 12 ? 3 : open ? 2 : 1;
      if (open && span < 3) {
        open.push({ row, span });
        open = null;
      } else {
        const slots: Slot[] = [{ row, span }];
        lines.push({ slots });
        open = span < 3 ? slots : null;
      }
    }
    return lines;
  }
}
const lines = (...all: Slot[][]): Line[] =>
  all.filter((slots) => slots.length > 0).map((slots) => ({ slots }));

/** Any section's rows on the grid, by the names its rows go by. */
export function arrange(from: Row[]): Line[] {
  const rows = new Rows(from);
  const out = lines(rows.axes("vector-point.position"));
  const position = rows.axes("position");
  const scale = rows.take("scale");
  const scaled = scale
    ? axesOf(scale).map((_, axis): Slot => ({ row: scale, axis }))
    : [];
  const lock: Slot[] = scale?.linked !== undefined ? [{ scale }] : [];
  if (position.length > 2)
    out.push(
      ...lines(
        position,
        rows.axes("target"),
        scaled,
        rows.axes("orientation"),
        rows.axes("rotation3d"),
        rows.axes("anchor"),
        [...rows.one("perspective"), ...rows.one("skew"), ...lock],
      ),
    );
  else
    out.push(
      ...lines(
        [...position, ...rows.one("rotation")],
        [...scaled, ...lock],
        [...rows.axes("anchor"), ...rows.one("skew")],
      ),
    );
  out.push(
    ...lines(
      [
        ...rows.one("mask.x"),
        ...rows.one("mask.y"),
        ...rows.one("mask.rotation"),
      ],
      [
        ...rows.one("mask.w"),
        ...rows.one("mask.h"),
        ...rows.one("mask.feather"),
      ],
      [...rows.one("width"), ...rows.one("height"), ...rows.one("duration")],
    ),
  );
  return [...out, ...rows.rest()];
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
 * corners, the fill, the stroke, the sound. */
function content(section: Section, type: string, merged: Section[]): Part[] {
  const rows = new Rows(section.rows);
  const parts: Part[] = [];
  const typeface = merged.find(({ id }) => id === "type");
  const path = merged.find(({ id }) => id === "vector-path");
  const open = path?.vectorActions?.[0];
  const edit = open && { ...open, label: "Edit Path" };
  const fill = rows.take("content.color");
  const stroke = rows.take("content.stroke");
  const ink = rows.one("content.strokeColor", stroke ? 2 : 3);
  const each = rows.take("content.independentCorners");
  const choice: Slot[] = each ? [{ corners: each }] : [];
  const independent = each?.control.kind === "toggle" && each.control.value;
  const corners = independent
    ? lines(
        [
          ...rows.one("content.radiusTL"),
          ...rows.one("content.radiusTR"),
          ...choice,
        ],
        [
          ...rows.one("content.radiusBL"),
          ...rows.one("content.radiusBR"),
          ...rows.one("content.smoothing"),
        ],
      )
    : lines([
        ...rows.one("content.radius"),
        ...rows.one("content.smoothing"),
        ...choice,
      ]);
  const mute = type === "audio" ? undefined : rows.take("content.audioMuted");
  const sound =
    type === "audio"
      ? []
      : lines([
          ...rows.one("content.audioGain"),
          ...rows.one("content.gain"),
          ...rows.one("content.fadeIn"),
          ...rows.one("content.fadeOut"),
        ]);
  const main = lines(
    rows.one("content.text", 3),
    rows.one("content.font", 3),
    [...rows.one("content.weight", 2), ...rows.one("content.size")],
    [
      ...rows.one("content.leading"),
      ...rows.one("content.tracking"),
      ...rows.one("content.align"),
    ],
    [
      ...rows.one("content.shape", 2),
      ...(edit ? [{ action: edit } as Slot] : []),
    ],
    [
      ...rows.one("content.w"),
      ...rows.one("content.h"),
      ...rows.one("content.points"),
      ...rows.one("content.fit"),
    ],
    [...rows.one("content.speed"), ...rows.one("content.trim")],
    [
      ...rows.one("content.gain"),
      ...rows.one("content.audioGain"),
      ...rows.one("content.fadeIn"),
      ...rows.one("content.fadeOut"),
    ],
  );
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
  if (corners.length) parts.push(part("corners", "Corners", corners));
  if (fill) parts.push(part("fill", "Fill", lines([{ row: fill, span: 3 }])));
  if (stroke) {
    const on = numeric(stroke) !== 0 || !still(stroke);
    parts.push(
      part("stroke", "Stroke", on ? lines([{ row: stroke }, ...ink]) : [], {
        power: { row: stroke, on, set: on ? 0 : 2 },
      }),
    );
  } else if (ink.length) parts.push(part("stroke", "Stroke", lines(ink)));
  if (sound.length || mute)
    parts.push(part("sound", "Sound", sound, { eye: mute }));
  return parts;
}

/** The panel's sections in reading order: where the layer is, how it blends,
 * what it is, what is done to it. */
export function compose(sections: Section[], type = ""): Part[] {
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
  const blend = layer.one("layer.blend");
  const first: Part[] = [];
  const rest: Part[] = [];
  for (const section of sections) {
    if (merged.includes(section)) continue;
    if (section === own) {
      rest.push(...content(section, type, merged));
      continue;
    }
    const actions = section.actions ?? (section.action ? [section.action] : []);
    if (section.id === "transform") {
      const rows = section.rows.filter(({ id }) => id !== "opacity");
      const opacity = section.rows.find(({ id }) => id === "opacity");
      // A sound stands nowhere in the frame.
      if (rows.length || type !== "audio")
        first.push(
          part(section.id, section.title, arrange(rows), {
            section,
            actions,
            align: true,
          }),
        );
      if (opacity || blend.length || eye)
        first.push(
          part(
            "blending",
            "Blending",
            lines([
              ...(opacity ? [{ row: opacity } as Slot] : []),
              ...blend.map((slot) => ({
                ...slot,
                span: (opacity ? 2 : 3) as 2 | 3,
              })),
            ]),
            { eye },
          ),
        );
      continue;
    }
    if (section.id === "layer") {
      const kept: Slot[] = first.some(({ id }) => id === "blending")
        ? []
        : [...(eye ? [{ row: eye }] : []), ...blend];
      const left = section.rows.filter(
        (row) => !["layer.visible", "layer.blend"].includes(row.id),
      );
      rest.push(
        part(
          section.id,
          section.title,
          arrange([
            ...kept.flatMap((slot) => ("row" in slot ? [slot.row] : [])),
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
          part("background", "Background", lines([{ row: bg, span: 3 }])),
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
