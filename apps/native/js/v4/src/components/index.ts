/** Native UI kit, language.md §§3,5–9,13,16. Host resolves tokens via pm-design. */
import {
  cloneElement,
  createContext,
  h,
  isValidElement,
  toChildArray,
  type ComponentChildren,
  type VNode,
} from "preact";
import { useContext, useId, useState } from "preact/hooks";
import type { SurfaceProps } from "../jsx-runtime";
import { Label } from "../label";
import { json, type Json, type SurfaceEvent } from "../protocol";

export const token = (name: string) => ({ token: name });
type Style = NonNullable<SurfaceProps["style"]>;
// Component callbacks/options override primitive event/JSON props; intersecting
// them would require a callback accepting both an event and a component value.
type Common = SurfaceProps & { label: string };
type Bound<T extends Json> = SurfaceProps & {
  label?: string;
  value: T;
  binding: string;
  mixed?: boolean;
};
const text: Style = {
  color: token("colors.text"),
  fontSize: token("typography.body"),
};
const target: Style = {
  minWidth: token("metrics.hit"),
  minHeight: token("metrics.hit"),
};
const well: Style = {
  ...text,
  ...target,
  height: token("metrics.field"),
  background: token("colors.field"),
  borderRadius: token("metrics.control_radius"),
};
function kit(
  kind: string,
  primitive: string,
  props: SurfaceProps,
  style: Style = {},
) {
  return h(primitive, {
    ...props,
    "data-pm-component": kind,
    style: { ...style, ...props.style },
  });
}
/** A line of a panel's grid: two equal columns a gap apart, from one edge of
 * the panel to the other. */
export function Columns({ style, ...props }: SurfaceProps) {
  return h("div", {
    ...props,
    style: { ...columnLine, alignItems: "start", ...style },
  });
}
/** A place on that line; with nothing in it, room left empty. Three share
 * the line in thirds. */
export function Column({
  span = 1,
  ...props
}: SurfaceProps & { span?: 1 | 2 }) {
  return h("div", {
    ...props,
    "data-pm-slot": "column",
    metadata: { ...props.metadata, span },
    style: {
      display: "flex",
      minWidth: 0,
      ...(props.children
        ? { paddingTop: token("space.xs"), paddingBottom: token("space.xs") }
        : {}),
      ...props.style,
    },
  });
}
const columnLine: Style = {
  display: "flex",
  flexDirection: "row",
  columnGap: token("space.md"),
  paddingLeft: token("metrics.inset"),
  paddingRight: token("metrics.inset"),
};
export function InspectorRow(
  props: Common & {
    leading?: ComponentChildren;
    trailing?: ComponentChildren;
    /** An icon at the end of the name's column, before the value. */
    aside?: ComponentChildren;
    labelStyle?: Style;
    /** On the panel's grid: the name in its first column, the value and
     * what trails it in the second. */
    columns?: boolean;
  },
) {
  const id = useId();
  const {
    label,
    children,
    leading,
    trailing,
    aside,
    labelStyle,
    columns,
    ...rest
  } = props;
  return kit(
    "inspector-row",
    "div",
    {
      ...rest,
      ...(columns ? { metadata: kitMetadata(props, { columns }) } : {}),
      role: "group",
      label,
      children: [
        leading ? h("div", { "data-pm-slot": "leading" }, leading) : null,
        h(
          "text",
          {
            id,
            label,
            title: label,
            "data-pm-slot": "label",
            style: {
              color: token("colors.secondary"),
              fontSize: token("typography.label"),
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              ...labelStyle,
            },
          },
          label,
        ),
        aside ? h("div", { "data-pm-slot": "aside" }, aside) : null,
        // The label keeps `metrics.label_column` and the value takes the
        // rest of the row, never less than `metrics.value_column` (the host
        // sizes both slots).
        h(
          "div",
          { "data-pm-slot": "value" },
          h(Label.Provider, { value: id }, children),
          columns ? trailing : null,
        ),
        trailing && !columns
          ? h("div", { "data-pm-slot": "trailing" }, trailing)
          : null,
      ],
    },
    {
      display: "flex",
      flexDirection: "row",
      ...(columns ? { columnGap: token("space.md") } : {}),
      alignItems: "center",
      height: token("metrics.inspector_row"),
      paddingLeft: token("metrics.inset"),
      paddingRight: token("metrics.inset"),
    },
  );
}
/** Properties and the timeline use the same row, including one editable
 * well per axis. The surrounding panel owns the bindings and key actions. */
export function PropertyFields({
  fields,
  flush,
  ...props
}: Parameters<typeof InspectorRow>[0] & {
  fields: ComponentChildren[];
  /** The wells reach the panel's inset. X, Y and Z need that room, so in a
   * stack that has them no row keeps the trailing column: what acts on a
   * value stands after its name (`aside`). */
  flush?: boolean;
}) {
  return h(
    InspectorRow,
    {
      ...props,
      columns: false,
      metadata: { ...props.metadata, propertyFields: true },
      // The picker and aspect lock share a column. Every other row reserves
      // it too, so the wells end on one line down the entire stack.
      trailing: flush ? undefined : (props.trailing ?? h("div", {})),
    },
    h(
      "div",
      {
        style: {
          display: "flex",
          flexDirection: "row",
          alignItems: "center",
          flexGrow: 1,
          gap: token(fields.length > 2 && flush ? "space.xs" : "metrics.gap"),
        },
      },
      fields.map((field, i) =>
        h(Cell, {
          // A field with a key keeps its editor when one before it comes or goes.
          key: (isValidElement(field) ? field.key : null) ?? i,
          plain: isValidElement(field) && field.type === Slider,
          style: { flexBasis: token("metrics.hit"), flexGrow: 1 },
        }, field),
      ),
    ),
  );
}
/** One property's well. What it is edited with stands in it side by side:
 * its axes (parted by a cut), its menu, its marks. None draws its own well.
 * `plain`: a check or a track of segments, which needs none, with its marks
 * where a well's would stand. */
export function Cell({ plain, ...props }: SurfaceProps & { plain?: boolean }) {
  return h("div", {
    ...props,
    "data-pm-slot": "cell",
    ...(plain ? { metadata: { ...props.metadata, plain } } : {}),
    style: { flexGrow: 1, ...props.style },
  });
}
/** The glyph of a kind of layer, wherever a layer is named. */
export function kindSymbol(kind: string): string | null {
  return (
    (
      {
        text: "textformat",
        shape: "square.on.circle",
        video: "film",
        image: "photo",
        audio: "speaker.wave.2",
        adjustment: "slider.horizontal.3",
        null: "xmark.square",
        camera: "camera",
        group: "square.stack",
        precomp: "rectangle.stack",
        captions: "captions.bubble",
        solid: "square.fill",
        shader: "wand.and.rays",
        extension: "wand.and.rays",
        model3d: "cube",
        light3d: "lightbulb",
        camera3d: "camera",
      } as Record<string, string>
    )[kind] ?? null
  );
}
/** What stands in a value's leading square: an axis letter or a glyph. */
export type Mark = { text: string } | { symbol: string };
/** The marks people already read without a name. A value that none of these
 * says keeps its name over its well: never make up a glyph for it. */
