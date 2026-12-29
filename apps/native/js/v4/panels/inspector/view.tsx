import { EffectControls } from "../effect-controls/panel";
import type { EffectsController } from "../effect-controls/controller";
import { useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { Fragment, type ComponentChildren } from "preact";
import {
  Cell,
  Checkbox,
  ColourWell,
  DisclosureGroup,
  EaseCurve,
  EmptyState,
  GradientBar,
  InspectorRow as KitRow,
  PropertyFields,
  keyframeSymbol,
  NumberField,
  Slider,
  PopoverAnchor,
  PopUpButton,
  SegmentedControl,
  TextField,
  ToolbarItem,
  TreeItem,
  Column,
  Columns,
  Cut,
  Section as RuledSection,
  type Mark,
  token,
} from "../../src/components";
import type { SurfaceProps } from "../../src/jsx-runtime";
import type { Json, SurfaceEvent } from "../../src/protocol";
import type {
  Alignment,
  AudioEffectCard,
  Finish,
  Binding,
  InspectorSectionSlot,
  MenuItem,
  MorphShape,
  PartsSectionData,
  ModelPartItem,
  Row,
  RowAction,
  Section,
  SectionAction,
  ToolState,
  VectorAction,
  VectorAnimator,
} from "./contracts";
import { keepingOpacity, split, withOpacity } from "./colour";
import { CommentsList, commenting } from "./comments";
import {
  arrange,
  axesOf,
  compose,
  prefixOf,
  type Line,
  type Part,
  type Power,
  type LineAction,
  type Slot,
} from "./layout";
import { InspectorSession } from "./session";

const well = {
  background: token("colors.field"),
  borderRadius: token("metrics.inner_radius"),
};
const menuWell = {
  color: token("colors.text"),
  fontSize: token("typography.body"),
};
/** What a well that opens a menu shows: its value, then the pop-up's
 * chevrons at the trailing end. */
function menuValue(value: string | null) {
  return [
    <text
      key="value"
      style={{
        flexGrow: 1,
        overflow: "hidden",
        textOverflow: "ellipsis",
        whiteSpace: "nowrap",
      }}
    >
      {value ?? ""}
    </text>,
    <text
      key="chevrons"
      attr={{ symbol: "chevron.up.chevron.down" }}
      style={{
        color: token("colors.text"),
        symbolSize: token("metrics.symbol_inline"),
      }}
    />,
  ];
}
const problem = {
  color: token("colors.danger"),
  fontSize: token("typography.minimum"),
};
const column = { display: "flex", flexDirection: "column" };
/** What the wells under it are called. */
const nameStyle = {
  color: token("colors.secondary"),
  fontSize: token("typography.label"),
  overflow: "hidden",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
};
/** A named property on the panel's grid. */
const InspectorRow = (props: Parameters<typeof KitRow>[0]) => (
  <KitRow columns {...props} />
);
/** An icon in a heading or at a well's end. */
const glyph = { symbolSize: token("metrics.symbol_inline") };
/** A colour's opacity, at the end of its well. */
const percentField = { flexGrow: 0, width: token("metrics.percent_field") };
/** One of the icons that share a well equally. */
const share = {
  ...glyph,
  flexGrow: 1,
  color: token("colors.secondary"),
};
const horizontal = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
};
const sectionActions: Partial<Record<SectionAction, string>> = {
  mask: "Add Mask",
  animator: "Add Text Animator",
  "release-precomp": "Release Pre-comp",
  "refresh-fonts": "Refresh Fonts",
  "time-remap": "Time Remap",
  "freeze-frame": "Freeze Frame",
  reverse: "Reverse",
  "remove-transition": "Remove Transition",
  "fit-frame": "Fit to Frame",
  "fill-frame": "Fill Frame",
  "centre-frame": "Centre in Frame",
};
const sectionSymbols: Partial<Record<SectionAction, string>> = {
  "refresh-fonts": "arrow.clockwise",
  mask: "plus",
  animator: "plus",
  // Time's three share the heading row: short words, no glyph, so they fit
  // beside "Time" in a narrow panel (their labels keep the full names).
  "time-remap": "",
  "freeze-frame": "",
  reverse: "",
  "remove-transition": "",
  "fit-frame": "",
  "fill-frame": "",
  "centre-frame": "",
};
/** What a heading action says; one with a glyph shows only that. */
const sectionShort: Partial<Record<SectionAction, string>> = {
  "release-precomp": "Release",
  "time-remap": "Remap",
  "freeze-frame": "Freeze",
  reverse: "Reverse",
  "remove-transition": "Remove",
  "fit-frame": "Fit",
  "fill-frame": "Fill",
  "centre-frame": "Centre",
};
export const alignmentButtons: {
  id: Alignment;
  label: string;
  symbol: string;
}[] = [
  { id: "left", label: "Align Left", symbol: "align.horizontal.left" },
  {
    id: "hcenter",
    label: "Align Horizontal Centres",
    symbol: "align.horizontal.center",
  },
  { id: "right", label: "Align Right", symbol: "align.horizontal.right" },
  { id: "top", label: "Align Top", symbol: "align.vertical.top" },
  {
    id: "vcenter",
    label: "Align Vertical Centres",
    symbol: "align.vertical.center",
  },
  { id: "bottom", label: "Align Bottom", symbol: "align.vertical.bottom" },
];
/** Evenly space the anchors of three or more selected layers. */
export const distributeButtons: {
  id: "horizontal" | "vertical";
  label: string;
  symbol: string;
}[] = [
  {
    id: "horizontal",
    label: "Distribute Horizontally",
    symbol: "distribute.horizontal.center",
  },
  {
    id: "vertical",
    label: "Distribute Vertically",
    symbol: "distribute.vertical.center",
  },
];
export { rowMenu } from "./property-menu";
import { rowMenu } from "./property-menu";

function activate(event: SurfaceEvent, run: () => void) {
  if (event.key === "Enter" || event.key === " ") {
    event.stopPropagation();
    run();
  }
}
/** Keyboard callbacks are for v4 semantic buttons only. Native bound fields are
 * driven by Rust Controls/Bindings; duplicating their key routes here edits twice.
 */
function Action(props: {
  key?: string;
  id: string;
  label: string;
  disabled?: boolean;
  active?: boolean;
  onActivate: (event: SurfaceEvent) => void;
  value?: string;
  children?: ComponentChildren;
  tooltip?: string;
  symbol?: string;
  tabIndex?: number;
  style?: SurfaceProps["style"];
  onFocus?: SurfaceProps["onFocus"];
  onBlur?: SurfaceProps["onBlur"];
  onPointerEnter?: SurfaceProps["onPointerEnter"];
  onPointerLeave?: SurfaceProps["onPointerLeave"];
  /** It opens a menu: VoiceOver says so, and the menu hangs from it. */
  menu?: boolean;
  "aria-haspopup"?: "dialog";
  /** Shown only while the pointer is over its well or heading. */
  hover?: boolean;
}) {
  const { onActivate, tooltip, symbol, menu, hover, ...rest } = props;
  return (
    <ToolbarItem
      {...rest}
      {...(menu ? { "aria-haspopup": "menu" } : {})}
      metadata={{
        ...(hover ? { hoverOnly: true } : {}),
        symbol:
          symbol ??
          (props.id === "inspector:add-effect"
            ? "wand.and.rays"
            : props.id.startsWith("key:")
              ? "stopwatch"
              : ""),
      }}
      title={tooltip ?? props.label}
      onClick={(event) => {
        if (!props.disabled) onActivate(event);
      }}
      preventDefault={{ keydown: ["Enter", " "] }}
      onKeyDown={(event) => {
        if (!props.disabled) activate(event, () => onActivate(event));
      }}
    />
  );
}
const alignments = {
  x: alignmentButtons.slice(0, 3),
  y: alignmentButtons.slice(3),
};
/** The ways to line a layer up across or down, one well of three. The arrow
 * keys go through them. */
function AlignActions({
  way,
  session,
  bare,
}: {
  way: "x" | "y";
  /** In a heading: the icons alone, with no well around them. */
  bare?: boolean;
  session: InspectorSession;
}) {
  const [focused, setFocused] = useState(0);
  const [focusRequest, setFocusRequest] = useState<string>();
  const target = session.inspect().target;
  if (target.kind !== "layers") return null;
  const buttons = alignments[way];
  return (
    <ActionWell
      bare={bare}
      label={way === "x" ? "Align Across" : "Align Down"}
      focusRequest={focusRequest}
      preventDefault={{ keydown: ["ArrowLeft", "ArrowRight"] }}
      onKeyDown={(event) => {
        if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
        event.stopPropagation();
        const next =
          (focused + (event.key === "ArrowLeft" ? -1 : 1) + buttons.length) %
          buttons.length;
        setFocused(next);
        setFocusRequest(`align:${buttons[next].id}`);
      }}
    >
      {buttons.map((button, index) => (
        <Action
          key={button.id}
          id={`align:${button.id}`}
          label={button.label}
          tooltip={`${button.label}\nAnchor points · ${target.count === 1 ? "To composition" : "To selection"}`}
          symbol={button.symbol}
          style={bare ? { ...glyph, symbolSize: token("metrics.symbol_panel"), color: token("colors.secondary") } : share}
          disabled={target.first.locked && target.count === 1}
          tabIndex={focused === index ? 0 : -1}
          onActivate={() =>
            session.send({ type: "align", alignment: button.id })
          }
        />
      ))}
    </ActionWell>
  );
}
/** Evenly spaced anchors, the outermost staying put: for three or more
 * selected layers. */
function DistributeActions({ session }: { session: InspectorSession }) {
  return (
    <ActionWell label="Distribute">
      {distributeButtons.map((button) => (
        <Action
          key={button.id}
          id={`distribute:${button.id}`}
          label={button.label}
          tooltip={`${button.label}\nEvenly space anchor points`}
          symbol={button.symbol}
          style={share}
          onActivate={() =>
            session.send({ type: "distribute", axis: button.id })
          }
        />
      ))}
    </ActionWell>
  );
}
const anchorLabels = [
  ["Top Left", "Top Center", "Top Right"],
  ["Middle Left", "Center", "Middle Right"],
  ["Bottom Left", "Bottom Center", "Bottom Right"],
];
const anchorSteps = [0, 1, 2] as const;

function AnchorPicker({
  axis,
  session,
  disabled,
}: {
  key: string;
  axis: number;
  session: InspectorSession;
  disabled: boolean;
}) {
  const [anchor, setAnchor] = useState<number>();
  const close = () => setAnchor(undefined);
  // Only measure the selected layers while the grid is open. A new
  // publication (including scrubbing or undo) can change the current cell.
  const snapshot = session.inspect();
  const preset = useMemo(
    () => (anchor !== undefined && !disabled ? session.anchorPreset() : null),
    [anchor, disabled, session, snapshot],
  );
  return (
    <>
      <Action
        id={`anchor-presets:${axis}`}
        label="Quick Set Anchor Point"
        aria-haspopup="dialog"
        symbol="scope"
        disabled={disabled}
        active={anchor !== undefined}
        style={{ symbolSize: token("metrics.symbol_inline") }}
        onActivate={(event) =>
          anchor === undefined ? setAnchor(event.currentTarget) : close()
        }
      />
      {anchor !== undefined && !disabled && (
        <PopoverAnchor
          id="anchor-grid"
          label="Set Anchor Point"
          anchor={anchor}
          open
          onClose={close}
          focusRequest={preset ? `anchor-preset:${preset[0]}:${preset[1]}` : "anchor-preset:1:1"}
          style={{
            ...column,
            width: token("metrics.label_column"),
            height: token("metrics.label_column"),
            padding: token("space.xs"),
            gap: 0,
          }}
        >
          {anchorSteps.map((y) => (
            <div key={y} style={{ ...horizontal, flexGrow: 1 }}>
              {anchorSteps.map((x) => {
                const id = `anchor-preset:${x}:${y}`;
                const label = anchorLabels[y][x];
                const selected = preset?.[0] === x && preset[1] === y;
                return (
                  <Action
                    key={id}
                    id={id}
                    label={label}
                    active={selected}
                    style={{
                      flexGrow: 1,
                      height: "100%",
                      alignItems: "center",
                      justifyContent: "center",
                      color: token("colors.accent_text"),
                    }}
                    onActivate={() => {
                      close();
                      session.send({
                        type: "anchor-preset",
                        row: "anchor",
                        x,
                        y,
                      });
                    }}
                  >
                    <div
                      role="presentation"
                      style={{
                        width: token("space.md"),
                        height: token("space.md"),
                        borderWidth: token("metrics.border"),
                        borderRadius: token("space.hair"),
                        borderColor: token("colors.accent_text"),
                        ...(selected ? { background: token("colors.accent_text") } : {}),
                      }}
                    />
                  </Action>
                );
              })}
            </div>
          ))}
        </PopoverAnchor>
      )}
    </>
  );
}

function Field({
  row,
  session,
  axis: only,
}: {
  row: Row;
  session: InspectorSession;
  /** The one axis this well holds. A value without its name beside it says
   * what it is by the mark in its well. */
  axis?: number;
  key?: string;
}) {
  const control = row.control;
  const blocked = !!row.disabled || !!row.locked;
  const target = session.inspect().target;
  const disabled = (binding: Binding, local?: boolean) =>
    blocked || local || !session.ready(binding.handle);
  const fields =
    control.kind === "number" || control.kind === "point" ? control.axes : null;
  const common = { id: `value:${row.id}`, label: row.label, disabled: blocked };
  const style: NonNullable<SurfaceProps["style"]> = row.expression
    ? { color: token("colors.accent_text") }
    : {};
  if (fields)
    return (
      <>
        {row.id === "anchor" && fields.length > 2 && target.kind === "layers" && (
          <AnchorPicker
            key={target.key}
            axis={only ?? 0}
            session={session}
            disabled={blocked}
          />
        )}
        {fields.map((axis, index) =>
          only !== undefined && index !== only ? null : (
            <NumberField
              key={axis.axis ?? index}
              id={`value:${row.id}:${axis.axis ?? index}`}
              label={axis.axis ? `${row.label} ${axis.axis}` : row.label}
              binding={axis.binding.handle}
              value={axis.value}
              mixed={axis.mixed}
              disabled={disabled(axis.binding, axis.disabled)}
              unit={axis.unit}
              // Beside its mark, pixels go undrawn.
              quietUnit={only !== undefined && axis.unit === "px"}
              // The one field beside Rotation needs no angle mark.
              prefix={only === undefined || row.id === "rotation" || (row.id === "anchor" && fields.length > 2) ? undefined : prefixOf(row, index)}
              step={axis.step}
              precision={axis.precision}
              min={axis.min}
              max={axis.max}
              // How much of the layer shows reads as a bar in its well.
              metadata={
                row.id === "opacity" && !axis.mixed ? { level: true } : undefined
              }
              style={style}
            />
          ),
        )}
        {control.kind === "point" ? (
          <Action
            id={`pad:${row.id}`}
            label={`${row.label} Pad`}
            symbol="scope"
            style={glyph}
            disabled={blocked}
            onActivate={(event) =>
              session.nativeRequest({
                type: "point-pad",
                row: row.id,
                anchor: event.currentTarget,
              })
            }
          />
        ) : null}
      </>
    );
  // Narrow the number/point union explicitly for strict TypeScript.
  if ("axes" in control) return null;
  if (control.kind === "status")
    return (
      <text
        style={{
          color: token("colors.muted"),
          fontSize: token(
            row.pathNavigation ? "typography.minimum" : "typography.label",
          ),
          ...(row.pathNavigation ? { whiteSpace: "nowrap" } : {}),
        }}
      >
        {control.value}
      </text>
    );
  if (control.kind === "gradient")
    return (
      <GradientBar label={row.label} start={control.start} end={control.end} />
    );
  const bound = {
    ...common,
    binding: control.binding.handle,
    mixed: control.mixed,
    disabled: disabled(control.binding, control.disabled),
    style,
  };
  switch (control.kind) {
    case "text":
      return (
        <TextField
          {...bound}
          value={control.value}
          multiline={control.multiline}
        />
      );
    case "choice": {
      const autoMatching =
        row.id === "vector-control.morph.matching" &&
        control.value === "auto" &&
        !control.mixed;
      const matchingOption = autoMatching
        ? control.options.find(
            (option) => typeof option !== "string" && option.v === "auto",
          )
        : undefined;
      return (
        <PopUpButton
          {...bound}
          display={autoMatching ? "Auto" : undefined}
          title={
            typeof matchingOption === "string"
              ? undefined
              : matchingOption?.label
          }
          value={control.value}
          options={control.options}
          rows={control.rows}
        />
      );
    }
    case "font":
      // Font search/menu is a host request, never substitute an ordinary menu.
      return (
        <Action
          {...common}
          disabled={bound.disabled}
          // It opens a menu: the value in the text ink and the pop-up's
          // chevrons at the well's trailing end.
          style={menuWell}
          menu
          children={menuValue(
            typeof control.value === "string" && control.value
              ? control.value
              : null,
          )}
          onActivate={(event) =>
            session.nativeRequest({
              type: "font-menu",
              row: row.id,
              anchor: event.currentTarget,
              current:
                typeof control.value === "string" ? control.value : undefined,
            })
          }
        />
      );
    case "toggle":
      return <Checkbox {...bound} value={control.value} />;
    case "colour":
      return (
        <>
          <ColourWell {...bound} value={control.value} />
          {control.hexBinding && control.hex !== undefined ? (
            <TextField
              id={`hex:${row.id}`}
              label={`${row.label} Hex`}
              binding={control.hexBinding.handle}
              value={control.hex}
              disabled={disabled(control.hexBinding)}
              style={{ fontVariantNumeric: "tabular-nums" }}
            />
          ) : null}
          {control.opacityBinding && control.opacity !== undefined ? (
            <>
              {/* On the colour's side, so the opacity keeps its place. */}
              <KeyframeMark row={row} session={session} />
              <Cut />
              <NumberField
                id={`opacity:${row.id}`}
                label={`${row.label} Opacity`}
                binding={control.opacityBinding.handle}
                value={control.opacity}
                disabled={disabled(control.opacityBinding)}
                unit="%"
                step={1}
                precision={0}
                min={0}
                max={100}
                style={percentField}
              />
            </>
          ) : null}
        </>
      );
    case "fill":
      // API-GAP I2: no kit Fill recipe; preserve structured gradient
      // data in the model and use a neutral host-popover trigger, never flatten.
      return (
        <Action
          {...common}
          disabled={bound.disabled}
          style={menuWell}
          children={menuValue(control.description)}
          onActivate={(event) =>
            session.nativeRequest({
              type: "fill-popover",
              row: row.id,
              anchor: event.currentTarget,
            })
          }
        />
      );
    case "segmented":
      return (
        <SegmentedControl
          {...common}
          disabled={bound.disabled}
          mixed={control.mixed}
          value={control.value}
          options={control.options}
          onChange={(value) =>
            session.send({ type: "set-value", row: row.id, value })
          }
        />
      );
  }
}
function KeyframeMark({
  id,
  row,
  session,
  partTransform,
  compact,
  axis,
}: {
  id?: string;
  row: Row;
  session: InspectorSession;
  partTransform?: boolean;
  compact?: boolean;
  /** The one axis whose state it shows; a click keys the whole property. */
  axis?: number;
}) {
  const disabled = !!row.locked || !!row.disabled;
  const state =
    (axis === undefined ? undefined : axesOf(row)[axis]?.animation) ??
    row.animation;
  const keyValue =
    state === "key-at-playhead"
      ? "keyframe at playhead"
      : state === "animated"
        ? "animated"
        : "not animated";
  return row.animation ? (
    <Action
      id={id ?? `key:${row.id}${axis ? `:${axis}` : ""}`}
      label={`Keyframe, ${row.label}`}
      value={keyValue}
      disabled={disabled}
      hover={!compact && state === "static"}
      symbol={keyframeSymbol(state === "key-at-playhead")}
      style={{
        ...(compact
          ? {
              flexShrink: 0,
              minWidth: token("metrics.hit"),
              width: token("metrics.hit"),
            }
          : {}),
        symbolSize: token("metrics.symbol_panel"),
        color: token(state === "static" ? "colors.secondary" : "colors.accent_text"),
      }}
      // Option-click adds (or edits) an expression, as Option-click
      // on After Effects' stopwatch does (PM-502).
      onActivate={(event) =>
        event.altKey &&
        !partTransform &&
        !row.pathNavigation &&
        !row.pointPosition
          ? session.send({
              type: "row-action",
              row: row.id,
              action: "edit-expression",
            })
          : session.send({
              type: "key",
              row: row.id,
              removeAnimation: false,
            })
      }
    />
  ) : null;
}

/** Whether what edits the row stands in the row's own well, beside its
 * marks; a check, a fact or a track of segments has none. */
const inWell = (row: Row) =>
  !["toggle", "status", "segmented", "gradient"].includes(row.control.kind);

/** A colour with its opacity after it. */
const seenThrough = ({ control }: Row) =>
  control.kind === "colour" && !!control.opacityBinding;

/** What acts on the value from its well's end: the focus pick, then the
 * keyframe mark. A menu's well shows the mark only once it is animated, so
 * its chevrons never move; keying one starts from its own menu. */
function RowMarks({
  row,
  session,
  partTransform,
  axis,
}: {
  row: Row;
  session: InspectorSession;
  partTransform?: boolean;
  axis?: number;
}) {
  const menu = ["choice", "font", "fill", "segmented"].includes(
    row.control.kind,
  );
  return (
    <>
      {row.id === "camera.focusDistance" ? (
        <Action
          id="pick-focus"
          symbol="scope"
          label="Pick Focus Distance"
          tooltip="Click a surface in the viewer to focus there (Esc to cancel)"
          disabled={!!row.locked || !!row.disabled}
          style={glyph}
          onActivate={() =>
            session.send({
              type: "row-action",
              row: row.id,
              action: "pick-focus",
            })
          }
        />
      ) : null}
      {(menu && row.animation === "static") || seenThrough(row) ? null : (
        <KeyframeMark
          row={row}
          axis={axis}
          session={session}
          partTransform={partTransform}
        />
      )}
    </>
  );
}
/** One property in its well: its value and its marks, or a switch and its
 * name. The mark that starts an animation shows under the pointer. */