export const MARKS = {
  x: { text: "X" },
  y: { text: "Y" },
  z: { text: "Z" },
  width: { text: "W" },
  height: { text: "H" },
  scaleX: { symbol: "scale.horizontal" },
  scaleY: { symbol: "scale.vertical" },
  scaleZ: { symbol: "scale.depth" },
  angle: { symbol: "angle" },
  anchor: { symbol: "scope" },
  skew: { symbol: "skew" },
  perspective: { symbol: "camera" },
  opacity: { symbol: "circle.lefthalf.filled" },
  textSize: { symbol: "textformat.size" },
  leading: { symbol: "text.leading" },
  tracking: { symbol: "text.tracking" },
  radius: { symbol: "corner.top.left" },
  stroke: { symbol: "stroke.width" },
  feather: { symbol: "feather" },
  volume: { symbol: "speaker.wave.2" },
  fadeIn: { symbol: "fade.in" },
  fadeOut: { symbol: "fade.out" },
  speed: { symbol: "speed" },
  duration: { symbol: "clock.fill" },
  trim: { symbol: "timeline.trim" },
} as const satisfies Record<string, Mark>;
export type MarkName = keyof typeof MARKS;
const markOf = (mark?: Mark | MarkName): Mark | undefined =>
  typeof mark === "string" ? MARKS[mark] : mark;
/** The place on the grid a field stands in: what it is, and its mark. */
const Place = createContext<{ label: string; mark?: Mark } | undefined>(
  undefined,
);

/** How a value stands on the grid: beside others with marks, under its name,
 * a check before its name, or alone from edge to edge. */
export type Standing = "marked" | "named" | "check" | "wide";
/** Places values on lines, in order. Marked ones go two or three to a line
 * (four are two and two), names and checks two; a line never mixes them, so
 * wells on it share one height. */
export function flow<T>(items: T[], stands: (item: T) => Standing): T[][] {
  const lines: T[][] = [];
  for (let from = 0; from < items.length; ) {
    const kind = stands(items[from]);
    let to = from + 1;
    while (to < items.length && stands(items[to]) === kind) to++;
    while (from < to) {
      const left = to - from;
      const take =
        kind === "wide"
          ? 1
          : kind === "marked" && left !== 2 && left !== 4
            ? 3
            : 2;
      lines.push(items.slice(from, Math.min(from + take, to)));
      from += take;
    }
    from = to;
  }
  return lines;
}
/** A check's name this long takes the line: half of it would cut the name. */
export const LONG_CHECK = 13;

export interface ValueProps extends Omit<SurfaceProps, "label"> {
  key?: string;
  /** Its name: over the well, or its tooltip where a mark says it. */
  label: string;
  /** What it is, in the well's leading square, in place of its name. */
  mark?: Mark | MarkName;
  /** Neither name nor mark: what it holds says what it is (a font, the menu
   * a section is about). The name stays its tooltip. */
  bare?: boolean;
  /** A checkbox, with its name after it. */
  check?: boolean;
  /** No well: a fact, a bar, a track of segments. */
  plain?: boolean;
  /** The whole line; beside others, twice their share. */
  wide?: boolean;
  /** At the well's end: a keyframe mark (`KeyMark`), a small action. */
  trailing?: ComponentChildren;
}
/** One value in its place on a panel's grid: its field in a well, its mark
 * or its name, and what acts on it. Put several in `Values`. */
export function Value({
  label,
  mark: named,
  bare,
  check,
  plain,
  wide,
  trailing,
  children,
  style,
  ...props
}: ValueProps) {
  const mark = markOf(named);
  const name = !mark && !bare && !check;
  return h(
    Column,
    {
      role: "group",
      ...props,
      label,
      title: props.title ?? label,
      span: wide ? 2 : 1,
      style: {
        flexDirection: "column",
        ...(name ? { gap: token("space.hair") } : {}),
        ...style,
      },
    },
    name ? h("text", { style: valueName }, label) : null,
    h(
      Cell,
      {
        plain: check || plain,
        metadata: { hoverGroup: "rest" },
        style: { flexGrow: 0 },
      },
      h(Place.Provider, { value: { label, mark } }, children),
      check
        ? h(
            "text",
            {
              title: label,
              style: {
                ...valueName,
                color: style?.color ?? token("colors.text"),
                paddingLeft: token("metrics.gap"),
              },
            },
            label,
          )
        : null,
      trailing,
    ),
  );
}
const valueName: Style = {
  color: token("colors.secondary"),
  fontSize: token("typography.label"),
  overflow: "hidden",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
};
/** Parts two values that share one well (a colour and its opacity, red from
 * green), so neither draws a well of its own. */
export function Cut() {
  return h("div", {
    role: "presentation",
    style: {
      width: token("metrics.border"),
      height: token("metrics.field"),
      flexShrink: 0,
      background: token("colors.separator"),
    },
  });
}
/** `Value`s on the grid every panel shares, from edge to edge of the panel:
 * two or three to a line, by how each one stands. `name`: what they are
 * together (Input), over them in place of a name each. */
export function Values({
  name,
  action,
  children,
  ...props
}: SurfaceProps & {
  key?: string;
  name?: string;
  /** What acts on all of them, after their name. */
  action?: ComponentChildren;
}) {
  const values = toChildArray(children).filter((child) =>
    isValidElement(child),
  ) as VNode<ValueProps>[];
  const lines = flow(values, ({ props: value }) =>
    value.wide || (value.check && value.label.length > LONG_CHECK)
      ? "wide"
      : value.check
        ? "check"
        : value.mark || value.bare || name
          ? "marked"
          : "named",
  );
  return h(
    "div",
    { role: "group", ...props, label: props.label ?? name },
    name
      ? h(
          Columns,
          null,
          h(
            Column,
            { style: { paddingBottom: token("space.hair") } },
            h("text", { style: { ...valueName, flexGrow: 1 } }, name),
            action
              ? h("div", { "data-pm-slot": "names-action" }, action)
              : null,
          ),
        )
      : null,
    lines.map((line, index) =>
      h(
        Columns,
        { key: String(index) },
        line.map((value) =>
          name && !value.props.mark && !value.props.check
            ? cloneElement(value, { bare: true })
            : value,
        ),
        // Alone, it keeps the column the others have.
        line.length === 1 && !lineTaken(line[0].props) ? h(Column, null) : null,
      ),
    ),
  );
}
const lineTaken = ({ wide, check, label }: ValueProps) =>
  wide || (check && label.length > LONG_CHECK);