function Well({
  row,
  axis,
  session,
  partTransform,
}: {
  row: Row;
  axis?: number;
  session: InspectorSession;
  partTransform?: boolean;
  key?: string;
}) {
  const { control } = row;
  return (
    <Cell plain={!inWell(row)} metadata={{ hoverGroup: "rest" }}>
      <Field row={row} axis={axis} session={session} />
      {control.kind === "toggle" ? (
        <text
          title={row.label}
          onClick={() => {
            if (!row.locked && !row.disabled)
              session.send({
                type: "set-value",
                row: row.id,
                value: !control.value,
              });
          }}
          style={{
            color: token("colors.text"),
            fontSize: token("typography.label"),
            paddingLeft: token("metrics.gap"),
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}
        >
          {row.label}
        </text>
      ) : null}
      <RowMarks
        row={row}
        axis={axis}
        session={session}
        partTransform={partTransform}
      />
    </Cell>
  );
}
/** Several small actions sharing one well. */
function ActionWell({ bare, ...props }: SurfaceProps & { label: string; bare?: boolean }) {
  return (
    <div
      role="group"
      {...props}
      style={{
        ...horizontal,
        ...(bare ? { flexShrink: 0 } : { ...well, flexGrow: 1 }),
        height: token("metrics.field"),
      }}
    />
  );
}
/** What acts on several values at once. */
function ToolAction({
  tool: action,
  session,
}: {
  tool: LineAction;
  session: InspectorSession;
  key?: string;
}) {
  if ("link" in action) {
    const row = action.link;
    return (
      <Action
        id={`link:${row.id}`}
        // One glyph (the system has no slashed link: it drew nothing); its
        // ink says linked or not.
        symbol="link"
        label="Lock aspect ratio"
        tooltip={row.linked ? "Unlock Aspect Ratio" : "Lock Aspect Ratio"}
        value={row.linked ? "linked" : "not linked"}
        style={{
          ...glyph,
          color: token(row.linked ? "colors.text" : "colors.faint"),
        }}
        disabled={!!row.locked || !!row.disabled}
        onActivate={() =>
          session.send({ type: "row-action", row: row.id, action: "link" })
        }
      />
    );
  }
  const row = action.corners;
  const each = row.control.kind === "toggle" && row.control.value;
  return (
    <Action
      id={`value:${row.id}`}
      symbol="corners.each"
      label={row.label}
      tooltip={each ? "One Radius for All Corners" : "Set Each Corner"}
      value={each ? "on" : "off"}
      active={each}
      style={{
        ...glyph,
        color: token(each ? "colors.text" : "colors.secondary"),
      }}
      disabled={!!row.locked || !!row.disabled}
      onActivate={() =>
        session.send({ type: "set-value", row: row.id, value: !each })
      }
    />
  );
}
/** Adds what a section is about, or takes it away. */
function PowerAction({
  power,
  name,
  session,
}: {
  power: Power;
  name: string;
  session: InspectorSession;
}) {
  return (
    <Action
      id={`power:${power.row.id}`}
      label={`${power.on ? "Remove" : "Add"} ${name}`}
      value={power.on ? "on" : "off"}
      symbol={power.on ? "minus" : "plus"}
      style={glyph}
      disabled={!!power.row.locked}
      onActivate={() =>
        session.send({
          type: "set-value",
          row: power.row.id,
          value: power.set,
        })
      }
    />
  );
}
function requestRowMenu(
  event: SurfaceEvent,
  row: Row,
  session: InspectorSession,
  partTransform?: boolean,
) {
  if (
    event.button !== 2 ||
    row.pointPosition ||
    row.stepper ||
    row.id.startsWith("vector-control.") ||
    row.control.kind === "gradient"
  )
    return;
  session.nativeRequest({
    type: "row-menu",
    anchor: event.currentTarget,
    row: row.id,
    items: row.pathNavigation
      ? rowMenu(row)
          .filter(
            ({ action }) =>
              action === "add-key" ||
              action === "remove-animation" ||
              action === "show-graph" ||
              action.startsWith("ease:"),
          )
          .map((item) =>
            item.action === "show-graph"
              ? { ...item, label: "Edit Easing…" }
              : item,
          )
      : partTransform
        ? rowMenu(row).filter(
            ({ action }) =>
              action === "add-key" || action === "remove-animation",
          )
        : rowMenu(row),
  });
}
/** Under a row: its expression in the fixed-width face, as many lines as it
 * has, and what is wrong with it or with the value. A valid one says nothing. */
function RowDetail({
  row,
  session,
}: {
  row: Row;
  session: InspectorSession;
  key?: string;
}) {
  if (!row.expression && !row.error) return null;
  return (
    <div data-pm-slot="detail" style={column}>
      {row.expression ? (
        <TextField
          id={`expression:${row.id}`}
          label={`Expression for ${row.label}`}
          binding={row.expression.binding.handle}
          value={row.expression.source}
          multiline
          metadata={{ code: true }}
          disabled={
            !!row.locked ||
            !!row.disabled ||
            !session.ready(row.expression.binding.handle)
          }
        />
      ) : null}
      {row.expression?.error ? (
        <text role="status" style={problem}>
          {row.expression.error}
        </text>
      ) : null}
      {row.error ? (
        <text role="status" style={problem}>
          {row.error.kind === "number"
            ? "Enter a number."
            : `Enter a value from ${row.error.min} to ${row.error.max}.`}
        </text>
      ) : null}
    </div>
  );
}
function SlotView({
  slot,
  session,
  partTransform,
}: {
  slot: Slot;
  session: InspectorSession;
  partTransform?: boolean;
  key?: string;
}) {
  const { span } = slot;
  if ("align" in slot)
    return (
      <Column span={span}>
        <AlignActions way={slot.align} session={session} />
      </Column>
    );
  if ("distribute" in slot)
    return (
      <Column span={span}>
        <DistributeActions session={session} />
      </Column>
    );
  if ("flips" in slot)
    return (
      <Column span={span}>
        <ActionWell label="Flip">
          {(["horizontal", "vertical"] as const).map((axis) => (
            <Action
              key={axis}
              id={`flip:${axis}`}
              symbol={`flip.${axis}`}
              label={
                axis === "horizontal" ? "Flip Horizontal" : "Flip Vertical"
              }
              style={share}
              disabled={!!slot.flips.locked || !!slot.flips.disabled}
              onActivate={() => session.send({ type: "flip", axis })}
            />
          ))}
        </ActionWell>
      </Column>
    );
  if ("action" in slot) {
    const { id, label, value, disabled } = slot.action;
    const target = session.inspect().target;
    return (
      <Column span={span}>
        <ActionWell label={label}>
          <Action
            id={`vector:${id}`}
            label={label}
            disabled={
              disabled || (target.kind === "layers" && target.first.locked)
            }
            style={{
              flexGrow: 1,
              color: token("colors.text"),
              fontSize: token("typography.body"),
            }}
            onActivate={() =>
              session.send({ type: "vector-action", action: id, value })
            }
          >
            {label}
          </Action>
        </ActionWell>
      </Column>
    );
  }
  const { row, axis } = slot;
  const name = axis === undefined ? undefined : axesOf(row)[axis]?.axis;
  return (
    <Column
      id={`row:${row.id}${axis ? `:${axis}` : ""}`}
      role="group"
      label={row.label}
      title={
        row.locked
          ? "Locked layers can’t be edited."
          : name
            ? `${row.label} ${name}`
            : row.label
      }
      span={span}
      onPointerDown={(event) =>
        requestRowMenu(event, row, session, partTransform)
      }
    >
      <Well
        row={row}
        axis={axis ?? 0}
        session={session}
        partTransform={partTransform}
      />
    </Column>
  );
}
/** What the values under it are called, and what acts on all of them. */
function Name({
  name,
  children,
}: {
  name: string;
  children?: ComponentChildren;
}) {
  return (
    <Columns>
      <Column style={{ paddingBottom: token("space.hair") }}>
        <text style={{ ...nameStyle, flexGrow: 1 }}>{name}</text>
        {children ? <div data-pm-slot="names-action">{children}</div> : null}
      </Column>
    </Columns>
  );
}
/** One line of the panel's grid. */
function GridLine({
  line: { name, slots, action },
  session,
  partTransform,
}: {
  line: Extract<Line, { slots: Slot[] }>;
  session: InspectorSession;
  partTransform?: boolean;
  key?: string;
}) {
  const rows = new Set(
    slots.flatMap((slot) => ("row" in slot ? [slot.row] : [])),
  );
  return (
    <>
      {name ? (
        <Name name={name}>
          {action ? <ToolAction tool={action} session={session} /> : null}
        </Name>
      ) : null}
      <Columns>
        {slots.map((slot, index) => (
          <SlotView
            key={String(index)}
            slot={slot}
            session={session}
            partTransform={partTransform}
          />
        ))}
        {slots.length === 1 && slots[0].span !== 2 ? <Column /> : null}
      </Columns>
      {[...rows].map((row) => (
        <RowDetail key={row.id} row={row} session={session} />
      ))}
    </>
  );
}
const lineKey = (line: Line) => {
  if ("labelled" in line) return line.labelled.id;
  const [slot] = line.slots;
  if ("row" in slot) return `${slot.row.id}:${slot.axis ?? ""}`;
  return "action" in slot ? slot.action.id : Object.keys(slot)[0];
};
function Lines({
  lines,
  session,
}: {
  lines: Line[];
  session: InspectorSession;
  key?: string;
}) {
  return (
    <>
      {lines.map((line) =>
        "slots" in line ? (
          <GridLine key={lineKey(line)} line={line} session={session} />
        ) : (
          <Property key={lineKey(line)} row={line.labelled} session={session} />
        ),
      )}
    </>
  );
}

function Property({
  row,
  session,
  partTransform,
  trailingAction,
  compact,
}: {
  row: Row;
  session: InspectorSession;
  partTransform?: boolean;
  trailingAction?: ComponentChildren;
  compact?: boolean;
  key?: string;
}) {
  const disabled = !!row.locked || !!row.disabled;
  const axes = axesOf(row);
  const target = session.inspect().target;
  // One persistent diamond keys the vector. Keep the axis fields and their
  // bindings independent, with the link action beside Scale.
  if (
    !partTransform &&
    [
      "anchor",
      "position",
      "scale",
      "rotation",
      "rotation3d",
      "opacity",
    ].includes(row.id) &&
    axes.length > 0 &&
    axes.length <= 2
  ) {
    return (
      <div
        id={`row:${row.id}`}
        onPointerDown={(event) => requestRowMenu(event, row, session)}
      >
        <PropertyFields
          label={row.label}
          leading={<KeyframeMark row={row} session={session} compact />}
          trailing={
            row.id === "scale" && row.linked !== undefined ? (
              <ToolAction tool={{ link: row }} session={session} />
            ) : row.id === "anchor" && target.kind === "layers" ? (
              <AnchorPicker
                key={target.key}
                axis={0}
                session={session}
                disabled={disabled}
              />
            ) : undefined
          }
          fields={axes.map((_, index) => (
            <Field row={row} axis={index} session={session} />
          ))}
        />
        <RowDetail row={row} session={session} />
      </div>
    );
  }
  // Several axes take the whole line, under their name.
  if (axes.length > 1)
    return (
      <GridLine
        line={{
          name: row.label,
          action: row.id === "scale" && row.linked !== undefined ? { link: row } : undefined,
          slots: axes.map((_, axis) => ({ row, axis })),
        }}
        session={session}
        partTransform={partTransform}
      />
    );
  // A switch says its own name, after its box.
  if (row.control.kind === "toggle" && !trailingAction && !row.removable)
    return <GridLine line={{ slots: [{ row, span: 2 }] }} session={session} />;
  const vectorLabel =
    !!row.pathNavigation ||
    !!row.stepper ||
    row.id.startsWith("vector-control.point.") ||
    row.id.startsWith("vector-control.morph.") ||
    row.id === "vector-control.ghosts";
  const compactValue =
    compact || row.stepper || row.id === "vector-control.point.cornerRadius";
  return (
    <div
      id={`row:${row.id}`}
      onPointerDown={(event) =>
        requestRowMenu(event, row, session, partTransform)
      }
    >
      <InspectorRow
        columns={!compact}
        label={row.label}
        labelStyle={
          row.id === "vector-point.position"
            ? { display: "none" }
            : compact || vectorLabel
              ? { fontSize: token("typography.minimum") }
              : undefined
        }
        metadata={
          compactValue
            ? { compactValue: row.control.kind === "choice" ? "menu" : "field" }
            : undefined
        }
        // The label is its own tooltip when it is cut; the row says only
        // why it cannot be edited.
        title={row.locked ? "Locked layers can’t be edited." : undefined}
        // A multi-line editor grows its row from the standard one-line height.
        style={
          row.control.kind === "text" && row.control.multiline
            ? {
                height: null,
                minHeight: token("metrics.inspector_row"),
                paddingTop: token("space.xs"),
                paddingBottom: token("space.xs"),
              }
            : compact
              ? {
                  paddingLeft: token("metrics.gap"),
                  paddingRight: token("metrics.gap"),
                }
              : undefined
        }
        trailing={
          trailingAction ? (
            trailingAction
          ) : row.removable ? (
            <Action
              id={`remove-animator-property:${row.id}`}
              symbol="minus"
              label={`Remove ${row.label}`}
              tooltip="Remove from Animator"
              style={{
                color: token("colors.muted"),
                symbolSize: token("metrics.symbol_inline"),
              }}
              disabled={disabled}
              onActivate={() =>
                session.send({
                  type: "row-action",
                  row: row.id,
                  action: "remove-animator-property",
                })
              }
            />
          ) : null
        }
      >
        {row.stepper ? (
          <div style={horizontal}>
            <Field row={row} session={session} />
            {[-1, 1].map((step) => (
              <Action
                key={String(step)}
                id={`${row.id}:${step}`}
                label={`${step < 0 ? "Decrease" : "Increase"} ${row.label.toLowerCase()}`}
                symbol={step < 0 ? "chevron.left" : "chevron.right"}
                style={glyph}
                disabled={disabled}
                onActivate={(event) =>
                  session.send({
                    type: "vector-action",
                    action: row.stepper!,
                    value: step * (event.shiftKey ? 10 : 1),
                  })
                }
              />
            ))}
          </div>
        ) : row.pathNavigation ? (
          <div style={horizontal}>
            <Field row={row} session={session} />
            {(["previous", "next"] as const).map((direction) => {
              const time = row.pathNavigation?.[direction];
              return (
                <Action
                  key={direction}
                  id={`${row.id}:${direction}`}
                  label={
                    direction === "previous"
                      ? "Previous Path key"
                      : "Next Path key"
                  }
                  symbol={
                    direction === "previous" ? "chevron.left" : "chevron.right"
                  }
                  disabled={time === undefined}
                  style={glyph}
                  onActivate={() =>
                    session.send({
                      type: "vector-action",
                      action: "seek",
                      value: time,
                    })
                  }
                />
              );
            })}
            <KeyframeMark row={row} session={session} />
          </div>
        ) : (
          <Well row={row} session={session} partTransform={partTransform} />
        )}
      </InspectorRow>
      <RowDetail row={row} session={session} />
    </div>
  );
}
/** An explicit disclosure choice takes priority over automatic expansion. */
const expandedParts = new Map<string, boolean>();
const partRow = {
  ...horizontal,
  flexShrink: 0,
  borderRadius: token("metrics.inner_radius"),
  paddingLeft: token("metrics.gap"),
  paddingRight: token("metrics.gap"),
};
const partName = {
  flexGrow: 1,
  flexShrink: 1,
  overflow: "hidden",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
  fontSize: token("typography.label"),
};
const partIcon = {
  color: token("colors.muted"),
  symbolSize: token("metrics.symbol_inline"),
  flexShrink: 0,
};
const disclosureSpace = { width: token("metrics.hit"), flexShrink: 0 };

// Folders are inspector rows only. Never route a folder id to the model.
function partRows(items: ModelPartItem[], original: boolean, search: string) {
  const normalize = (s: string) => s.toLowerCase().replace(/[\s._-]+/g, "");
  const query = normalize(search);
  const folders = new Set<string>();
  const grouped = !original && items.some((p) => p.group);
  const groups = new Map<string, ModelPartItem[]>();
  const rows: ModelPartItem[] = [];
  for (const part of items) {
    if (
      query &&
      ![part.label, part.raw, part.alias, part.material, part.group].some(
        (s) => s && normalize(s).includes(query),
      )
    )
      continue;
    const label = (original ? part.raw : part.alias) || part.label;
    if (!grouped) {
      rows.push(
        query
          ? { ...part, label, depth: 0, parent: null, children: 0 }
          : { ...part, label },
      );
      continue;
    }
    const name = part.group || "Other";
    let children = groups.get(name);
    if (!children) groups.set(name, (children = []));
    children.push({
      ...part,
      label,
      parent: `group:${name}`,
      depth: 1,
      children: 0,
    });
  }
  for (const [name, children] of groups) {
    const v = `group:${name}`;
    folders.add(v);
    rows.push(
      {
        v,
        label: name,
        depth: 0,
        parent: null,
        children: children.length,
        visible: true,
        edited: false,
      },
      ...children,
    );
  }
  return { rows, folders };
}

function PartsTree({
  parts,
  rows,
  locked,
  session,
}: {
  parts: PartsSectionData;
  key?: string;
  rows: Row[];
  locked: boolean;
  session: InspectorSession;
}) {
  const [, redraw] = useState(0);
  const [hovered, setHovered] = useState<string>();
  const [focusedEye, setFocusedEye] = useState<string>();
  const [query, setQuery] = useState("");
  const [original, setOriginal] = useState(false);
  const [editing, setEditing] = useState<string>();
  const { layer, active, activeEdited } = parts;
  const current = parts.items.find((item) => item.v === active);
  const activeName =
    (original ? current?.raw : current?.alias) || parts.activeName;
  const { rows: items, folders } = useMemo(
    () => partRows(parts.items, original, query),
    [parts.items, original, query],
  );
  const activeGroup = items.find((p) => p.v === active)?.parent;
  const previous = useRef(active);
  useLayoutEffect(() => {
    if (previous.current !== active && active !== null) {
      setEditing(undefined);
      if (activeGroup && folders.has(activeGroup)) setOpen(activeGroup, true);
      if (query && !items.some((p) => p.v === active)) setQuery("");
    }
    previous.current = active;
  }, [active]);
  const byKey = new Map(items.map((part) => [part.v, part]));
  const siblings = new Map<string | null, number>();
  for (const { parent } of items)
    siblings.set(parent, (siblings.get(parent) ?? 0) + 1);

  const isOpen = (key: string) => {
    if (query.trim()) return true;
    const remembered = expandedParts.get(`${layer}:${key}`);
    if (remembered !== undefined) return remembered;
    if (folders.has(key)) return key === activeGroup;
    if (active === key || active?.startsWith(`${key}_`)) return true;
    const part = byKey.get(key);
    return (
      !!part &&
      (siblings.get(part.parent) === 1 ||
        (part.depth === 0 && items.length <= 24))
    );
  };
  const setOpen = (key: string, open: boolean) => {
    expandedParts.set(`${layer}:${key}`, open);
    redraw((version) => version + 1);
  };
  const shown = items.filter(({ parent }) => {
    for (let key = parent; key !== null; key = byKey.get(key)?.parent ?? null)
      if (!isOpen(key)) return false;
    return true;
  });
  // Whole Model occupies the first row. Keep a few screens of rows mounted
  // around the native viewport, even when a search matches every part.
  const count = 1 + Math.max(1, shown.length);
  const [window, setWindow] = useState<[number, number]>([0, 48]);
  const start = window[0] < count ? window[0] : 0;
  const end = Math.min(count, window[0] < count ? window[1] : 48);
  const setValue = (row: string, value: string | boolean | null) => {
    const target = session.inspect().target;
    if (target.kind === "layers" && target.first.id === layer)
      session.send({ type: "set-value", row, value });
  };

  return (
    <>
      {parts.items.length > 1 ? (
        <div
          style={{
            ...horizontal,
            gap: token("metrics.gap"),
            paddingLeft: token("metrics.inset"),
            paddingRight: token("metrics.inset"),
            paddingBottom: token("metrics.gap"),
          }}
        >
          <TextField
            id="parts:search"
            label="Find a part or material"
            binding={parts.fields?.["parts.search"] ?? ""}
            value={query}
            style={{ flexGrow: 1, flexShrink: 1 }}
            metadata={{ search: true, placeholder: "Find a part or material" }}
            onInput={(event) => setQuery(String(event.value ?? ""))}
            onChange={(event) => setQuery(String(event.value ?? ""))}
          />
          <Action
            id="parts:original"
            label={
              original ? "Show organized parts" : "Show original hierarchy"
            }
            symbol="list.bullet.indent"
            active={original}
            onActivate={() => {
              setEditing(undefined);
              setOriginal(!original);
            }}
          />
        </div>
      ) : null}
      <virtual-list
        id="parts:scroll"
        count={count}
        range={[start, end]}
        metadata={{ rowHeightToken: "metrics.row", fixedItems: true }}
        onRangeChange={({ range }) => {
          if (!range) return;
          const [first, last] = range;
          if (
            first < 0 ||
            last <= first ||
            last > count ||
            (first >= start && last <= end)
          )
            return;
          const buffer = Math.max(16, last - first);
          setWindow([Math.max(0, first - buffer), last + buffer]);
        }}
        role="tree"
        label="Model parts"
        style={{
          ...column,
          maxHeight: token("metrics.sidebar"),
          overflow: "scroll",
          marginLeft: token("metrics.dock_gap"),
          marginRight: token("metrics.dock_gap"),
          paddingTop: token("metrics.pill_inset"),
          paddingBottom: token("metrics.pill_inset"),
        }}
      >
        {start === 0 ? (
          <TreeItem
            key="whole"
            id="parts:whole"
            label="Whole Model"
            metadata={{ selectionRingOnly: true }}
            selected={active === null}
            onSelect={() => setValue("3d.part.select", null)}
            style={{
              ...partRow,
              background: token(
                active === null ? "colors.accent_wash" : "colors.panel",
              ),
            }}
          >
            <div style={disclosureSpace} />
            <text
              attr={{ symbol: "cube" }}
              style={{
                ...partIcon,
                color: token(
                  active === null ? "colors.accent_text" : "colors.muted",
                ),
              }}
            />
            <text
              style={{
                ...partName,
                paddingLeft: token("metrics.gap"),
                color: token(
                  active === null ? "colors.accent_text" : "colors.text",
                ),
              }}
            >
              Whole Model
            </text>
          </TreeItem>
        ) : null}
        {!shown.length ? (
          <text
            role="status"
            style={{
              ...partName,
              color: token("colors.muted"),
              paddingLeft: token("metrics.inset"),
            }}
          >
            No matching parts
          </text>
        ) : null}
        {shown.slice(Math.max(0, start - 1), end - 1).map((part) => {
          const open = isOpen(part.v);
          if (folders.has(part.v)) {
            return (
              <TreeItem
                key={part.v}
                id={`parts:folder:${part.v}`}
                label={part.label}
                expanded={open}
                onSelect={() => setOpen(part.v, !open)}
                onExpand={(next) => setOpen(part.v, next)}
                style={partRow}
              >
                <text
                  attr={{ symbol: open ? "chevron.down" : "chevron.right" }}
                  style={partIcon}
                />
                <text
                  style={{
                    ...partName,
                    paddingLeft: token("metrics.gap"),
                    color: token("colors.text"),
                    fontWeight: token("typography.semibold_weight"),
                  }}
                >
                  {part.label}
                </text>
              </TreeItem>
            );
          }
          const selected = part.v === active;
          const hasChildren = part.children > 0;
          const eyeShown =
            !part.visible || hovered === part.v || focusedEye === part.v;
          return (
            <TreeItem
              key={part.v}
              id={`parts:item:${part.v}`}
              label={part.label}
              value={part.edited ? "Changed" : undefined}
              title={[part.raw || part.label, part.material]
                .filter(Boolean)
                .join(" · ")}
              metadata={{ selectionRingOnly: true }}
              selected={selected}
              expanded={hasChildren ? open : undefined}
              onExpand={
                hasChildren ? (next) => setOpen(part.v, next) : undefined
              }
              onSelect={() => setValue("3d.part.select", part.v)}
              onPointerEnter={() => setHovered(part.v)}
              onPointerLeave={() => setHovered(undefined)}
              style={{
                ...partRow,
                background: token(
                  selected
                    ? "colors.accent_wash"
                    : hovered === part.v
                      ? "colors.hover"
                      : "colors.panel",
                ),
              }}
            >
              {Array.from({ length: part.depth }, (_, level) => (
                <div
                  key={level}
                  style={{ width: token("metrics.tree_indent"), flexShrink: 0 }}
                />
              ))}
              {hasChildren ? (
                <Action
                  id={`parts:expand:${part.v}`}
                  label={`${open ? "Collapse" : "Expand"} ${part.label}`}
                  symbol={open ? "chevron.down" : "chevron.right"}
                  style={partIcon}
                  onActivate={(event) => {
                    event.stopPropagation();
                    setOpen(part.v, !open);
                  }}
                />
              ) : (
                <div
                  style={{
                    ...disclosureSpace,
                    ...horizontal,
                    justifyContent: "center",
                  }}
                >
                  {part.swatch ? (
                    <div
                      role="presentation"
                      metadata={{ materialSwatch: part.swatch }}
                      style={{
                        width: token("metrics.symbol_inline"),
                        height: token("metrics.symbol_inline"),
                        borderRadius: token("metrics.symbol_inline"),
                        borderWidth: token("metrics.border"),
                        borderColor: token("colors.separator"),
                      }}
                    />
                  ) : null}
                </div>
              )}
              <text
                style={{
                  ...partName,
                  color: token(
                    !part.visible
                      ? "colors.muted"
                      : selected
                        ? "colors.accent_text"
                        : "colors.text",
                  ),
                }}
              >
                {part.label}
              </text>
              {part.edited ? (
                <div
                  title="Moved or animated"
                  style={{
                    width: token("metrics.gap"),
                    height: token("metrics.gap"),
                    borderRadius: token("metrics.inner_radius"),
                    background: token("colors.accent"),
                    flexShrink: 0,
                  }}
                />
              ) : null}
              <Action
                id={`parts:visible:${part.v}`}
                label={`${part.visible ? "Hide" : "Show"} ${part.label}`}
                symbol={part.visible ? "eye" : "eye.slash"}
                active={!part.visible}
                disabled={locked}
                style={{ ...partIcon, opacity: eyeShown ? 1 : 0 }}
                onFocus={() => setFocusedEye(part.v)}
                onBlur={() => setFocusedEye(undefined)}
                onActivate={(event) => {
                  event.stopPropagation();
                  setValue(`3d.part.${part.v}.visible`, !part.visible);
                }}
              />
            </TreeItem>
          );
        })}
      </virtual-list>
      {active !== null ? (
        <>
          <div
            style={{
              ...horizontal,
              height: token("metrics.row"),
              marginTop: token("metrics.gap"),
              borderTopWidth: token("metrics.border"),
              borderColor: token("colors.separator"),
              paddingLeft: token("metrics.inset"),
              paddingRight: token("metrics.inset"),
            }}
          >
            <text
              style={{
                ...partName,
                color: token("colors.text"),
                fontWeight: token("typography.semibold_weight"),
              }}
            >
              {activeName}
            </text>
            {parts.editableLabels && !original ? (
              <Action
                id="parts:edit"
                label="Edit part name and group"
                symbol="pencil"
                disabled={locked}
                active={editing === active}
                onActivate={() =>
                  setEditing(editing === active ? undefined : active)
                }
              />
            ) : null}
            {activeEdited ? (
              <Action
                id="parts:reset"
                label={`Reset ${activeName}`}
                tooltip={`Put ${activeName} back where the model file has it`}
                disabled={locked}
                style={{
                  color: token("colors.muted"),
                  fontSize: token("typography.label"),
                }}
                onActivate={() => setValue(`3d.part.${active}.reset`, null)}
              >
                Reset
              </Action>
            ) : null}
          </div>
          {current &&
          editing === active &&
          !original &&
          parts.editableLabels ? (
            <>
              {(["label", "group"] as const).map((field) => {
                const title = field === "label" ? "Name" : "Group";
                return (
                  <InspectorRow key={field} label={title}>
                    <TextField
                      id={`parts:${field}`}
                      label={title}
                      key={active}
                      binding={parts.fields?.[`parts.${field}`] ?? ""}
                      value={
                        field === "label"
                          ? current.alias || current.label
                          : current.group || ""
                      }
                      disabled={locked}
                      onChange={(event) => {
                        if (typeof event.value === "string")
                          setValue(
                            `3d.organize.${active}.${field}`,
                            event.value,
                          );
                      }}
                    />
                  </InspectorRow>
                );
              })}
              <div
                style={{
                  ...horizontal,
                  paddingLeft: token("metrics.inset"),
                  gap: token("metrics.gap"),
                }}
              >
                <Action
                  id="parts:restore"
                  disabled={locked}
                  label="Restore automatic name and group"
                  onActivate={() =>
                    setValue(`3d.organize.${active}.restore`, null)
                  }
                >
                  Restore
                </Action>
                {parts.canUndoLabels ? (
                  <Action
                    id="parts:undo"
                    disabled={locked}
                    label="Undo last organization edit"
                    onActivate={() =>
                      setValue(`3d.organize.${active}.undo`, null)
                    }
                  >
                    Undo
                  </Action>
                ) : null}
              </div>
            </>
          ) : null}
          {rows
            .filter((row) => !row.hidden)
            .map((row) => (
              <Property
                key={row.id}
                row={row}
                session={session}
                partTransform
              />
            ))}
        </>
      ) : (
        <text
          style={{
            color: token("colors.muted"),
            fontSize: token("typography.label"),
            paddingLeft: token("metrics.inset"),
            paddingRight: token("metrics.inset"),
            paddingTop: token("metrics.pill_inset"),
            paddingBottom: token("metrics.pill_inset"),
          }}
        >
          Double-click the model in the viewer to pick a part, then drag it with
          the handles.
        </text>
      )}
    </>
  );
}
/** 3d-studio.md §8 Finish shelf: `m.row` squares, `m.gap` apart, with a
 * hairline edge. Swatches are content, so they are the one coloured thing
 * here. No selected state: a finish is a starting point. One click, one Undo. */
function FinishShelf({
  finishes,
  disabled,
  session,
}: {
  finishes: Finish[];
  disabled: boolean;
  session: InspectorSession;
}) {
  // The kit has no wrapping row: split into balanced rows that fit the
  // narrowest docked inspector (six tiles of m.row plus gaps).
  const perRow = Math.ceil(finishes.length / Math.ceil(finishes.length / 6));
  const rows: (typeof finishes)[] = [];
  for (let i = 0; i < finishes.length; i += perRow)
    rows.push(finishes.slice(i, i + perRow));
  return (
    <div
      id="finish-shelf"
      role="group"
      label="Finish"
      style={{
        ...column,
        gap: token("metrics.gap"),
        paddingLeft: token("metrics.inset"),
        paddingRight: token("metrics.inset"),
        paddingTop: token("metrics.inner_radius"),
        paddingBottom: token("metrics.gap"),
      }}
    >
      {rows.map((row, index) => (
        <div
          key={`finish-row-${index}`}
          role="presentation"
          style={{ ...horizontal, gap: token("metrics.gap") }}
        >
          {row.map((finish) => (
            <div
              key={finish.id}
              role="presentation"
              style={{
                position: "relative",
                width: token("metrics.row"),
                height: token("metrics.row"),
                minWidth: token("metrics.row"),
              }}
            >
              {/* Rim, lit body up-left, highlight, and a coat's glint. */}
              <div
                role="presentation"
                style={{
                  position: "absolute",
                  inset: "fill",
                  borderRadius: token("metrics.row"),
                  background: finish.rim,
                  borderWidth: token("metrics.border"),
                  borderColor: token("colors.separator"),
                }}
              />
              <div
                role="presentation"
                style={{
                  position: "absolute",
                  left: "8%",
                  top: "6%",
                  width: finish.size,
                  height: finish.size,
                  borderRadius: token("metrics.row"),
                  background: finish.body,
                }}
              />
              <div
                role="presentation"
                style={{
                  position: "absolute",
                  left: "20%",
                  top: "18%",
                  width: finish.spot,
                  height: finish.spot,
                  borderRadius: token("metrics.row"),
                  background: finish.highlight,
                }}
              />
              {finish.glint ? (
                <div
                  role="presentation"
                  style={{
                    position: "absolute",
                    left: "26%",
                    top: "24%",
                    width: finish.glintSize,
                    height: finish.glintSize,
                    borderRadius: token("metrics.row"),
                    background: finish.glint,
                  }}
                />
              ) : null}
              <Action
                id={`finish:${finish.id}`}
                label={finish.label}
                tooltip={finish.label}
                disabled={disabled}
                style={{
                  position: "absolute",
                  inset: "fill",
                  borderRadius: token("metrics.row"),
                }}
                onActivate={() =>
                  session.send({
                    type: "set-value",
                    row: "3d.finish",
                    value: finish.id,
                  })
                }
              />
            </div>
          ))}
        </div>
      ))}
    </div>
  );
}

const vectorInset = {
  paddingLeft: token("metrics.inset"),
  paddingRight: token("metrics.inset"),
};
const caption = {
  color: token("colors.muted"),
  fontSize: token("typography.minimum"),
};

/** An audio effect's graph, drawn by the host from `metadata.audioGraph`:
 * the EQ's response over the field well, or a gain-reduction meter that
 * reads what playback hears as it draws. */
function AudioGraph({ card }: { card: AudioEffectCard; key?: string }) {
  if (!card.graph) return null;
  const curve = card.graph && "curve" in card.graph;
  return (
    <div
      style={{
        ...horizontal,
        ...vectorInset,
        paddingBottom: token("metrics.gap"),
      }}
    >
      <div
        role="img"
        label={curve ? `${card.name} response` : `${card.name} gain reduction`}
        metadata={{ audioGraph: card.graph }}
        style={{
          ...well,
          flexGrow: 1,
          height: curve ? token("metrics.curve_editor") : token("metrics.gap"),
        }}
      />
    </div>
  );
}

function VectorActions({
  actions,
  session,
  locked,
}: {
  actions: VectorAction[];
  session: InspectorSession;
  locked: boolean;
}) {
  return (
    <div
      style={{
        ...horizontal,
        ...vectorInset,
        flexWrap: "wrap",
        gap: token("metrics.gap"),
        paddingTop: token("space.xs"),
        paddingBottom: token("space.xs"),
      }}
    >
      {actions.map(({ id, label, value, disabled }) => (
        <Action
          key={id}
          id={`vector:${id}`}
          label={label}
          disabled={locked || disabled}
          style={{
            ...well,
            paddingLeft: token("metrics.gap"),
            paddingRight: token("metrics.gap"),
          }}
          onActivate={() =>
            session.send({ type: "vector-action", action: id, value })
          }
        >
          {label}
        </Action>
      ))}
    </div>
  );
}

function MorphTile({ shape }: { shape: MorphShape }) {
  return (
    <div
      style={{
        ...horizontal,
        ...well,
        gap: token("metrics.pill_inset"),
        padding: token("space.xs"),
        flexGrow: 1,
        overflow: "hidden",
      }}
    >
      <div
        role="presentation"
        metadata={{ vectorThumbnail: shape.contours }}
        style={{
          width: token("metrics.symbol_action"),
          height: token("metrics.symbol_action"),
          flexShrink: 0,
        }}
      />
      <div style={{ ...column, overflow: "hidden" }}>
        <text
          title={shape.name}
          style={{
            fontSize: token("typography.label"),
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}
        >
          {shape.name}
        </text>
        <text style={{ ...caption, whiteSpace: "nowrap" }}>
          {`${shape.points} points`}
        </text>
      </div>
    </div>
  );
}

function RepeaterTiming({
  fade,
  delay,
  session,
}: {
  fade: Row;
  delay: Row;
  session: InspectorSession;
}) {
  if (!("axes" in fade.control) || !("axes" in delay.control)) return null;
  const [start, end] = fade.control.axes;
  const [frames] = delay.control.axes;
  if (!start || !end || !frames) return null;
  const field = (
    row: Row,
    axis: Extract<Row["control"], { axes: unknown }>["axes"][number],
    label: string,
    percent = false,
  ) => (
    <NumberField
      id={`value:${row.id}:${label}`}
      label={label}
      binding={axis.binding.handle}
      value={axis.value}
      mixed={axis.mixed}
      disabled={!!row.locked || !session.ready(axis.binding.handle)}
      unit={axis.unit}
      step={axis.step}
      precision={0}
      min={axis.min}
      max={axis.max}
      style={{
        flexGrow: 1,
        flexBasis: token(percent ? "space.section" : "metrics.field"),
        minWidth: token(percent ? "metrics.control" : "metrics.symbol_action"),
        paddingLeft: token("metrics.border"),
        paddingRight: token("metrics.border"),
        fontSize: token("typography.minimum"),
        overflow: "hidden",
      }}
    />
  );
  const inlineLabel = {
    fontSize: token("typography.minimum"),
    color: token("colors.secondary"),
    flexShrink: 0,
    whiteSpace: "nowrap",
  };
  return (
    <div
      id={`repeater-timing:${fade.id}`}
      role="group"
      label="Repeater Fade and Delay"
      style={{
        ...horizontal,
        flexWrap: "nowrap",
      }}
    >
      <text style={inlineLabel}>Fade</text>
      {field(fade, start, "Fade start", true)}
      <text id={`repeater-fade-arrow:${fade.id}`} style={inlineLabel}>
        →
      </text>
      {field(fade, end, "Fade end", true)}
      <KeyframeMark row={fade} session={session} compact />
      <text style={inlineLabel}>Delay</text>
      {field(delay, frames, "Delay")}
      <KeyframeMark row={delay} session={session} compact />
    </div>
  );
}

type TextAnimator = NonNullable<Section["animators"]>[number];

/** Keep each disclosure arrow in the keyframe gutter, independent of the
 * actions at the other end of the row. */
function AnimatorDisclosure({
  label,
  open,
  onChange,
  accessory,
  heading,
  children,
}: {
  label: string;
  open: boolean;
  onChange: (open: boolean) => void;
  accessory?: ComponentChildren;
  heading?: boolean;
  children?: ComponentChildren;
}) {
  const toggle = () => onChange(!open);
  return (
    <div style={column} role="group">
      <div style={{ ...horizontal, paddingRight: token("metrics.gap") }}>
        <ToolbarItem
          label={label}
          aria-expanded={open}
          onClick={toggle}
          preventDefault={{ keydown: ["Enter", " "] }}
          onKeyDown={(event) => activate(event, toggle)}
          style={{
            ...horizontal,
            height: token("metrics.inspector_row"),
            flexGrow: 1,
            justifyContent: "start",
            paddingLeft: token("metrics.inset"),
            gap: token("metrics.dock_gap"),
          }}
        >
          <text
            attr={{ symbol: open ? "chevron.down" : "chevron.right" }}
            style={{
              width: token("metrics.symbol_inline"),
              symbolSize: token("metrics.symbol_inline"),
              color: token("colors.muted"),
            }}
          />
          <text
            style={{
              fontSize: token("typography.label"),
              color: token(heading ? "colors.text" : "colors.secondary"),
              ...(heading
                ? { fontWeight: token("typography.semibold_weight") }
                : {}),
              overflow: "hidden",
              whiteSpace: "nowrap",
              textOverflow: "ellipsis",
            }}
          >
            {label}
          </text>
        </ToolbarItem>
        {accessory}
      </div>
      {open ? children : null}
    </div>
  );
}

function AnimatorCurve({
  animator,
  coordinates,
  easing,
  session,
}: {
  animator: TextAnimator;
  key?: string;
  coordinates: Row[];
  easing: Row;
  session: InspectorSession;
}) {
  const [draft, setDraft] = useState<number[]>();
  if (easing.control.kind !== "choice") return null;
  const handle = easing.control.binding.handle;
  const curve = coordinates.map((row) =>
    row.control.kind === "number" ? row.control.axes[0].value : NaN,
  );
  const disabled =
    !!easing.locked || !!easing.disabled || !session.ready(handle);
  const valid = (raw: unknown): raw is number[] =>
    Array.isArray(raw) && raw.length === 4 && raw.every(Number.isFinite);
  const commit = (next: unknown) => {
    setDraft(undefined);
    if (!disabled && valid(next) && next.some((v, i) => v !== curve[i]))
      session.send({
        type: "stagger-curve",
        row: easing.id,
        handle,
        curve: next,
      });
  };
  return (
    <>
      <Property
        row={easing}
        session={session}
        trailingAction={
          <Action
            id={`reset-curve:${animator.id}`}
            label="Reset Bézier curve"
            tooltip=""
            symbol="arrow.counterclockwise"
            disabled={disabled}
            onActivate={() => commit([0.33, 1, 0.68, 1])}
          />
        }
      />
      <div
        style={{
          ...column,
          ...vectorInset,
          height: token("metrics.grade_wheel"),
          flexShrink: 0,
          marginTop: token("metrics.gap"),
          marginBottom: token("metrics.gap"),
        }}
      >
        <EaseCurve
          id={`animator-curve:${animator.id}`}
          label={`${animator.name} Bézier curve`}
          binding={`local:curve:${handle}`}
          disabled={disabled}
          value={draft ?? curve}
          metadata={{ commitOnRelease: true }}
          onInput={(e) => {
            // Escape sends the original coordinates without a change event.
            if (valid(e.value))
              setDraft(
                e.value.some((v, i) => v !== curve[i]) ? e.value : undefined,
              );
          }}
          onChange={(e) => commit(e.value)}
          style={{
            minHeight: token("metrics.grade_wheel"),
            maxHeight: token("metrics.grade_wheel"),
            flexShrink: 0,
          }}
        />
      </div>
    </>
  );
}

// Simple controls edit the original tracks. Changing modes, keyframes or
// advanced values therefore never leaves a second set of settings behind.
const normalSpringSeconds = 0.6;
type SpringRow = Row & { control: Extract<Row["control"], { axes: unknown }> };

function AnimatorSpring({
  rows,
  session,
}: {
  key?: string;
  rows: SpringRow[];
  session: InspectorSession;
}) {
  const [draft, setDraft] = useState<{ row: string; value: number }>();
  const drag = useRef<{ x: number; y: number; vertical?: boolean } | undefined>(
    undefined,
  );
  const [stiffness, damping, mass, duration] = rows.map(
    (row) => row.control.axes[0].value,
  );
  const dampingRow = rows[1],
    durationRow = rows[3];
  const damper = dampingRow.control.axes[0];
  // Critical damping removes overshoot. The other end of the control is
  // the lightest damping the original track supports.
  const critical = Math.min(damper.max ?? 80, 2 * Math.sqrt(stiffness * mass));
  const minimum = damper.min ?? 0.1;
  const bounceFor = (d: number) =>
    Math.max(0, (100 * (critical - d)) / (critical - minimum));
  const speedFor = (seconds: number) =>
    seconds > 0 ? normalSpringSeconds / seconds : 0;
  const visibleDamping = draft?.row === dampingRow.id ? draft.value : damping;
  const seconds =
    draft?.row === durationRow.id ? draft.value : Math.max(0, duration);
  const end = Math.max(1, seconds + 0.25);
  const graph = [stiffness, visibleDamping, mass, seconds / end];
  const blocked = (row: SpringRow) =>
    !!row.disabled ||
    !!row.locked ||
    !!row.control.axes[0].disabled ||
    !session.ready(row.control.axes[0].binding.handle);

  const update = (row: SpringRow, raw: unknown, commit: boolean) => {
    if (commit) setDraft(undefined);
    if (blocked(row) || raw === null || raw === undefined || raw === "") return;
    const n = Number(raw),
      isBounce = row === dampingRow;
    if (!Number.isFinite(n) || n < 0 || (isBounce ? n > 100 : n === 0)) return;
    const value = isBounce ? bounceFor(damping) : speedFor(duration);
    const next = isBounce
      ? Math.max(minimum, critical - (n / 100) * (critical - minimum))
      : normalSpringSeconds / n;
    if (!Number.isFinite(next)) return;
    // On Escape the native field sends the original, formatted number.
    const unchanged =
      n === value || n === Number(value.toFixed(isBounce ? 1 : 2));
    if (!commit) setDraft(unchanged ? undefined : { row: row.id, value: next });
    else if (!unchanged)
      session.send({ type: "set-value", row: row.id, value: next });
  };

  // Lock to the first deliberate direction. A diagonal gesture must never
  // add a key to both tracks. The document changes only on release.
  const move = (event: SurfaceEvent, commit: boolean) => {
    const start = drag.current;
    if (!start) return;
    if (commit) {
      drag.current = undefined;
      setDraft(undefined);
    }
    if (event.x === undefined || event.y === undefined) return;
    const dx = event.x - start.x,
      dy = event.y - start.y;
    if (start.vertical === undefined) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) < 3) return;
      start.vertical = Math.abs(dy) > Math.abs(dx);
    }
    if (start.vertical) {
      update(
        dampingRow,
        Math.min(100, Math.max(0, bounceFor(damping) - dy)),
        commit,
      );
    } else if (duration > 0) {
      const stretch = Math.max(
        0.01,
        duration + (dx * Math.max(1, duration)) / 300,
      );
      update(durationRow, speedFor(stretch), commit);
    }
  };
  const field = (row: SpringRow, label: "Bounce" | "Speed") => {
    const isBounce = label === "Bounce";
    const axis = row.control.axes[0];
    const disabled = blocked(row);
    const value = isBounce ? bounceFor(visibleDamping) : speedFor(seconds);
    return (
      <InspectorRow label={isBounce ? "Bounce ↕" : "Speed ↔"}>
        <Cell metadata={{ hoverGroup: "rest" }}>
          {!isBounce && duration <= 0 ? (
            <Action
              id={`spring-instant:${row.id}`}
              label="Set spring speed to 1×"
              children="Instant · Use 1×"
              disabled={disabled}
              onActivate={() => update(row, 1, true)}
            />
          ) : (
            <NumberField
              id={`spring-${label.toLowerCase()}:${row.id}`}
              label={label}
              binding={`local:spring:${axis.binding.handle}`}
              value={value}
              min={isBounce ? 0 : Math.min(0.01, speedFor(duration))}
              max={isBounce ? 100 : Math.max(60, speedFor(duration))}
              step={isBounce ? 1 : 0.05}
              precision={isBounce ? 1 : 2}
              unit={isBounce ? "%" : "×"}
              disabled={disabled}
              metadata={{ commitOnRelease: true }}
              onInput={(e) => update(row, e.value, false)}
              onChange={(e) => update(row, e.value, true)}
            />
          )}
          <KeyframeMark
            id={`spring-key:${row.id}`}
            row={{ ...row, label }}
            session={session}
          />
        </Cell>
      </InspectorRow>
    );
  };
  return (
    <>
      <div
        style={{
          ...column,
          ...vectorInset,
          paddingTop: token("metrics.gap"),
          paddingBottom: token("space.xs"),
          gap: token("space.xs"),
        }}
      >
        <div
          id={`spring-graph:${dampingRow.id}`}
          role="img"
          label="Spring motion. Drag vertically for bounce or horizontally for speed."
          metadata={{ springGraph: graph }}
          onPointerDown={(e) => {
            if (e.button === 0 && e.x !== undefined && e.y !== undefined)
              drag.current = { x: e.x, y: e.y };
          }}
          onPointerMove={(e) => move(e, false)}
          onPointerUp={(e) => move(e, true)}
          onPointerCancel={() => {
            drag.current = undefined;
            setDraft(undefined);
          }}
          style={{
            ...well,
            height: token("metrics.grade_wheel"),
            flexShrink: 0,
            cursor:
              blocked(dampingRow) && blocked(durationRow)
                ? "default"
                : drag.current
                  ? "grabbing"
                  : "grab",
          }}
        />
        <div style={{ ...horizontal, justifyContent: "space-between" }}>
          <text style={caption}>0 s</text>
          <text style={caption}>{`${Number(end.toFixed(2))} s`}</text>
        </div>
      </div>
      {field(dampingRow, "Bounce")}
      {field(durationRow, "Speed")}
    </>
  );
}