/** An outline between keys, a solid face on a key. The ink shows whether
 * animation is enabled. Timeline keyframes themselves remain diamonds. */
export function keyframeSymbol(atKey: boolean) {
  return atKey ? "stopwatch.fill" : "stopwatch";
}
export function KeyMark({
  label,
  state,
  onActivate,
  ...props
}: Omit<SurfaceProps, "label" | "onClick" | "state"> & {
  /** The value's name. */
  label: string;
  state: "still" | "animated" | "key";
  onActivate: (event: SurfaceEvent) => void;
}) {
  const says =
    state === "key"
      ? "keyframe at playhead"
      : state === "animated"
        ? "animated"
        : "not animated";
  return h(ToolbarItem, {
    ...props,
    label: `Keyframe, ${label}`,
    title: says,
    "aria-pressed": state === "key",
    metadata: {
      ...props.metadata,
      ...(state === "still" ? { hoverOnly: true } : {}),
    },
    attr: {
      symbol: keyframeSymbol(state === "key"),
      value: says,
    },
    onClick: (event: SurfaceEvent) => {
      event.stopPropagation();
      if (!props.disabled) onActivate(event);
    },
    style: {
      ...target,
      color: token(state === "still" ? "colors.muted" : "colors.accent"),
      symbolSize: token("metrics.symbol_panel"),
      ...props.style,
    },
  });
}
function field(
  kind: string,
  control: string,
  primitive: string,
  props: SurfaceProps,
  style: Style = well,
) {
  const labelledBy = useContext(Label);
  const place = useContext(Place);
  return kit(
    kind,
    primitive,
    {
      ...props,
      // Alone in its place, it is what the place is called.
      ...(place && props.label === undefined ? { label: place.label } : {}),
      control,
      labelledBy: props.labelledBy ?? labelledBy,
    },
    style,
  );
}
export interface NumberFieldProps extends Bound<number> {
  label?: string;
  min?: number;
  max?: number;
  step?: number;
  speed?: number;
  precision?: number;
  unit?: string;
  /** The unit is spoken and not drawn: the value's mark says what it is. */
  quietUnit?: boolean;
  /** What the value is, in the well's leading square: an axis letter or a
   * glyph. Dragging it scrubs the value. */
  prefix?: Mark;
}
export function NumberField({
  prefix: own,
  quietUnit: quiet,
  ...props
}: NumberFieldProps) {
  const place = useContext(Place);
  const prefix = own ?? place?.mark;
  // Beside its mark, pixels go undrawn.
  const quietUnit = quiet ?? (!!place?.mark && props.unit === "px");
  return field("number-field", "number", "input", {
    ...props,
    ...(prefix || quietUnit
      ? {
          metadata: {
            ...props.metadata,
            ...(prefix ? { prefix } : {}),
            ...(quietUnit ? { quietUnit } : {}),
          },
        }
      : {}),
    style: {
      fontVariantNumeric: "tabular-nums",
      textAlign: "left",
      unitColor: token("colors.muted"),
      ...props.style,
    },
  });
}
/** `multiline`: a native multi-line editor (Return makes a new line). */
export function TextField(props: Bound<string> & { multiline?: boolean }) {
  const { multiline, ...rest } = props;
  return field("text-field", "text", multiline ? "textarea" : "input", rest);
}
export interface Option {
  v: Json;
  label: string;
  disabled?: boolean;
  separator?: boolean;
  keyEquivalent?: string;
  detail?: string;
  /** A checkmark beside the row (a pull-down showing several settings). */
  checked?: boolean;
}
/** Rows the host fills when a pop-up's menu opens, so a long list (every
 * layer a layer can be parented to) is never built or sent with the panel's
 * tree. `options` then holds only what the closed button shows (the current
 * row). Any panel may use these, built-in or not. */
export type HostRows =
  | { source: "layer-parents"; layer: string }
  | { source: "layer-mattes"; layer: string };
export function PopUpButton(
  props: Omit<Bound<Json>, "options"> & {
    label?: string;
    options: (string | Option | { separator: true })[];
    widthSample?: string;
    /** The button's title when it differs from the selected row. */
    display?: string;
    rows?: HostRows;
  },
) {
  // Inside an InspectorRow a pop-up is a `field`-high value well; standalone
  // it is a `control`-high button (language.md §9).
  const row = useContext(Label);
  const place = useContext(Place);
  const inRow = row !== undefined || place !== undefined;
  const { widthSample, display, options, rows, ...rest } = props;
  return field("pop-up-button", "select", "button", {
    ...rest,
    // Keep the frozen primitive option shape. Native NSMenu presentation lives
    // in additive metadata; values including null/false remain exact.
    options: json(
      options.flatMap<Json>((o) => {
        if (typeof o === "string") return [o];
        if (o.separator || !("v" in o)) return [];
        return [
          {
            v: o.v,
            label: o.label,
            ...(o.disabled === undefined ? {} : { disabled: o.disabled }),
          },
        ];
      }),
    ) as Json[],
    metadata: kitMetadata(props, {
      menu: json(options),
      ...(widthSample === undefined ? {} : { widthSample }),
      ...(display === undefined ? {} : { display }),
      ...(rows === undefined ? {} : { rows: rows as unknown as Json }),
    }),
    style: {
      height: token(inRow ? "metrics.field" : "metrics.control"),
      ...props.style,
    },
  });
}
export function Checkbox(props: Bound<boolean>) {
  return field(
    "checkbox",
    "toggle",
    "button",
    {
      ...props,
      role: "checkbox",
      "aria-checked": props.mixed ? "mixed" : props.value,
    },
    { ...text, ...target },
  );
}
export function Toggle(props: Bound<boolean>) {
  return field(
    "toggle",
    "toggle",
    "button",
    {
      ...props,
      // Panels use checkboxes; switches are for Settings only (design review).
      role: "checkbox",
      "aria-checked": props.mixed ? "mixed" : props.value,
    },
    { ...text, ...target },
  );
}
export function ColourWell(props: Bound<string> & { minimal?: boolean }) {
  const { minimal, ...rest } = props;
  return field(
    "colour-well",
    "color",
    "button",
    {
      ...rest,
      metadata: kitMetadata(props, { minimal: !!minimal }),
      "aria-haspopup": "dialog",
    },
    {
      ...text,
      ...target,
      height: token("metrics.field"),
      borderRadius: token("metrics.control_radius"),
    },
  );
}
export interface SegmentOption {
  id: string;
  label: string;
  disabled?: boolean;
  /** SF Symbol shown instead of the label; the label becomes the tooltip. */
  symbol?: string;
  /** Tooltip line 1 when it differs from the label (a shortcut, say). */
  title?: string;
  /** Tooltip line 2: what it does, one sentence. */
  help?: string;
}
export function SegmentedControl(
  props: Omit<Common, "options" | "onChange"> & {
    options: SegmentOption[];
    value: string;
    onChange: (id: string) => void;
  },
) {
  const { options, value, onChange, ...rest } = props;
  const group = useId();
  const [focusRequest, setFocusRequest] = useState<string>();
  const enabled = options.filter((o) => !o.disabled);
  const active = enabled.find((o) => o.id === value) ?? enabled[0];
  const choose = (id: string) => {
    if (props.disabled || !enabled.some((o) => o.id === id)) return;
    onChange(id);
    setFocusRequest(`${group}:${id}`);
  };
  const keys = [
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "ArrowDown",
    "Home",
    "End",
  ];
  return kit(
    "segmented-control",
    "div",
    {
      ...rest,
      role: "radiogroup",
      focusRequest,
      children: options.map((option) =>
        kit(
          "segment",
          "button",
          {
            key: option.id,
            id: `${group}:${option.id}`,
            label: option.label,
            ...(option.symbol ? { attr: { symbol: option.symbol } } : {}),
            ...(option.symbol || option.help || option.title
              ? {
                  title: [option.title ?? option.label, option.help]
                    .filter(Boolean)
                    .join("\n"),
                }
              : {}),
            role: "radio",
            disabled: props.disabled || option.disabled,
            "aria-checked": value === option.id,
            tabIndex: option.id === active?.id ? 0 : -1,
            preventDefault: { keydown: keys },
            onClick: () => choose(option.id),
            onKeyDown: (event: SurfaceEvent) => {
              // From the chosen one: the keyboard may still be on the last.
              const index = active ? enabled.indexOf(active) : -1;
              if (index < 0) return;
              let next: number;
              switch (event.key) {
                case "ArrowLeft":
                case "ArrowUp":
                  next = (index + enabled.length - 1) % enabled.length;
                  break;
                case "ArrowRight":
                case "ArrowDown":
                  next = (index + 1) % enabled.length;
                  break;
                case "Home":
                  next = 0;
                  break;
                case "End":
                  next = enabled.length - 1;
                  break;
                default:
                  return;
              }
              choose(enabled[next].id);
            },
            children: option.symbol ? undefined : option.label,
          },
          // quiet-md toggle cell: the selected segment is a neutral wash with
          // full ink, the rest caption grey; hover is the renderer's spring wash.
          {
            ...target,
            ...text,
            display: "flex",
            flexGrow: 1,
            alignItems: "center",
            justifyContent: "center",
            paddingLeft: token("metrics.inset"),
            paddingRight: token("metrics.inset"),
            borderRadius: token("metrics.segment_radius"),
            ...(value === option.id
              ? { background: token("colors.fill_strong") }
              : { color: token("colors.secondary") }),
          },
        ),
      ),
    },
    // One raised pill with a hairline edge; segments sit concentric inside it.
    {
      display: "flex",
      flexDirection: "row",
      height: token("metrics.tab"),
      padding: token("metrics.pill_inset"),
      gap: token("metrics.pill_inset"),
      background: token("colors.floating"),
      borderWidth: token("metrics.border"),
      borderColor: token("colors.hairline"),
      borderRadius: token("metrics.pill_radius"),
    },
  );
}
export function DisclosureGroup(
  props: Omit<Common, "onChange"> & {
    open: boolean;
    onChange: (open: boolean) => void;
    /** Keep the chevron visible while expanded. */
    alwaysShowChevron?: boolean;
    onHeadingPointerDown?: (event: SurfaceEvent) => void;
    /** The heading's own ink. */
    headingStyle?: Style;
    /** Parted from what is above by a hairline across the panel, not a gap. */
    ruled?: boolean;
    /** Nothing in it to open yet: its title is only a title. */
    inert?: boolean;
    /** The section's own action, at the trailing edge of its heading row
     * (Refresh Fonts, Add Mask). */
    accessory?: ComponentChildren;
    /** What stands before the title, on the row-label inset (a grade's
     * enable checkbox, as Final Cut's inspector leads an effect with it). */
    leading?: ComponentChildren;
  },
) {
  const {
    children,
    open,
    onChange,
    accessory,
    leading,
    alwaysShowChevron,
    onHeadingPointerDown,
    headingStyle,
    ruled,
    inert,
    ...rest
  } = props;
  const id = useId();
  // A section heading is a label, a step under its panel's title, on a row
  // of its own.
  const height = token(ruled ? "metrics.inspector_row" : "metrics.row");
  const title = {
    color: token("colors.text"),
    fontSize: token("typography.label"),
    fontWeight: token(`typography.${ruled ? "medium" : "semibold"}_weight`),
  };
  const button = inert
    ? h(
        "text",
        {
          style: {
            ...title,
            flexGrow: 1,
            paddingLeft: token("metrics.inset"),
            ...headingStyle,
          },
        },
        props.label,
      )
    : kit(
        "disclosure-button",
        "button",
        {
          label: props.label,
          disabled: props.disabled,
          "aria-expanded": open,
          "aria-controls": id,
          ...(onHeadingPointerDown ? { onPointerDown: onHeadingPointerDown } : {}),
          ...(alwaysShowChevron || ruled
            ? {
                metadata: kitMetadata(
                  {},
                  {
                    ...(alwaysShowChevron ? { alwaysShowChevron } : {}),
                    ...(ruled ? { still: true } : {}),
                  },
                ),
              }
            : {}),
          onClick: () => {
            if (!props.disabled) onChange(!open);
          },
          children: props.label,
        },
        {
          ...target,
          ...title,
          height,
          minHeight: height,
          ...(accessory || leading ? { flexGrow: 1 } : {}),
          // The title follows what leads it by a gap, not a second inset.
          ...(leading ? { paddingLeft: token("metrics.gap") } : {}),
          ...headingStyle,
        },
      );
  return kit("disclosure-group", "div", {
    ...rest,
    ...(ruled
      ? { metadata: kitMetadata(props, { ruled, inert: !!inert || !open }) }
      : {}),
    role: "group",
    children: [
      accessory || leading || inert
        ? h(
            "div",
            { "data-pm-slot": "heading", style: { minHeight: height } },
            [
              leading
                ? h(
                    "div",
                    {
                      style: {
                        display: "flex",
                        flexDirection: "row",
                        alignItems: "center",
                        paddingLeft: token("metrics.inset"),
                      },
                    },
                    leading,
                  )
                : null,
              button,
              accessory
                ? h("div", { "data-pm-slot": "accessory" }, accessory)
                : null,
            ],
          )
        : button,
      open ? h("div", { id }, children) : null,
    ],
  });
}
/** A panel's section: parted from the one above by a hairline, its actions
 * (`SectionAction`) at its heading's trailing edge. With nothing in it yet,
 * `inert`: a quiet title beside the plus that adds something. */