function TextAnimatorGroup({
  animator,
  session,
  locked,
  newest,
}: {
  newest: boolean;
  animator: TextAnimator;
  session: InspectorSession;
  locked: boolean;
  key?: string;
}) {
  const [open, setOpen] = useState(newest);
  const [more, setMore] = useState(false);
  const [values, setValues] = useState(false);
  useLayoutEffect(() => { setOpen(newest); }, [newest]);
  const { id, rows } = animator;
  const starts = rows.filter(row => ["opacity", "x", "y", "rotation", "scale", "blur", "tracking"].some(
    field => row.id === "ta." + id + "." + field
  ));
  const easing = rows.find((row) => row.id === `animator.${id}.easing`);
  const coordinates = ["bezierX1", "bezierY1", "bezierX2", "bezierY2"]
    .map((key) => rows.find((row) => row.id === `ta.${id}.${key}`))
    .filter((row): row is Row => row?.control.kind === "number");
  const graph =
    easing?.control.kind === "choice" &&
    easing.control.value === "customBezier" &&
    coordinates.length === 4;
  const spring =
    easing?.control.kind === "choice" && easing.control.value === "customSpring"
      ? ["springStiffness", "springDamping", "springMass", "duration"]
          .map((key) => rows.find((row) => row.id === `ta.${id}.${key}`))
          .filter(
            (row): row is SpringRow =>
              row?.control.kind === "number" && !!row.control.axes[0],
          )
      : [];
  const showSpring = spring.length === 4;
  const extras = rows.filter(
    (row) =>
      (showSpring && spring.some((item) => item === row)) ||
      row.id === `animator.${id}.order` ||
      row.id === `ta.${id}.amount` ||
      row.id === "animator." + id + ".direction",
  );
  const detail = extras.some(
    (row) =>
      row.animation === "animated" ||
      row.animation === "key-at-playhead" ||
      row.expression?.source,
  );
  return (
    <AnimatorDisclosure
      label={animator.name}
      heading
      open={open}
      onChange={setOpen}
      accessory={
        <div style={horizontal}>
          <Action
            id={`add-animator-property:${id}`}
            label={`Add to ${animator.name}`}
            tooltip=""
            symbol="plus"
            style={glyph}
            menu
            disabled={locked}
            onActivate={(event) =>
              session.nativeRequest({
                type: "animator-add-menu",
                anchor: event.currentTarget,
                animator: id,
                items: animator.addItems ?? [],
              })
            }
          />
          <Action
            id={`remove-animator:${id}`}
            label={`Remove ${animator.name}`}
            tooltip=""
            symbol="minus"
            style={glyph}
            disabled={locked}
            onActivate={() =>
              session.send({ type: "remove-animator", animator: id })
            }
          />
        </div>
      }
    >
      {rows.map((row) => {
        if (extras.includes(row) || coordinates.includes(row) || starts.includes(row)) return null;
        if (showSpring && row === easing)
          return (
            <Fragment key={row.id}>
              <Property row={row} session={session} />
              <AnimatorSpring
                key={spring[1].control.axes[0].binding.handle}
                rows={spring}
                session={session}
              />
            </Fragment>
          );
        return graph && row === easing ? (
          <AnimatorCurve
            key={row.id}
            animator={animator}
            coordinates={coordinates}
            easing={row}
            session={session}
          />
        ) : (
          <Property key={row.id} row={row} session={session} />
        );
      })}
      {starts.length > 0 && (
        <AnimatorDisclosure label="Start Values" open={values} onChange={setValues}>
          {starts.map(row => <Property key={row.id} row={row} session={session} />)}
        </AnimatorDisclosure>
      )}
      {extras.length > 0 && (
        <AnimatorDisclosure
          label={detail ? "Advanced · Animated" : "Advanced"}
          open={more}
          onChange={setMore}
        >
          {extras.map((row) => (
            <Property key={row.id} row={row} session={session} />
          ))}
        </AnimatorDisclosure>
      )}
    </AnimatorDisclosure>
  );
}