export function Section({
  actions,
  ...props
}: Omit<Parameters<typeof DisclosureGroup>[0], "ruled" | "accessory"> & {
  key?: string;
  actions?: ComponentChildren;
}) {
  return h(DisclosureGroup, {
    ...props,
    ruled: true,
    ...(props.inert
      ? {
          headingStyle: {
            color: token("colors.secondary"),
            ...props.headingStyle,
          },
        }
      : {}),
    ...(toChildArray(actions).length ? { accessory: actions } : {}),
  });
}
/** A small icon action in a section's heading. Its `label` is spoken and its
 * `title` the tooltip; `on` (an eye, a link) says a state by its ink. */
export function SectionAction({
  symbol,
  title,
  on,
  onActivate,
  ...props
}: Omit<Common, "onClick"> & {
  key?: string;
  symbol: string;
  on?: boolean;
  onActivate: (event: SurfaceEvent) => void;
}) {
  return h(ToolbarItem, {
    ...props,
    title: title ?? props.label,
    ...(on === undefined ? {} : { "aria-pressed": on }),
    attr: { ...props.attr, symbol },
    // A key pressed on it is its own, never the panel's.
    onKeyDown: (event: SurfaceEvent) => event.stopPropagation(),
    onClick: (event: SurfaceEvent) => {
      event.stopPropagation();
      if (!props.disabled) onActivate(event);
    },
    style: {
      color: token(on === false ? "colors.muted" : "colors.secondary"),
      symbolSize: token("metrics.symbol_inline"),
      ...props.style,
    },
  });
}
/** Turns what a section does off and on, from its heading. */
export function SectionEye({
  name,
  on,
  ...props
}: Omit<Parameters<typeof SectionAction>[0], "symbol" | "label" | "on"> & {
  /** What it turns off and on. */
  name: string;
  on: boolean;
}) {
  return h(SectionAction, {
    ...props,
    label: `${on ? "Turn Off" : "Turn On"} ${name}`,
    title: props.title ?? (on ? "Turn Off" : "Turn On"),
    symbol: on ? "eye" : "eye.slash",
    on,
  });
}
export function List(props: Common) {
  return kit("list", "div", { ...props, role: "list" });
}
export function Tree(props: Common) {
  return kit("tree", "div", { ...props, role: "tree" });
}
type Item = Omit<Common, "selected" | "onSelect"> & {
  selected?: boolean;
  onSelect: () => void;
};
function item(
  kind: string,
  role: string,
  props: Item & { expanded?: boolean; onExpand?: (open: boolean) => void },
) {
  const { selected, onSelect, expanded, onExpand, children, ...rest } = props;
  return kit(
    kind,
    "div",
    {
      ...rest,
      role,
      tabIndex: props.tabIndex ?? 0,
      "aria-selected": !!selected,
      "aria-expanded": expanded,
      onClick: () => {
        if (!props.disabled) onSelect();
      },
      preventDefault: {
        keydown: [
          "Enter",
          " ",
          ...(onExpand ? ["ArrowLeft", "ArrowRight"] : []),
        ],
      },
      onKeyDown: (event: SurfaceEvent) => {
        if (props.disabled) return;
        if (event.key === "Enter" || event.key === " ") onSelect();
        else if (event.key === "ArrowLeft" && onExpand) onExpand(false);
        else if (event.key === "ArrowRight" && onExpand) onExpand(true);
        else props.onKeyDown?.(event);
      },
      children: children ?? props.label,
    },
    {
      ...text,
      ...target,
      height: token("metrics.row"),
      ...(selected ? { background: token("colors.selected_fill") } : {}),
    },
  );
}
export function ListItem(props: Item) {
  return item("list-item", "listitem", props);
}
export function TreeItem(
  props: Item & { expanded?: boolean; onExpand?: (open: boolean) => void },
) {
  return item("tree-item", "treeitem", props);
}
export function ToolbarItem(props: Common & { active?: boolean }) {
  const { active, ...rest } = props;
  return kit(
    "toolbar-item",
    "button",
    { ...rest, "aria-pressed": active },
    {
      ...target,
      // Active is the neutral selected state: primary ink on the wash a
      // selected row has, never the accent. An item that states its own
      // colour (a keyframe mark) keeps its own look.
      color: token(active ? "colors.text" : "colors.secondary"),
      ...(active && !props.style?.color
        ? { background: token("colors.selected_fill") }
        : {}),
      symbolSize: token("metrics.symbol_toolbar"),
    },
  );
}
export function SheetAnchor(props: Common & { anchor: number; open: boolean }) {
  const { open, ...rest } = props;
  return open
    ? kit(
        "sheet-anchor",
        "anchored",
        {
          ...rest,
          role: "dialog",
          "aria-modal": true,
          focusScope: true,
          "data-pm-system-placement": "system",
        },
        {
          width: token("metrics.sheet_width"),
          background: token("colors.panel"),
        },
      )
    : null;
}
export function PopoverAnchor(
  props: Common & { anchor: number; open: boolean; onClose: () => void },
) {
  const { open, onClose, ...rest } = props;
  return open
    ? kit(
        "popover-anchor",
        "anchored",
        {
          ...rest,
          role: "dialog",
          focusScope: true,
          "data-pm-dismiss-outside": true,
          "data-pm-live-edit": true,
          preventDefault: { keydown: ["Escape"] },
          onKeyDown: (event: SurfaceEvent) => {
            if (event.key === "Escape") {
              event.stopPropagation();
              onClose();
            } else props.onKeyDown?.(event);
          },
        },
        {
          width: token("metrics.popover_width"),
          background: token("colors.floating"),
        },
      )
    : null;
}
export function ProgressRow(props: Common & { value?: number }) {
  if (
    props.value !== undefined &&
    (!Number.isFinite(props.value) || props.value < 0 || props.value > 1)
  )
    throw new RangeError("Progress must be a finite fraction or omitted");
  return kit(
    "progress-row",
    "div",
    {
      ...props,
      role: "progressbar",
      "aria-valuenow": props.value,
      "data-pm-indeterminate": props.value === undefined,
      children: props.children ?? props.label,
    },
    {
      ...text,
      height: token("metrics.row"),
      fontVariantNumeric: "tabular-nums",
    },
  );
}
export function EmptyState(
  props: Common & {
    explanation: string;
    compact?: boolean;
    action?: ComponentChildren;
    symbol?: string;
  },
) {
  const { explanation, action, symbol, compact, ...rest } = props;
  return kit(
    "empty-state",
    "div",
    {
      ...rest,
      role: "group",
      children: [
        symbol
          ? h("div", {
              "data-pm-slot": "symbol",
              metadata: { pmKit: { symbol, decorative: true } },
            })
          : null,
        h(
          "text",
          {
            role: "heading",
            style: {
              color: token("colors.text"),
              fontSize: token(
                compact ? "typography.body" : "typography.heading",
              ),
              fontWeight: token("typography.semibold_weight"),
            },
          },
          props.label,
        ),
        explanation
          ? h(
              "text",
              {
                style: {
                  color: token("colors.secondary"),
                  fontSize: token("typography.reading"),
                },
              },
              explanation,
            )
          : null,
        action,
      ],
    },
    {
      display: "flex",
      flexDirection: "column",
      alignItems: "center",
      justifyContent: "center",
    },
  );
}
// The shorter names the panels use.
export {
  InspectorRow as Row,
  NumberField as NumField,
  PopUpButton as SelectField,
  Toggle as ToggleField,
  ColourWell as ColorField,
  SegmentedControl as Segmented,
  DisclosureGroup as Disclosure,
};
// Design decision: the colour picker is
// specified in panels/inspector.md §7 (host-provided popover); Toggle and Checkbox
// sit at the leading edge of the value column; tree indentation follows the
// system outline default until pm-design adds metrics.tree_indent (follow-up F2).