function AnimatorRows({
  animator,
  session,
}: {
  animator: VectorAnimator;
  session: InspectorSession;
}) {
  const fade = animator.repeater
    ? animator.rows.find((row) => row.id.endsWith(".fade"))
    : undefined;
  const delay = animator.repeater
    ? animator.rows.find((row) => row.id.endsWith(".delayFrames"))
    : undefined;
  return (
    <>
      {animator.rows
        .filter((row) => row !== fade && row !== delay)
        .map((row) => (
          <Property key={row.id} row={row} session={session} compact />
        ))}
      {fade && delay ? (
        <RepeaterTiming fade={fade} delay={delay} session={session} />
      ) : null}
    </>
  );
}

function VectorAnimatorStack({
  animators,
  session,
  locked,
}: {
  animators: VectorAnimator[];
  session: InspectorSession;
  locked: boolean;
}) {
  const [collapsed, collapse] = useState<Record<string, boolean>>({});
  const [drag, setDrag] = useState<string>();
  const [insert, setInsert] = useState<number>();
  function clearDrag() {
    setDrag(undefined);
    setInsert(undefined);
  }
  return (
    <div style={{ ...column, ...vectorInset, gap: token("metrics.gap") }}>
      {animators.map((animator, index) => (
        <div
          key={animator.id}
          id={`vector-animator:${animator.id}`}
          data-pm-drop="files"
          style={{
            ...well,
            borderRadius: token("metrics.panel_radius"),
            ...column,
            ...(insert === index
              ? {
                  borderTopWidth: token("metrics.border"),
                  borderColor: token("colors.accent"),
                }
              : insert === index + 1 && index === animators.length - 1
                ? {
                    borderBottomWidth: token("metrics.border"),
                    borderColor: token("colors.accent"),
                  }
                : {}),
          }}
          preventDefault={{ dragover: true, drop: true }}
          onDragOver={(event) => {
            if (drag)
              setInsert(
                index + (event.y !== undefined && event.y > 0.5 ? 1 : 0),
              );
          }}
          onDrop={(event) => {
            const from = animators.findIndex(({ id }) => id === drag);
            const slot =
              index + (event.y !== undefined && event.y > 0.5 ? 1 : 0);
            if (from >= 0) {
              const to = slot > from ? slot - 1 : slot;
              if (to !== from)
                session.send({
                  type: "vector-action",
                  action: "reorder-animator",
                  value: { id: drag!, to },
                });
            }
            clearDrag();
          }}
        >
          <DisclosureGroup
            label={animator.name}
            open={!collapsed[animator.id]}
            onChange={(open) =>
              collapse((current) => ({ ...current, [animator.id]: !open }))
            }
            alwaysShowChevron
            leading={
              <div
                id={`vector-reorder:${animator.id}`}
                label={`Drag to reorder ${animator.name}`}
                metadata={{ dragLabel: animator.name, item: animator.id }}
                onDragStart={locked ? undefined : () => setDrag(animator.id)}
                onDragEnd={clearDrag}
              >
                <text attr={{ symbol: "line.3.horizontal" }} style={caption} />
              </div>
            }
            accessory={
              <div style={horizontal}>
                {animator.live ? (
                  <text style={{ ...caption, color: token("colors.success") }}>
                    live
                  </text>
                ) : null}
                <Action
                  id={`remove-vector-animator:${animator.id}`}
                  label={`Remove ${animator.name}`}
                  symbol="minus"
                  style={glyph}
                  disabled={locked}
                  onActivate={() =>
                    session.send({
                      type: "vector-action",
                      action: "remove-animator",
                      value: animator.id,
                    })
                  }
                />
              </div>
            }
          >
            <AnimatorRows animator={animator} session={session} />
          </DisclosureGroup>
        </div>
      ))}
    </div>
  );
}

function activeToolKind(tool?: string): "text" | "shape" | "pen" | null {
  switch (tool) {
    case "text":
    case "toolText":
      return "text";
    case "shape":
    case "toolShape":
      return "shape";
    case "pen":
    case "toolPen":
      return "pen";
    default:
      return null;
  }
}

const FONT_WEIGHT_OPTIONS = [
  { v: 100, label: "Thin" },
  { v: 200, label: "Extra Light" },
  { v: 300, label: "Light" },
  { v: 400, label: "Regular" },
  { v: 500, label: "Medium" },
  { v: 600, label: "Semi Bold" },
  { v: 700, label: "Bold" },
  { v: 800, label: "Extra Bold" },
  { v: 900, label: "Black" },
];

const SHAPE_VARIANT_OPTIONS = [
  { v: "rect", label: "Rectangle" },
  { v: "rounded", label: "Rounded Rectangle" },
  { v: "ellipse", label: "Ellipse" },
  { v: "polygon", label: "Polygon" },
  { v: "star", label: "Star" },
];

const TEXT_ALIGN_OPTIONS = [
  { id: "left", label: "Align Left", symbol: "text.alignleft" },
  { id: "center", label: "Align Center", symbol: "text.aligncenter" },
  { id: "right", label: "Align Right", symbol: "text.alignright" },
];

/** One of a tool's settings, in its place on the panel's grid. */
function ToolCell({
  id,
  label,
  span = 1,
  plain,
  children,
}: {
  id: string;
  label: string;
  span?: 1 | 2;
  plain?: boolean;
  children?: ComponentChildren;
}) {
  return (
    <Column
      id={`row:${id}`}
      role="group"
      label={label}
      title={label}
      span={span}
    >
      <Cell plain={plain}>{children}</Cell>
    </Column>
  );
}

function ToolDefaultsSection({
  toolState,
  session,
}: {
  toolState: ToolState;
  session: InspectorSession;
}) {
  const kind = activeToolKind(toolState.tool);
  const [folded, setFolded] = useState<Record<string, boolean>>({});
  if (!kind) return null;
  const { text, shape, pen } = toolState.defaults;
  const commit = <K extends "text" | "shape" | "pen">(
    tool: K,
    patch: Partial<ToolState["defaults"][K]>,
  ) => {
    void session.setToolDefaults(tool, patch).catch(session.onError);
  };
  const number = (
    key: string,
    label: string,
    value: number,
    prefix: Mark,
    set: (value: number) => void,
    range: {
      min?: number;
      max?: number;
      step: number;
      precision: number;
      unit?: string;
    },
  ) => (
    <ToolCell id={`tool.${key}`} label={label}>
      <NumberField
        id={`value:tool.${key}`}
        label={label}
        binding={`tool:${key.replace(".", ":")}`}
        value={value}
        prefix={prefix}
        quietUnit
        {...range}
        onChange={(event) => {
          const next = Number(event.value);
          if (Number.isFinite(next) && next >= (range.min ?? -Infinity))
            set(range.precision ? next : Math.round(next));
        }}
      />
    </ToolCell>
  );
  const colour = (
    key: string,
    label: string,
    value: string,
    set: (value: string) => void,
  ) => {
    const commitColour = (event: SurfaceEvent) => {
      if (typeof event.value === "string" && event.value.trim())
        set(event.value.trim());
    };
    const binding = `tool:${key.replace(".", ":")}`;
    const seen = split(value);
    return (
      <ToolCell id={`tool.${key}`} label={label} span={2}>
        <ColourWell
          id={`value:tool.${key}`}
          label={label}
          binding={binding}
          value={value}
          onChange={commitColour}
        />
        <TextField
          id={`hex:tool.${key}`}
          label={`${label} Hex`}
          binding={`${binding}:hex`}
          value={seen?.hex ?? value}
          style={{ fontVariantNumeric: "tabular-nums" }}
          onChange={(event) => {
            if (typeof event.value === "string" && event.value.trim())
              set(keepingOpacity(event.value.trim(), value));
          }}
        />
        {seen ? (
          <>
            <Cut />
            <NumberField
              id={`opacity:tool.${key}`}
              label={`${label} Opacity`}
              binding={`${binding}:opacity`}
              value={seen.opacity}
              unit="%"
              step={1}
              precision={0}
              min={0}
              max={100}
              style={percentField}
              onChange={(event) => {
                const next = Number(event.value);
                if (Number.isFinite(next)) set(withOpacity(value, next));
              }}
            />
          </>
        ) : null}
      </ToolCell>
    );
  };
  const toggle = (
    key: string,
    label: string,
    value: boolean,
    set: (value: boolean) => void,
  ) => (
    <ToolCell id={`tool.${key}`} label={label} plain>
      <Checkbox
        id={`value:tool.${key}`}
        label={label}
        binding={`tool:${key.replace(".", ":")}`}
        value={value}
        onChange={(event) => set(Boolean(event.value))}
      />
      <text
        onClick={() => set(!value)}
        style={{
          color: token("colors.text"),
          fontSize: token("typography.label"),
          paddingLeft: token("metrics.gap"),
        }}
      >
        {label}
      </text>
    </ToolCell>
  );
  const choice = (
    key: string,
    label: string,
    value: Json,
    options: { v: Json; label: string }[],
    set: (value: Json) => void,
  ) => (
    <ToolCell id={`tool.${key}`} label={label}>
      <PopUpButton
        id={`value:tool.${key}`}
        label={label}
        binding={`tool:${key.replace(".", ":")}`}
        value={value}
        options={options}
        onChange={(event) => set(event.value ?? null)}
      />
    </ToolCell>
  );
  const weights = FONT_WEIGHT_OPTIONS.some((o) => o.v === text.weight)
    ? FONT_WEIGHT_OPTIONS
    : [
        ...FONT_WEIGHT_OPTIONS,
        { v: text.weight, label: String(text.weight) },
      ].sort((a, b) => a.v - b.v);
  const settings =
    kind === "text" ? (
      <>
        <Columns>
          <ToolCell id="tool.text.font" label="Font" span={2}>
            <Action
              id="value:tool.text.font"
              label="Font"
              style={menuWell}
              menu
              children={menuValue(text.font)}
              onActivate={(event) =>
                session.nativeRequest({
                  type: "font-menu",
                  row: "tool.text.font",
                  anchor: event.currentTarget,
                  current: text.font,
                })
              }
            />
          </ToolCell>
        </Columns>
        <Columns>
          {choice("text.weight", "Weight", text.weight, weights, (value) => {
            const weight = Number(value);
            if (Number.isFinite(weight) && weight > 0)
              commit("text", { weight });
          })}
          {number(
            "text.size",
            "Size",
            text.size,
            { symbol: "textformat.size" },
            (size) => commit("text", { size }),
            { min: 1, step: 1, precision: 1, unit: "px" },
          )}
        </Columns>
        <Columns>
          {number(
            "text.leading",
            "Leading",
            text.leading,
            { symbol: "text.leading" },
            (leading) => commit("text", { leading }),
            { min: 0.1, step: 0.05, precision: 2 },
          )}
          {number(
            "text.tracking",
            "Tracking",
            text.tracking,
            { symbol: "text.tracking" },
            (tracking) => commit("text", { tracking }),
            { step: 0.5, precision: 2, unit: "px" },
          )}
          <ToolCell id="tool.text.align" label="Alignment" plain>
            <SegmentedControl
              id="value:tool.text.align"
              label="Alignment"
              value={text.align}
              options={TEXT_ALIGN_OPTIONS}
              onChange={(align) => {
                if (align === "left" || align === "center" || align === "right")
                  commit("text", { align });
              }}
            />
          </ToolCell>
        </Columns>
        <Columns>
          {toggle("text.italic", "Italic", text.italic, (italic) =>
            commit("text", { italic }),
          )}
          <Column />
        </Columns>
      </>
    ) : kind === "shape" ? (
      <>
        <Columns>
          {choice(
            "shape.variant",
            "Variant",
            shape.variant,
            SHAPE_VARIANT_OPTIONS,
            (variant) => {
              if (typeof variant === "string" && variant)
                commit("shape", {
                  variant: variant as ToolState["defaults"]["shape"]["variant"],
                });
            },
          )}
          <Column />
        </Columns>
        <Columns>
          {number(
            "shape.cornerRadius",
            "Corner Radius",
            shape.cornerRadius,
            { symbol: "corner.top.left" },
            (cornerRadius) => commit("shape", { cornerRadius }),
            { min: 0, step: 1, precision: 1, unit: "px" },
          )}
          {number(
            "shape.sides",
            "Sides",
            shape.sides,
            { symbol: "hexagon" },
            (sides) => commit("shape", { sides }),
            { min: 3, max: 1000, step: 1, precision: 0 },
          )}
        </Columns>
      </>
    ) : (
      <Columns>
        {toggle("pen.closed", "Closed", pen.closed, (closed) =>
          commit("pen", { closed }),
        )}
        <Column />
      </Columns>
    );
  const paint = (id: string, title: string, field: ComponentChildren) => (
    <DisclosureGroup
      id={id}
      label={title}
      ruled
      open={!folded[id]}
      onChange={(open) => setFolded((was) => ({ ...was, [id]: !open }))}
    >
      {field}
    </DisclosureGroup>
  );
  const fill = (
    key: string,
    label: string,
    value: string,
    set: (value: string) => void,
  ) =>
    paint(
      "section:tool-fill",
      "Fill",
      <Columns>{colour(key, label, value, set)}</Columns>,
    );
  const line = (
    tool: "shape" | "pen",
    { stroke, strokeWidth }: { stroke: string; strokeWidth: number },
  ) =>
    paint(
      "section:tool-stroke",
      "Stroke",
      <>
        <Columns>
          {colour(`${tool}.stroke`, "Stroke", stroke, (stroke) =>
            commit(tool, { stroke }),
          )}
        </Columns>
        <Columns>
          {number(
            `${tool}.strokeWidth`,
            "Stroke Width",
            strokeWidth,
            { symbol: "stroke.width" },
            (strokeWidth) => commit(tool, { strokeWidth }),
            { min: 0, step: 0.5, precision: 2, unit: "px" },
          )}
          <Column />
        </Columns>
      </>,
    );
  return (
    <>
      <DisclosureGroup
        id="section:tool-defaults"
        label={
          kind === "text"
            ? "Text Tool"
            : kind === "shape"
              ? "Shape Tool"
              : "Pen Tool"
        }
        ruled
        open={!folded.tool}
        onChange={(open) => setFolded((was) => ({ ...was, tool: !open }))}
      >
        {settings}
      </DisclosureGroup>
      {kind === "text"
        ? fill("text.color", "Color", text.color, (color) =>
            commit("text", { color }),
          )
        : fill(
            `${kind}.fill`,
            "Fill",
            kind === "shape" ? shape.fill : pen.fill,
            (fill) => commit(kind, { fill }),
          )}
      {kind === "shape"
        ? line("shape", shape)
        : kind === "pen"
          ? line("pen", pen)
          : null}
    </>
  );
}