/** Additive metadata uses the frozen six-op contract; primitive schemas stay unchanged. */
function kitMetadata(
  props: { metadata?: Record<string, Json> },
  value: Record<string, Json>,
): Record<string, Json> {
  const previous = props.metadata?.pmKit;
  return {
    ...props.metadata,
    pmKit: {
      ...(previous && typeof previous === "object" && !Array.isArray(previous)
        ? previous
        : {}),
      ...value,
    },
  };
}
/** The shell verifies this declaration against its actual Settings window. */
export function SettingsRoot(props: Common) {
  return h("div", {
    ...props,
    role: "group",
    metadata: { ...props.metadata, hostWindow: "settings" },
  });
}
export interface SliderProps extends Bound<number> {
  min: number;
  max: number;
  step?: number;
  /** A logarithmic track (brightness, size): equal moves multiply the value. */
  log?: boolean;
  unit?: string;
}
/** A native NSSlider for a bounded value. It changes once per pull (one
 * Undo) and steps with the arrow keys; VoiceOver reads the value itself. */
export function Slider(props: SliderProps) {
  const { log, ...rest } = props;
  return field(
    "slider",
    "slider",
    "input",
    {
      ...rest,
      metadata: kitMetadata(props, { log: !!log }),
    },
    { ...target, width: token("metrics.value_column") },
  );
}
export interface ColorWheelProps extends SurfaceProps {
  label: string;
  /** A grouped binding over the wheel's red, green and blue rows. */
  binding: string;
  /** Red, green and blue as the parameters hold them. */
  value: [number, number, number];
  /** Where the channels are neutral: 0 (lift, gamma, offset) or 1 (gain). */
  neutral: number;
  min: number;
  max: number;
  /** The wheel's master and its limits: shown on the wheel's bezel, so the
   * wheel and its master read as one instrument. With its `binding`, the
   * host draws the master as a strip under the wheel (the bezel's
   * material, its number beside it) that a drag sets. */
  master?: { value: number; min: number; max: number; binding?: string };
}
/** A colour wheel (drawn by the host): dragging the puck pushes red, green
 * and blue together, keeping their brightness, in one Undo step; Option
 * drags finely; a double-click returns the wheel to neutral. */
export function ColorWheel(props: ColorWheelProps) {
  const { neutral, min, max, master, ...rest } = props;
  return kit(
    "color-wheel",
    "div",
    {
      ...rest,
      control: "color-wheel",
      metadata: kitMetadata(props, {
        neutral,
        min,
        max,
        ...(master
          ? {
              master: master.value,
              masterMin: master.min,
              masterMax: master.max,
              ...(master.binding ? { masterBinding: master.binding } : {}),
            }
          : {}),
      }),
    },
    // Across its group; the host makes it as tall as it is wide, between
    // the least and greatest wheel (past the greatest, centred).
    {
      minWidth: token("metrics.grade_wheel"),
      minHeight: token("metrics.grade_wheel"),
    },
  );
}
export interface PointPadProps extends SurfaceProps {
  label: string;
  /** A grouped binding over the point's X and Y rows. */
  binding: string;
  /** X and Y as the parameters hold them. */
  value: [number, number];
  /** The point's bounds: X then Y. */
  min: [number, number];
  max: [number, number];
}
/** v1's point pad (drawn by the host): a 2D area whose dot is the point; a
 * press places it there and dragging moves it (X and Y in one Undo step); a
 * double-click returns it to the middle. Its X and Y fields stay beside it
 * for exact values and the keyboard. */
export function PointPad(props: PointPadProps) {
  const { min, max, ...rest } = props;
  return kit(
    "point-pad",
    "div",
    {
      ...rest,
      control: "point-pad",
      metadata: kitMetadata(props, {
        minX: min[0],
        maxX: max[0],
        minY: min[1],
        maxY: max[1],
      }),
    },
    // As wide as its row lets it; the host makes it two controls tall.
    { flexGrow: 1, minWidth: token("metrics.hit") },
  );
}
export interface GradientBarProps extends SurfaceProps {
  label: string;
  /** The gradient's ends as the parameters hold them. */
  start: string;
  end: string;
  /** The midpoint's binding and value, when the gradient has one. */
  binding?: string;
  value?: number;
  min?: number;
  max?: number;
}
/** v1's gradient bar (drawn by the host): start to end colour, and when the
 * gradient has a midpoint a diamond on it: a press puts it there and
 * dragging moves it (one Undo step); a double-click returns it to the
 * middle. */