function InspectorSectionSlotView({
  entry,
  session,
}: {
  entry: InspectorSectionSlot;
  session: InspectorSession;
  key?: string;
}) {
  const [collapsed, setCollapsed] = useState(!!entry.collapsed);
  const label = entry.title ?? entry.slot;
  return (
    <div
      id={`slot:${entry.slot}:${entry.id}`}
      data-pm-slot={entry.slot}
      role="group"
      label={label}
      metadata={
        entry.owner
          ? { slot: entry.slot, owner: entry.owner }
          : { slot: entry.slot }
      }
      style={column}
    >
      {entry.title || entry.rows?.length || entry.text ? (
        <RuledSection
          id={`section:slot:${entry.id}`}
          label={label}
          open={!collapsed}
          onChange={(open) => setCollapsed(!open)}
        >
          {entry.rows?.map((row) => (
            <Property key={row.id} row={row} session={session} />
          ))}
          {entry.text ? (
            <text
              style={{
                color: token("colors.secondary"),
                fontSize: token("typography.body"),
                paddingLeft: token("metrics.inset"),
                paddingRight: token("metrics.inset"),
              }}
            >
              {entry.text}
            </text>
          ) : null}
        </RuledSection>
      ) : null}
    </div>
  );
}

const headingStyle = (quiet: boolean) =>
  quiet ? { color: token("colors.secondary") } : undefined;
/** The switch that turns one of a stack's items on and off. */
const enabled = (rows: Row[]) =>
  rows.find((row) => row.control.kind === "toggle" && row.label === "Enabled");
/** Shows and hides what a heading names. */
function Eye({
  row,
  name,
  session,
}: {
  row: Row;
  name: string;
  session: InspectorSession;
}) {
  const { control } = row;
  if (control.kind !== "toggle") return null;
  // Mute reads the other way round: on is silent.
  const mute = row.id === "content.audioMuted";
  const on = mute ? !control.value : control.value;
  const label = mute
    ? on
      ? "Mute"
      : "Unmute"
    : `${on ? "Hide" : "Show"} ${name}`;
  return (
    <Action
      id={`value:${row.id}`}
      label={label}
      value={on ? "on" : "off"}
      symbol={
        mute
          ? on
            ? "speaker.wave.2"
            : "speaker.slash"
          : on
            ? "eye"
            : "eye.slash"
      }
      style={{
        ...glyph,
        color: token(on ? "colors.secondary" : "colors.muted"),
      }}
      disabled={!!row.locked || !!row.disabled}
      onActivate={() =>
        session.send({
          type: "set-value",
          row: row.id,
          value: !control.value,
        })
      }
    />
  );
}
/** One of a section's stack (a mask, an audio effect): its name, what shows
 * it and what removes it. */
function StackHead({
  name,
  enabled: row,
  off,
  session,
  children,
}: {
  name: string;
  enabled?: Row;
  off?: boolean;
  session: InspectorSession;
  children?: ComponentChildren;
  key?: string;
}) {
  const hidden =
    off || (row?.control.kind === "toggle" && row.control.value === false);
  return (
    <>
      <div
        role="group"
        label={name}
        metadata={{ hoverGroup: "rest" }}
        onPointerDown={(event) => {
          if (row) requestRowMenu(event, row, session);
        }}
        style={{
          ...horizontal,
          height: token("metrics.inspector_row"),
          paddingLeft: token("metrics.inset"),
          paddingRight: token("metrics.inset"),
        }}
      >
        <text
          style={{
            color: token(hidden ? "colors.muted" : "colors.text"),
            fontSize: token("typography.label"),
            flexGrow: 1,
            overflow: "hidden",
            whiteSpace: "nowrap",
            textOverflow: "ellipsis",
          }}
        >
          {name}
        </text>
        {row ? <RowMarks row={row} session={session} /> : null}
        {row ? <Eye row={row} name={name} session={session} /> : null}
        {children}
      </div>
      {row ? <RowDetail row={row} session={session} /> : null}
    </>
  );
}
/** Nothing in it yet: a quiet title beside what adds something. */
const empty = ({ lines, section }: Part) =>
  !lines.length &&
  !section?.masks?.length &&
  !section?.animators?.length &&
  !section?.vectorAnimators?.length &&
  !section?.audioEffects?.length &&
  !section?.finishes?.length &&
  !section?.vectorActions?.length &&
  !section?.vectorDisclosure &&
  !section?.morph &&
  !section?.parts &&
  !section?.note &&
  section?.id !== "smart-controls";