export function GradientBar(props: GradientBarProps) {
  const { start, end, min, max, ...rest } = props;
  return kit(
    "gradient-bar",
    "div",
    {
      ...rest,
      control: "gradient-bar",
      metadata: kitMetadata(props, {
        start,
        end,
        ...(min !== undefined ? { min } : {}),
        ...(max !== undefined ? { max } : {}),
      }),
    },
    { flexGrow: 1, minWidth: token("metrics.hit") },
  );
}
/** A colour stop: its place along the ramp (0 to 1), and red, green, blue
 * and opacity (0 to 1 each). */
export type RampStop = {
  position: number;
  color: [number, number, number, number];
};
export interface RampEditorProps extends SurfaceProps {
  label: string;
  /** The binding that holds every stop. Each stop's own colour is
   * `<binding>#stop:<index>:color`. */
  binding: string;
  value: RampStop[];
  /** 0 perceptual, 1 RGB, 2 smooth, 3 steps. */
  blend?: number;
  /** The picked stop. A press sends the stop it lands on as `input`. */
  picked: number;
}
/** A colour ramp (drawn by the host): the ramp as it renders, its stops
 * under it. A press places a stop, a drag moves one (Shift snaps, Option is
 * fine), a drag away takes it off, a double-click opens its colour. */
export function RampEditor(props: RampEditorProps) {
  const { blend = 0, picked, ...rest } = props;
  return kit(
    "ramp-editor",
    "div",
    {
      ...rest,
      control: "ramp-editor",
      metadata: kitMetadata(props, { blend, picked }),
    },
    { flexGrow: 1, minWidth: token("metrics.hit") },
  );
}
export interface CurveEditorProps extends SurfaceProps {
  label: string;
  /** A grouped binding over the curve's point count and every point. */
  binding: string;
  /** `[count, x0, y0, x1, y1, …]` as the parameters hold them. */
  value: number[];
  /** 0 Master, 1 Red, 2 Green, 3 Blue: the curve's ink. */
  channel: number;
}
/** A curve editor (drawn by the host): a press adds a point, a drag moves
 * one, dragging one well off the graph removes it, a double-click returns
 * the curve to a straight line; each gesture is one Undo step. */
export function CurveEditor(props: CurveEditorProps) {
  const { channel, ...rest } = props;
  return kit(
    "curve-editor",
    "div",
    {
      ...rest,
      control: "curve-editor",
      metadata: kitMetadata(props, { channel }),
    },
    // Across its group; the host makes it as tall as it is wide, between
    // the least and greatest graph.
    {
      minHeight: token("metrics.curve_editor"),
    },
  );
}
export interface EaseCurveProps extends SurfaceProps {
  label: string;
  /** A local field binding (the panel owns the curve). */
  binding: string;
  /** `[x1, y1, x2, y2]`: the outgoing handle, then the incoming one. */
  value: number[];
}
/** An easing curve editor (drawn by the host): a cubic Bézier from rest to
 * rest with its two direction handles. Dragging a handle sends `change` with
 * the four numbers on every move (Option drags finely, Shift snaps to a
 * twentieth); a preview dot runs the curve after it changes. */
export function EaseCurve(props: EaseCurveProps) {
  return kit(
    "ease-curve",
    "div",
    {
      ...props,
      control: "ease-curve",
      metadata: kitMetadata(props, {}),
    },
    // Across its group; the host makes it a little taller than wide.
    {
      minWidth: token("metrics.hit"),
      minHeight: token("metrics.curve_editor"),
    },
  );
}
/** A drawing of an easing curve `[x1, y1, x2, y2]` (a preset's thumbnail):
 * not a control; a press goes to what holds it. */
export function EaseThumbnail(
  props: SurfaceProps & { label: string; value: number[] },
) {
  return kit("ease-thumbnail", "div", {
    ...props,
    metadata: kitMetadata(props, {}),
  });
}
export function Switch(
  props: Omit<Bound<boolean>, "binding"> &
    ({ binding: string } | { binding?: undefined; disabled: true }),
) {
  return field(
    "switch",
    "toggle",
    "button",
    {
      ...props,
      role: "switch",
      "aria-checked": props.value,
    },
    { ...text, ...target },
  );
}
type SecureProps = Omit<
  Common,
  "value" | "control" | "onInput" | "onChange" | "children"
> & { binding: string };
export function SecureField(props: SecureProps) {
  for (const key of ["value", "control", "onInput", "onChange", "children"])
    if (key in props)
      throw new TypeError(
        "SecureField accepts only a native binding, never secret text or input callbacks",
      );
  return kit(
    "secure-field",
    "div",
    { ...props, tabIndex: props.tabIndex ?? 0 },
    well,
  );
}
export function FormGroup(
  props: Omit<Common, "label" | "title"> & {
    title?: string;
    label?: string;
    muted?: boolean;
  },
) {
  const { title, children, muted, ...rest } = props;
  return h("div", { role: "group", label: props.label ?? title }, [
    title
      ? h(
          "text",
          {
            role: "heading",
            // A quiet label over its card, on the rows' text column.
            style: {
              color: token(muted ? "colors.muted" : "colors.secondary"),
              fontSize: token("typography.label"),
              fontWeight: token("typography.medium_weight"),
              paddingLeft: token("metrics.inset"),
              marginBottom: token("metrics.gap"),
            },
          },
          title,
        )
      : null,
    kit("form-group", "div", {
      ...rest,
      role: "group",
      label: props.label ?? title,
      children,
    }),
  ]);
}
export function FormRow(
  props: Omit<Common, "control"> & {
    detail?: string;
    control: ComponentChildren;
  },
) {
  const { label, detail, control, ...rest } = props;
  return kit(
    "form-row",
    "div",
    {
      ...rest,
      role: "group",
      label,
      children: [
        // Title over its description on the left; the control trails,
        // centred on the pair (Settings-sheet anatomy).
        h(
          "div",
          {
            "data-pm-slot": "label",
            style: {
              display: "flex",
              flexDirection: "column",
              flexGrow: 1,
              gap: token("metrics.border"),
            },
          },
          [
            h(
              "text",
              { style: { ...text, fontSize: token("typography.title") } },
              label,
            ),
            detail
              ? h(
                  "text",
                  {
                    style: {
                      color: token("colors.muted"),
                      fontSize: token("typography.label"),
                    },
                  },
                  detail,
                )
              : null,
          ],
        ),
        h(
          "div",
          {
            "data-pm-slot": "control",
            style: { display: "flex", flexShrink: 0, alignItems: "center" },
          },
          control,
        ),
      ],
    },
    {
      display: "flex",
      flexDirection: "row",
      alignItems: "center",
      justifyContent: "space-between",
      gap: token("metrics.inset"),
      minHeight: token("metrics.form_row"),
      paddingLeft: token("metrics.inset"),
      paddingRight: token("metrics.inset"),
      paddingTop: token("metrics.gap"),
      paddingBottom: token("metrics.gap"),
    },
  );
}
export function PushButton(
  props: Omit<Common, "role"> & { role?: "normal" | "default" | "destructive" },
) {
  const { role, ...rest } = props;
  return kit(
    "push-button",
    "button",
    {
      ...rest,
      metadata: kitMetadata(props, { buttonRole: role ?? "normal" }),
      children: props.children ?? props.label,
    },
    { ...text, ...target, height: token("metrics.control") },
  );
}
export function ColourPopover(
  props: Common & {
    anchor: number;
    binding: string;
    open: boolean;
    fill?: boolean;
    onClose: (cancel: boolean) => void;
  },
) {
  const { open, fill, onClose, ...rest } = props;
  if (!open) return null;
  return kit(
    "colour-popover",
    "anchored",
    {
      ...rest,
      role: "dialog",
      focusScope: true,
      "data-pm-dismiss-outside": true,
      "data-pm-live-edit": true,
      metadata: kitMetadata(props, { fill: !!fill, nativeColourPicker: true }),
      preventDefault: { keydown: ["Escape"] },
      onKeyDown: (event: SurfaceEvent) => {
        if (event.key === "Escape") {
          event.stopPropagation();
          onClose(true);
        } else props.onKeyDown?.(event);
      },
    },
    {
      width: token("metrics.popover_width"),
      background: token("colors.floating"),
    },
  );
}
export type GizmoKind =
  | "transform"
  | "rotation"
  | "anchor"
  | "path-vertex"
  | "tangent";