export function InspectorPanel({
  session,
  effects,
  command,
}: {
  session: InspectorSession;
  effects?: { controller: EffectsController; rowHeight: number };
  command?: (name: string, args: Json[]) => void;
  key?: string;
}) {
  const [, refresh] = useState(0);
  // A layer without text animators keeps their section folded until asked.
  const [unopened, setUnopened] = useState(true);
  useLayoutEffect(
    () => session.subscribe(() => refresh((value) => value + 1)),
    [session],
  );
  const snapshot = session.inspect();
  // Parts cut out of a model's section (Fill, Stroke) keep their own folds.
  const folded = snapshot.folds ?? {};
  const target = snapshot.target;
  const toolState = session.toolState();
  const allSectionSlots = (() => {
    const merged: InspectorSectionSlot[] = [];
    const seen = new Set<string>();
    for (const entry of [
      ...(snapshot.sectionSlots ?? []),
      ...session.sectionSlots(),
    ]) {
      const key = `${entry.slot}:${entry.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      merged.push(entry);
    }
    return merged;
  })();
  const parts = compose(
    snapshot.sections,
    target.kind === "layers" ? target.first.type : "",
    target.kind === "layers" && !target.first.audio && !target.first.studio
      ? target.count
      : 0,
  );
  // Keep the newest animator in reach when adding from a scrolled timeline.
  if (target.kind === "layers" && target.first.type === "text") {
    const priority = (part: Part) => ["transform", "content", "animators"].indexOf(part.id);
    const rank = (part: Part) => priority(part) < 0 ? 3 : priority(part);
    parts.sort((a,b) => rank(a) - rank(b));
    const character = parts.find(part => part.id === "content");
    if (character) {
      character.title = "Character";
      // Keep secondary alignment, flip and skew tools available below the
      // five primary rows without displacing Character or Text Animators.
      const transform = parts.find(part => part.id === "transform");
      const appearance = parts.find(part => part.id === "appearance");
      if (transform && appearance && transform.lines.some(line => "labelled" in line)) {
        const secondary = transform.lines.filter(line => "slots" in line &&
          line.slots.some(slot => "flips" in slot || "align" in slot || "distribute" in slot));
        transform.lines = transform.lines.filter(line => !secondary.includes(line));
        appearance.lines.unshift(...secondary);
      }
    }
  }
  const animations = parts.findIndex(part => part.section?.animators?.length);
  if (animations > 0) parts.unshift(...parts.splice(animations, 1));
  const sectionIds = new Set(parts.flatMap(({ section }) => section?.id ?? []));
  // An extension's rows stand after the last part of the section they name.
  const closes = (part: Part, index: number) => {
    const next = parts[index + 1];
    if (next && !next.section) return undefined;
    for (let at = index; at >= 0; at--)
      if (parts[at].section) return parts[at].section!.id;
    return undefined;
  };
  const renderSlots = (slotId: string) =>
    allSectionSlots
      .filter((entry) => entry.slot === slotId)
      .map((entry) => (
        <InspectorSectionSlotView
          key={`${entry.slot}:${entry.id}`}
          entry={entry}
          session={session}
        />
      ));
  const trailingSlots = allSectionSlots.filter((entry) => {
    if (entry.slot === "inspector.section:bottom") return true;
    if (
      entry.slot === "inspector.section:top" ||
      entry.slot === "inspector.section:tool-defaults"
    )
      return false;
    const suffix = entry.slot.startsWith("inspector.section:")
      ? entry.slot.slice("inspector.section:".length)
      : "";
    return !sectionIds.has(suffix);
  });
  const last = parts.at(-1);
  // The panel ends on a heading with nothing open under it.
  const ends =
    target.kind === "layers" && !!last && !trailingSlots.length &&
    !allSectionSlots.some(({ slot }) => slot === `inspector.section:${last.section?.id}`) &&
    (empty(last) || !!(last.section ? last.section.collapsed : folded[last.id]));
  const cameraNamedForType =
    target.kind === "layers" &&
    target.count === 1 &&
    target.first.typeLabel === "Camera" &&
    target.first.name === "Camera";
  // A section's own action: a quiet text action at the trailing edge of its
  // heading (design language, Properties).
  const sectionAction = (
    section: (typeof snapshot.sections)[number],
    action: SectionAction,
    several: boolean,
  ) => {
    const label = sectionActions[action];
    if (!label) return null;
    return (
      <Action
        key={action}
        id={
          several
            ? `section-action:${section.id}:${action}`
            : `section-action:${section.id}`
        }
        label={label}
        symbol={sectionSymbols[action] ?? ""}
        children={sectionShort[action]}
        style={{
          ...(sectionShort[action]
            ? {
                paddingLeft: token("metrics.gap"),
                paddingRight: token("metrics.gap"),
              }
            : {}),
          color: token("colors.secondary"),
          fontSize: token("typography.label"),
          symbolSize: token("metrics.symbol_inline"),
        }}
        disabled={target.kind === "layers" && target.first.locked}
        onActivate={(event) =>
          action === "animator"
            ? session.nativeRequest({
                type: "animator-menu",
                anchor: event.currentTarget,
                items: section.presets ?? [],
              })
            : session.send({
                type: "section-action",
                section: section.id,
                action,
              })
        }
      />
    );
  };
  const [drop, setDrop] = useState(false);
  const canDrop =
    target.kind === "layers" &&
    target.first.acceptsEffects &&
    !target.first.locked;
  const accepts = (event: SurfaceEvent) =>
    canDrop &&
    event.drag?.types.includes("application/x-powermove-effect") &&
    event.drag.data !== undefined;
  const locked = target.kind === "layers" && target.first.locked;
  // The Comment tool's list stands in for Properties until it is put away;
  // picking the tool up again brings it back.
  const [putAway, setPutAway] = useState(false);
  const inHand = commenting(toolState?.tool);
  if (putAway && !inHand) setPutAway(false);
  const listing = inHand && !putAway && session.comments().length > 0;
  const content: ComponentChildren =
    target.kind === "no-project" ? (
      <EmptyState
        label="No Composition"
        explanation="Open a project to start editing."
        attr={{ symbol: "sidebar.trailing" }}
        action={null}
      />
    ) : listing ? (
      <CommentsList
        onProperties={() => setPutAway(true)}
        threads={session.comments()}
        command={(name, ...args) => command?.(name, args)}
      />
    ) : (
      <>
        {renderSlots("inspector.section:top")}
        {target.kind === "composition" && toolState ? (
          <ToolDefaultsSection toolState={toolState} session={session} />
        ) : null}
        {renderSlots("inspector.section:tool-defaults")}
        {target.kind === "layers" ? (
          <>
            {target.count === 1 && target.first.error ? (
              <div
                role="status"
                label={target.first.error}
                style={{
                  ...horizontal,
                  alignItems: "start",
                  gap: token("metrics.gap"),
                  paddingLeft: token("metrics.inset"),
                  paddingRight: token("metrics.inset"),
                  paddingTop: token("metrics.inner_radius"),
                  paddingBottom: token("metrics.inner_radius"),
                }}
              >
                <text
                  attr={{ symbol: "exclamationmark.triangle.fill" }}
                  style={{
                    color: token("colors.danger"),
                    symbolSize: token("metrics.symbol_inline"),
                    // Centred on the first line of the message, not its top.
                    paddingTop: token("metrics.inner_radius"),
                  }}
                />
                <text
                  style={{
                    color: token("colors.danger"),
                    fontSize: token("typography.body"),
                  }}
                >
                  {target.first.error}
                </text>
              </div>
            ) : null}
          </>
        ) : null}
        {parts.map((part, index) => {
          const section: Section = part.section ?? {
            id: part.id,
            title: part.title,
            collapsed: !!folded[part.id],
            rows: [],
          };
          const animators = section.id === "animators" && empty(part);
          const quiet =
            section.id === "effects" && effects
              ? effects.controller.snapshot().effectCount === 0
              : empty(part) && !animators;
          const after = closes(part, index);
          const character = part.title === "Character" && section.collapsed;
          const kept = (id: string) => character
            ? snapshot.sections.flatMap(({ rows }) => rows).find(row => row.id === id)?.control
            : undefined;
          const face = kept("content.font");
          const weight = kept("content.weight");
          const ink = kept("content.color");
          const weightName = weight && "options" in weight && !weight.mixed
            ? weight.options.map((o) => typeof o === "string" ? { v: o, label: o } : o)
                .find((o) => o.v === weight.value)?.label
            : undefined;
          return (
            <Fragment key={part.id}>
              <DisclosureGroup
                id={`section:${part.id}`}
                label={part.title}
                open={quiet || (!section.collapsed && !(animators && unopened))}
                inert={quiet}
                ruled
                style={
                  section.id === "vector-point"
                    ? { background: token("colors.accent_wash") }
                    : section.focused
                      ? { background: token("colors.selected_fill") }
                      : undefined
                }
                alwaysShowChevron
                headingStyle={headingStyle(quiet)}
                onChange={(open) =>
                  animators && unopened
                    ? (setUnopened(false),
                      section.collapsed &&
                        session.send({ type: "collapse", section: section.id, collapsed: false }))
                    : part.section
                    ? session.send({
                        type: "collapse",
                        section: section.id,
                        collapsed: !open,
                      })
                    : session.send({
                        type: "collapse",
                        section: `part:${part.id}`,
                        collapsed: !open,
                      })
                }
                accessory={
                  part.alignAcross ? (
                    <div style={{ ...horizontal, gap: token("space.hair") }}>
                      <AlignActions way="x" session={session} bare />
                      {section.id === "transform" ? (
                        <>
                          <div role="presentation" style={{ width: token("metrics.border"), height: token("space.xl"), marginLeft: token("space.hair"), background: token("colors.separator") }} />
                          <Action
                            id="section-action:transform:reset"
                            label="Reset Transform"
                            symbol="arrow.clockwise"
                            disabled={locked}
                            style={{ symbolSize: token("metrics.symbol_panel"), color: token("colors.secondary") }}
                            onActivate={() =>
                              session.send({ type: "section-action", section: section.id, action: "reset-transform" })
                            }
                          />
                        </>
                      ) : null}
                      {part.actions.map((action) =>
                        sectionAction(section, action, part.actions.length > 1),
                      )}
                    </div>
                  ) : section.vectorPathChoices ? (
                    <Action
                      id="vector:choose-path"
                      label="Choose Path"
                      symbol="chevron.up.chevron.down"
                      menu
                      onActivate={(event) =>
                        session.nativeRequest({
                          type: "vector-menu",
                          anchor: event.currentTarget,
                          items: section.vectorPathChoices!,
                        })
                      }
                    />
                  ) : section.vectorMenu ? (
                    <Action
                      id="vector:add-animator"
                      label="Add Vector Animator"
                      symbol="plus"
                      menu
                      disabled={locked}
                      style={glyph}
                      onActivate={(event) =>
                        session.nativeRequest({
                          type: "vector-menu",
                          anchor: event.currentTarget,
                          items: section.vectorMenu!,
                        })
                      }
                    />
                  ) : section.id === "vector-fill" &&
                    section.rows.length === 0 ? (
                    <Action
                      id="vector:add-fill"
                      label="Add Fill"
                      symbol="plus"
                      disabled={locked}
                      onActivate={() =>
                        session.send({
                          type: "vector-action",
                          action: "add-fill",
                        })
                      }
                    />
                  ) : section.audioMenu ? (
                    <div
                      style={{ ...horizontal, gap: token("metrics.border") }}
                    >
                      {section.audioEffects?.length ? (
                        <Action
                          id="audio:bypass"
                          label={
                            section.audioBypassed
                              ? "Turn Audio Effects Back On"
                              : "Bypass Audio Effects"
                          }
                          tooltip="Before and After"
                          children="Bypass"
                          active={section.audioBypassed}
                          disabled={locked}
                          style={{
                            paddingLeft: token("metrics.gap"),
                            paddingRight: token("metrics.gap"),
                            color: section.audioBypassed
                              ? token("colors.accent")
                              : token("colors.muted"),
                            fontSize: token("typography.label"),
                          }}
                          onActivate={() =>
                            session.send({
                              type: "audio-action",
                              action: "bypass",
                            })
                          }
                        />
                      ) : null}
                      <Action
                        id="audio:add-effect"
                        label="Add Audio Effect"
                        symbol="plus"
                        style={glyph}
                        menu
                        disabled={locked}
                        onActivate={(event) =>
                          session.nativeRequest({
                            type: "audio-menu",
                            anchor: event.currentTarget,
                            items: section.audioMenu!,
                          })
                        }
                      />
                    </div>
                  ) : section.id === "effects" && effects ? (
                    <Action
                      id="inspector:add-effect"
                      label="Add effect"
                      symbol="plus"
                      style={glyph}
                      disabled={target.kind !== "layers" || target.first.locked}
                      onActivate={() => {
                        void effects.controller.add().catch(session.onError);
                      }}
                    />
                  ) : part.power ? (
                    <PowerAction
                      power={part.power}
                      name={part.title}
                      session={session}
                    />
                  ) : part.eye || part.tools?.length ? (
                    <div
                      style={{ ...horizontal, gap: token("metrics.border") }}
                    >
                      {part.tools?.map((tool, index) => (
                        <ToolAction
                          key={String(index)}
                          tool={tool}
                          session={session}
                        />
                      ))}
                      {part.eye ? (
                        <Eye row={part.eye} name="Layer" session={session} />
                      ) : null}
                    </div>
                  ) : face?.kind === "font" && typeof face.value === "string" && !part.actions.length ? (
                    <div style={{ ...horizontal, gap: token("metrics.gap") }}>
                      <text style={{ ...caption, maxWidth: token("metrics.value_column"), overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {[face.value, weightName].filter(Boolean).join(" ")}
                      </text>
                      {ink?.kind === "colour" && typeof ink.value === "string" ? (
                        <div role="presentation" metadata={{ materialSwatch: ink.value }}
                          style={{ width: token("metrics.symbol_panel"), height: token("metrics.symbol_panel"), flexShrink: 0, borderRadius: token("radius.xs"),
                            borderWidth: token("metrics.border"), borderColor: token("colors.separator") }} />
                      ) : null}
                    </div>
                  ) : part.actions.length ? (
                    <div
                      style={{ ...horizontal, gap: token("metrics.border") }}
                    >
                      {part.actions.map((action) =>
                        sectionAction(section, action, part.actions.length > 1),
                      )}
                    </div>
                  ) : undefined
                }
              >
                {animators ? (
                  <text role="status" style={{ ...caption, ...vectorInset, whiteSpace: "normal" }}>
                    Press + to animate this text by character, word or line.
                  </text>
                ) : null}
                {section.id === "smart-controls" && !part.lines.length ? (
                  <text role="status" style={{ ...caption, ...vectorInset }}>
                    Right-click a child layer’s property to add it here.
                  </text>
                ) : null}
                {section.morph ? (
                  <div
                    style={{
                      ...horizontal,
                      ...vectorInset,
                      gap: token("metrics.gap"),
                    }}
                  >
                    <MorphTile shape={section.morph.from} />
                    <text attr={{ symbol: "arrow.right" }} style={caption} />
                    <MorphTile shape={section.morph.to} />
                  </div>
                ) : null}
                {section.vectorAnimators?.length ? (
                  <VectorAnimatorStack
                    session={session}
                    animators={section.vectorAnimators}
                    locked={locked}
                  />
                ) : null}
                {section.id === "effects" && effects ? (
                  <EffectControls {...effects} embedded />
                ) : null}
                {section.finishes ? (
                  <FinishShelf
                    finishes={section.finishes}
                    disabled={target.kind === "layers" && target.first.locked}
                    session={session}
                  />
                ) : null}
                {section.animators?.slice().reverse().map((animator, i) => (
                  <TextAnimatorGroup
                    newest={i === 0}
                    key={`${target.kind === "layers" ? target.key : ""}:${animator.id}`}
                    animator={animator}
                    session={session}
                    locked={target.kind === "layers" && target.first.locked}
                  />
                ))}
                {section.audioEffects?.flatMap((fx) => [
                  <StackHead
                    key={fx.id}
                    name={fx.name}
                    enabled={enabled(fx.rows)}
                    off={!fx.on}
                    session={session}
                  >
                    <Action
                      id={`remove-audio:${fx.id}`}
                      label={`Remove ${fx.name}`}
                      tooltip="Remove Audio Effect"
                      symbol="minus"
                      style={glyph}
                      disabled={locked}
                      onActivate={() =>
                        session.send({
                          type: "audio-action",
                          action: "remove",
                          effect: fx.id,
                        })
                      }
                    />
                  </StackHead>,
                  ...(fx.graph
                    ? [<AudioGraph key={`${fx.id}:graph`} card={fx} />]
                    : []),
                  ...fx.rows
                    .filter((row) => row !== enabled(fx.rows))
                    .map((row) => (
                      <Property key={row.id} row={row} session={session} />
                    )),
                ])}
                {section.masks?.flatMap((mask) => [
                  <StackHead
                    key={mask.id}
                    name={mask.name}
                    enabled={enabled(mask.rows)}
                    session={session}
                  >
                    <Action
                      id={`remove-mask:${mask.id}`}
                      label={`Remove ${mask.name}`}
                      tooltip="Remove Mask"
                      symbol="minus"
                      style={glyph}
                      disabled={target.kind === "layers" && target.first.locked}
                      onActivate={() =>
                        session.send({ type: "remove-mask", mask: mask.id })
                      }
                    />
                  </StackHead>,
                  <Lines
                    key={`${mask.id}:rows`}
                    lines={arrange(
                      mask.rows.filter((row) => row !== enabled(mask.rows)),
                    )}
                    session={session}
                  />,
                ])}
                {section.parts ? (
                  <PartsTree
                    key={section.parts.layer}
                    parts={section.parts}
                    rows={section.rows}
                    session={session}
                    locked={target.kind === "layers" && target.first.locked}
                  />
                ) : (
                  <Lines lines={part.lines} session={session} />
                )}
                {section.vectorActions?.length ? (
                  <VectorActions
                    session={session}
                    actions={section.vectorActions}
                    locked={locked}
                  />
                ) : null}
                {section.vectorDisclosure ? (
                  <DisclosureGroup
                    id={`section:${section.vectorDisclosure.id}`}
                    label={section.vectorDisclosure.title}
                    open={!section.vectorDisclosure.collapsed}
                    onChange={(open) =>
                      session.send({
                        type: "collapse",
                        section: section.vectorDisclosure!.id,
                        collapsed: !open,
                      })
                    }
                  >
                    {section.vectorDisclosure.rows.map((row) => (
                      <Property key={row.id} row={row} session={session} />
                    ))}
                    {section.vectorDisclosure.vectorActions ? (
                      <VectorActions
                        session={session}
                        locked={locked}
                        actions={section.vectorDisclosure.vectorActions}
                      />
                    ) : null}
                  </DisclosureGroup>
                ) : null}
                {section.note ? (
                  <text
                    style={{
                      color: token("colors.muted"),
                      fontSize: token("typography.minimum"),
                      paddingLeft: token("metrics.inset"),
                      paddingRight: token("metrics.inset"),
                      paddingBottom: token("metrics.inner_radius"),
                    }}
                  >
                    {section.note}
                  </text>
                ) : null}
              </DisclosureGroup>
              {after ? renderSlots(`inspector.section:${after}`) : null}
            </Fragment>
          );
        })}
        {trailingSlots.map((entry) => (
          <InspectorSectionSlotView
            key={`${entry.slot}:${entry.id}`}
            entry={entry}
            session={session}
          />
        ))}
        {target.kind === "composition" ? (
          <text
            style={{
              color: token("colors.muted"),
              fontSize: token("typography.minimum"),
              paddingLeft: token("metrics.inset"),
              paddingRight: token("metrics.inset"),
              paddingTop: token("metrics.inset"),
            }}
          >
            Select a layer to edit its properties.
          </text>
        ) : null}
      </>
    );
  return (
    <div
      id="inspector"
      role="group"
      label="Properties"
      style={{
        ...column,
        background: token("colors.panel"),
        borderRadius: token("metrics.panel_radius"),
      }}
    >
      <div
        id="inspector:header"
        data-pm-slot="header"
        style={{
          ...horizontal,
          gap: token("metrics.gap"),
          height: token("metrics.header"),
          paddingLeft: token("metrics.inset"),
          paddingRight: token("metrics.inset"),
        }}
      >
        <text
          style={{
            color: token("colors.text"),
            fontSize: token("typography.title"),
            fontWeight: token("typography.semibold_weight"),
          }}
        >
          Properties
        </text>
        {target.kind === "layers" ? (
          <div
            role="heading"
            label={
              target.count > 1
                ? `${target.count} layers selected`
                : cameraNamedForType
                  ? `${target.first.name} layer`
                  : `${target.first.name}, ${target.first.typeLabel.toLowerCase().replace(/\b3d\b/g, "3D")} layer`
            }
            style={{
              ...horizontal,
              gap: token("metrics.gap"),
              flexGrow: 1,
              flexShrink: 1,
              minWidth: 0,
              overflow: "hidden",
            }}
          >
            <div
              style={{
                width: token("metrics.border"),
                height: token("space.xl"),
                background: token("colors.separator"),
              }}
            />
            <text
              id="inspector:layer-icon"
              attr={{ symbol: target.count > 1 ? "square.stack" :
                target.first.type === "text" ? "textformat" :
                target.first.audio ? "waveform" :
                target.first.type === "image" ? "photo" :
                target.first.type === "video" ? "film" : "square.on.square" }}
              title={target.first.typeLabel}
              style={{
                color: token("colors.channel_blue"),
                symbolSize: token("metrics.symbol_panel"),
                flexShrink: 0,
              }}
            />
            <text
              title={target.first.name}
              style={{
                color: token("colors.text"),
                fontSize: token("typography.body"),
                flexShrink: 1,
                minWidth: 0,
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
            >
              {target.count > 1 ? `${target.count} Layers` : target.first.name}
            </text>
            {target.first.locked ? (
              <text
                attr={{ symbol: "lock" }}
                title="Locked layers can’t be edited."
                style={{
                  color: token("colors.muted"),
                  symbolSize: token("metrics.symbol_inline"),
                }}
              />
            ) : null}
          </div>
        ) : null}
        {!effects && target.kind === "layers" && target.first.acceptsEffects ? (
          <Action
            id="inspector:add-effect"
            label="Add Effect"
            disabled={target.first.locked}
            onActivate={(event) =>
              session.nativeRequest({
                type: "add-effect-menu",
                anchor: event.currentTarget,
                target: target.first.id,
              })
            }
          />
        ) : null}
      </div>
      <scroll
        id="inspector:content"
        role="group"
        label="Properties"
        state={{ drop: drop && canDrop }}
        style={{
          ...column,
          // Closed, the last heading ends the panel: no strip under it.
          ...(ends ? {} : { paddingBottom: token("metrics.inset") }),
          ...(drop && canDrop
            ? { background: token("colors.accent_wash") }
            : {}),
        }}
        preventDefault={{ dragover: true, drop: true }}
        onDragOver={(event) => setDrop(!!accepts(event))}
        onDragLeave={() => setDrop(false)}
        onDrop={(event) => {
          setDrop(false);
          if (accepts(event) && target.kind === "layers")
            session.send({
              type: "drop-effect",
              effect: event.drag!.data!,
              target: target.first.id,
            });
        }}
      >
        {content}
      </scroll>
    </div>
  );
}