export function ViewerGizmo(
  props: Omit<Common, "selected"> & {
    kind: GizmoKind;
    selected?: boolean;
    position: { x: number; y: number };
  },
) {
  const { kind, selected, position, ...rest } = props;
  if (!Number.isFinite(position.x) || !Number.isFinite(position.y))
    throw new RangeError("Gizmo position must be finite");
  return kit(
    "viewer-gizmo",
    "button",
    {
      ...rest,
      metadata: kitMetadata(props, { kind, selected: !!selected, position }),
    },
    target,
  );
}
export interface ViewerProps extends SurfaceProps {
  /** "contain" (default) shows the whole composition; "cover" fills the slot
   * and crops. */
  fit?: "contain" | "cover";
  /** Room left around the composition, in points (contain only). */
  inset?: number;
  /** The viewer's own handles, comments and extension overlays over the
   * picture (default). False shows the picture alone. */
  tools?: boolean;
}
/** The live composition, wherever a panel wants it: the engine draws it, with
 * the same playback, quality, zoom and selection as the built-in viewer.
 * The panel's background shows around it, and children draw over it.
 * A window has one picture: the built-in viewer keeps it while it shows,
 * otherwise the first `Viewer` has it. */
export function Viewer({
  fit = "contain",
  inset = 0,
  tools = true,
  children,
  style,
  ...props
}: ViewerProps) {
  if (!Number.isFinite(inset) || inset < 0)
    throw new RangeError(
      "Viewer inset must be a finite number of points, 0 or more",
    );
  const fill = { position: "absolute", inset: "fill" } as const;
  const surface = (id: string, label: string) =>
    h("canvas", { id, key: id, surface: id, label, style: fill });
  return h(
    "div",
    {
      ...props,
      style: {
        position: "relative",
        flexGrow: 1,
        minHeight: 0,
        overflow: "hidden",
        ...style,
      },
    },
    h("canvas", {
      key: "viewer.picture",
      surface: "viewer.picture",
      label: "Composition",
      metadata: { fit, inset, ...(tools ? {} : { tools }) },
      style: { ...fill, borderRadius: style?.borderRadius },
    }),
    tools && [
      surface("viewer.overlays", "Extension overlays"),
      surface("viewer.gizmos", "Transform gizmos"),
      surface("viewer.comments", "Comments"),
    ],
    children,
  );
}
export interface PanelProps extends Omit<SurfaceProps, "id"> {
  /** A panel of the editor: "timeline", "inspector" (Properties), "assets"
   * (Project), "fxbrowser" (Effects), "agent", "mixer", "scopes"…, or an
   * installed extension's id. */
  id: string;
  /** Its own header, with its title, buttons and menus, above it (default). */
  header?: boolean;
}
/** One of Powermove's real panels inside the interface that has the window:
 * the same timeline, Properties or Agent as in the docks, wherever and as
 * large as `style` puts it. Each once per window. "viewer" is `Viewer`;
 * Settings has a window of its own. */
export function Panel({
  id,
  header = true,
  style,
  children,
  ...props
}: PanelProps) {
  const place = {
    position: "relative",
    flexGrow: 1,
    minWidth: 0,
    minHeight: 0,
    overflow: "hidden",
    ...style,
  } as const;
  if (id === "viewer") return h(Viewer, { ...props, style: place }, children);
  if (id.toLowerCase() === "settings")
    throw new RangeError(
      'Settings opens in its own window: run the command "settings"',
    );
  return h(
    "div",
    { ...props, id: `slot:${id}`, style: place },
    h("canvas", {
      id: `panel.slot:${id}`,
      key: id,
      surface: "panel.slot",
      label: id,
      metadata: { panel: id, header },
      style: { position: "absolute", inset: "fill" },
    }),
    children,
  );
}
export function ViewerOverlay(props: Common) {
  return kit("viewer-overlay", "div", { ...props, role: "group" });
}
export function Banner(
  props: Common & {
    severity?: "info" | "warning" | "error";
    placement?: "viewer" | "inline";
    symbol: string;
    action?: ComponentChildren;
    onDismiss?: () => void;
  },
) {
  const {
    severity = "info",
    placement = "viewer",
    symbol,
    action,
    onDismiss,
    ...rest
  } = props;
  return kit("banner", "div", {
    ...rest,
    role: "status",
    metadata: kitMetadata(props, {
      severity,
      placement,
      symbol,
      hasAction: !!action,
    }),
    children: [
      h("div", {
        "data-pm-slot": "symbol",
        metadata: { pmKit: { symbol, decorative: true } },
      }),
      h("text", { style: text }, props.label),
      action,
      action && onDismiss
        ? h("button", {
            label: "Dismiss",
            title: "Dismiss",
            onClick: onDismiss,
            metadata: { pmKit: { symbol: "xmark" } },
            style: {
              ...target,
              color: token("colors.secondary"),
              symbolSize: token("metrics.symbol_inline"),
            },
          })
        : null,
    ],
  });
}
export { ColourWell as ColorWell, ColourPopover as ColorPopover };
