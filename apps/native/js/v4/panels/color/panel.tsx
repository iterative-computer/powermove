import { useLayoutEffect, useState } from "preact/hooks";
import * as UI from "../../src/components";
import type { SurfaceEvent } from "../../src/protocol";
import {
  ColorModel,
  type Intent,
  type MenuItem,
  type ParameterRow,
} from "./model";
import {
  CST,
  CST_SECTIONS,
  CURVES,
  EXPORT_CDL,
  IMPORT_CDL,
  LOAD_LUT,
  LUT,
  PANEL_ID,
  PANEL_TITLE,
  WHEELS,
  WHEELS_OF,
  WHEEL_SECTIONS,
  addSlot,
  coverage,
  curveGroup,
  grade,
  move,
  names,
  parameter,
  wheelGroup,
  type GradeEffect,
} from "./contract";

const t = UI.token;
const stop = (e: SurfaceEvent) => e.stopPropagation();

export interface ColorProps {
  controller: ColorModel;
  /** Runs an app command (Load LUT…). */
  command: (name: string) => void;
}

/** What the panel's Add menu offers, in the order a colourist reaches for
 * them; a LUT and a CDL come from a file. */
const ADD_ITEMS: MenuItem[] = [
  { id: WHEELS, label: "Color Wheels" },
  { id: CURVES, label: "Curve" },
  { id: CST, label: "Color Space Transform" },
  null,
  { id: "lut", label: "LUT…" },
  { id: "import-cdl", label: "CDL…" },
];

/** The tools a clip can still be given, each a quiet section with its plus. */
const EMPTY_SECTIONS = [
  {
    definition: WHEELS,
    id: WHEELS,
    title: "Color Wheels",
    label: "Add Color Wheels",
  },
  { definition: CURVES, id: CURVES, title: "Curve", label: "Add Curve" },
  {
    definition: CST,
    id: CST,
    title: "Color Space Transform",
    label: "Add Color Space Transform",
  },
  { definition: LUT, id: "lut", title: "LUT", label: "Load LUT…" },
];

/** The selected layer's grade, by tool: Color Wheels, Curves, LUT, and any
 * other grading effect (an extension's included). One family with
 * Properties: its header's actions, its layer heading, a ruled section per
 * grade with its values on the same grid; the wheels and curves are the
 * instruments. */
export function ColorPanel({ controller: c, command }: ColorProps) {
  const [p, update] = useState(c.snapshot());
  useLayoutEffect(() => c.subscribe(() => update(c.snapshot())), [c]);
  // Every grading row projected: the whole list, each tool disclosed. A
  // grade folded here is folded in this panel only.
  useLayoutEffect(() => {
    for (const intent of coverage(p)) c.send(intent);
  }, [p]);
  const [folded, fold] = useState<ReadonlySet<string>>(new Set());
  const editable = p.target === "Layer" && !p.locked;
  const send = (intent: Intent) => {
    if (editable) c.send(intent);
  };
  // Every grade in the order it applies (the effect stack's), each named so
  // two of a kind can be told apart.
  const tools = grade(p);
  const titles = names(tools);
  const firstWheels = tools.find((g) => g.header.definition === WHEELS);
  const slot = addSlot(tools);
  // Values on the panel's grid, two to a line under their names.
  const grid = (
    key: string,
    list: (ParameterRow | undefined)[],
    label?: string,
  ) => {
    const rows = list.filter((row): row is ParameterRow => !!row);
    return rows.length ? (
      <UI.Values key={key} label={label}>
        {rows.map((row) => control(row, p.locked, c))}
      </UI.Values>
    ) : null;
  };
  // Another grade goes after the last one, in one Undo step; a curve starts
  // on Master (its Channel pop-up chooses another).
  const add = (choice: string | null) => {
    if (!editable || !choice) return;
    if (choice === "lut") command(LOAD_LUT);
    else if (choice === "import-cdl") command(IMPORT_CDL);
    else
      send({
        type: "add",
        definition: choice,
        ...(slot === undefined ? {} : { slot }),
        ...(choice === CURVES ? { parameters: { channel: 0 } } : {}),
      });
  };
  const menu = (items: MenuItem[]) =>
    c.platform.contextMenu(items).catch((error) => {
      c.platform.report(error);
      return null;
    });
  // Balance and Tone, then the four wheels.
  const wheelControls = (g: GradeEffect) => [
    grid(
      `${g.header.id}:balance`,
      WHEEL_SECTIONS.slice(0, 2).flatMap((s) =>
        s.keys.map((k) => parameter(g, k)),
      ),
      "Balance and Tone",
    ),
    <Wheels key={`${g.header.id}:wheels`} g={g} locked={p.locked} model={c} />,
  ];
  const body = (g: GradeEffect) => {
    const channel = parameter(g, "channel");
    return g.header.definition === WHEELS
      ? wheelControls(g)
      : g.header.definition === CURVES
        ? [
            // The section is named for its channel: the menu needs no name.
            channel ? (
              <UI.Values key="channel">
                {control(channel, p.locked, c, { bare: true, wide: true })}
              </UI.Values>
            ) : null,
            <CurveControl key="curve" g={g} locked={p.locked} />,
          ]
        : g.header.definition === CST
          ? sections(g, CST_SECTIONS)
          : grid("values", g.parameters);
  };
  // A grade's controls by its parts; any row no part names follows them, so
  // nothing is ever left out.
  function sections(g: GradeEffect, parts: typeof CST_SECTIONS) {
    const named = new Set(parts.flatMap((s) => s.keys));
    return [
      ...parts.map((s) =>
        grid(
          `${g.header.id}:${s.title}`,
          s.keys.map((k) => parameter(g, k)),
          s.title,
        ),
      ),
      grid(
        `${g.header.id}:rest`,
        g.parameters.filter((r) => !named.has(r.parameter.key ?? "")),
      ),
    ];
  }
  return (
    <div
      id={PANEL_ID}
      role="group"
      label={PANEL_TITLE}
      metadata={{ panel: PANEL_ID }}
      style={{
        background: t("colors.panel"),
        borderRadius: t("metrics.panel_radius"),
        display: "flex",
        flexDirection: "column",
      }}
    >
      <Header
        canAdd={editable}
        canExport={p.target === "Layer" && !!firstWheels}
        onAdd={() => void menu(ADD_ITEMS).then(add)}
        onMore={() =>
          void menu([
            { id: "import", label: "Import CDL…", disabled: !editable },
            {
              id: "export",
              label: "Export CDL…",
              disabled: !(p.target === "Layer" && firstWheels),
            },
          ]).then((choice) => {
            if (choice === "import" && editable) command(IMPORT_CDL);
            if (choice === "export" && firstWheels) command(EXPORT_CDL);
          })
        }
      />
      {p.target !== "Layer" ? (
        <UI.EmptyState
          label={p.target === "NoProject" ? "No Composition" : "No Selection"}
          explanation={
            p.target === "NoProject"
              ? "Open a project to start grading."
              : p.target === "NoSelection"
                ? "Select a layer to grade it."
                : "This kind of layer can’t be graded."
          }
          attr={{ symbol: "camera.filters" }}
          action={null}
        />
      ) : (
        <scroll
          id={`${PANEL_ID}:content`}
          role="group"
          label={PANEL_TITLE}
          style={{ display: "flex", flexDirection: "column" }}
        >
          <Heading title={p.name} detail={p.typeLabel} locked={p.locked} />
          {tools.map((g, i) => {
            const id = g.header.id;
            const title = titles[i];
            const up = move(tools, i, -1);
            const down = move(tools, i, 1);
            return (
              <UI.Section
                key={id}
                id={`${PANEL_ID}:grade:${id}`}
                label={title}
                open={!folded.has(id)}
                onChange={(open) => {
                  const next = new Set(folded);
                  if (open) next.delete(id);
                  else next.add(id);
                  fold(next);
                }}
                // Its order, Reset and Remove, as Effect Controls' header
                // menu offers them.
                onPointerDown={(e: SurfaceEvent) => {
                  if (e.button !== 2) return;
                  stop(e);
                  if (!editable) return;
                  void menu([
                    { id: "up", label: "Move Up", disabled: !up },
                    { id: "down", label: "Move Down", disabled: !down },
                    null,
                    { id: "reset", label: "Reset" },
                    { id: "remove", label: "Remove" },
                  ]).then((choice) => {
                    if (choice === "up" && up) send(up);
                    else if (choice === "down" && down) send(down);
                    else if (choice === "reset" || choice === "remove")
                      send({ type: choice, id });
                  });
                }}
                headingStyle={
                  g.header.enabled ? undefined : { color: t("colors.muted") }
                }
                actions={[
                  <UI.SectionEye
                    key="on"
                    id={`${PANEL_ID}:on:${id}`}
                    name={title}
                    on={g.header.enabled}
                    disabled={!editable}
                    onActivate={() => send({ type: "toggle", id })}
                  />,
                  <UI.SectionAction
                    key="reset"
                    id={`${PANEL_ID}:reset:${id}`}
                    label={`Reset ${title}`}
                    title="Reset"
                    symbol="arrow.counterclockwise"
                    disabled={!editable}
                    onActivate={() => send({ type: "reset", id })}
                  />,
                  <UI.SectionAction
                    key="remove"
                    id={`${PANEL_ID}:remove:${id}`}
                    label={`Remove ${title}`}
                    title="Remove"
                    symbol="minus"
                    disabled={!editable}
                    onActivate={() => send({ type: "remove", id })}
                  />,
                ]}
              >
                {body(g)}
              </UI.Section>
            );
          })}
          <AddGrade
            editable={editable}
            on={new Set(tools.map((g) => g.header.definition))}
            onAdd={add}
          />
        </scroll>
      )}
    </div>
  );
}

/** The panel's own header: its title (the tab shows it when tabbed) and its
 * actions at the trailing edge, as Properties' Add Effect: Add a grade, and
 * a CDL's Import and Export. */
function Header({
  canAdd,
  canExport,
  onAdd,
  onMore,
}: {
  canAdd: boolean;
  canExport: boolean;
  onAdd: () => void;
  onMore: () => void;
}) {
  return (
    <div
      id={`${PANEL_ID}:header`}
      data-pm-slot="header"
      style={{
        display: "flex",
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        height: t("metrics.header"),
        paddingLeft: t("metrics.inset"),
        paddingRight: t("metrics.inset"),
      }}
    >
      <text
        style={{
          color: t("colors.text"),
          fontSize: t("typography.title"),
          fontWeight: t("typography.semibold_weight"),
        }}
      >
        {PANEL_TITLE}
      </text>
      <div style={{ display: "flex", flexDirection: "row" }}>
        <UI.ToolbarItem
          id={`${PANEL_ID}:add`}
          label="Add Grade"
          title="Add Grade"
          aria-haspopup="menu"
          disabled={!canAdd}
          metadata={{ symbol: "plus" }}
          onKeyDown={stop}
          onClick={(e) => {
            stop(e);
            if (canAdd) onAdd();
          }}
        />
        <UI.ToolbarItem
          id={`${PANEL_ID}:cdl`}
          label="CDL"
          title="Import or Export CDL"
          aria-haspopup="menu"
          disabled={!canAdd && !canExport}
          metadata={{ symbol: "ellipsis.circle" }}
          onKeyDown={stop}
          onClick={(e) => {
            stop(e);
            if (canAdd || canExport) onMore();
          }}
        />
      </div>
    </div>
  );
}

/** Always last: a section for each tool the clip has none of yet, its plus
 * adding it below the grades there are. The header's plus adds any tool,
 * another of one the clip has included. */
function AddGrade({
  editable,
  on,
  onAdd,
}: {
  editable: boolean;
  /** The definitions of the grades the clip has. */
  on: ReadonlySet<string | undefined>;
  onAdd: (choice: string) => void;
}) {
  return (
    <div
      id={`${PANEL_ID}:add-row`}
      role="group"
      label={on.size ? "Add Another Grade" : "Add a Grade"}
      style={{
        display: "flex",
        flexDirection: "column",
        paddingBottom: t("metrics.inset"),
        flexShrink: 0,
      }}
    >
      {EMPTY_SECTIONS.filter((s) => !on.has(s.definition)).map((s) => (
        <UI.Section
          key={s.id}
          label={s.title}
          open
          inert
          onChange={() => {}}
          actions={
            <UI.SectionAction
              id={`${PANEL_ID}:add:${s.id}`}
              label={s.label}
              symbol="plus"
              disabled={!editable}
              onActivate={() => onAdd(s.id)}
            />
          }
        />
      ))}
    </div>
  );
}

/** Lift, Gamma, Gain and Offset: each a drawn wheel over its master and
 * its red, green and blue (as Resolve shows them). The wheels go in two
 * pairs, so a narrow panel shows them two across and a wide one four (never
 * three and one), and every wheel grows with the panel's width. */
function Wheels({
  g,
  locked,
  model,
}: {
  key?: string;
  g: GradeEffect;
  locked: boolean;
  model: ColorModel;
}) {
  const pairs = [WHEELS_OF.slice(0, 2), WHEELS_OF.slice(2, 4)];
  return (
    <div
      role="group"
      label="Wheels"
      style={{
        display: "flex",
        flexDirection: "row",
        flexWrap: "wrap",
        // On a wide panel the row is centred, its plates at their largest.
        justifyContent: "center",
        columnGap: t("metrics.gap"),
        rowGap: t("metrics.gap"),
        paddingTop: t("metrics.gap"),
        paddingBottom: t("metrics.gap"),
        paddingLeft: t("metrics.inset"),
        paddingRight: t("metrics.inset"),
      }}
    >
      {pairs.map((pair) => (
        <div
          key={pair[0].key}
          style={{
            display: "flex",
            flexDirection: "row",
            columnGap: t("metrics.gap"),
            flexGrow: 1,
            flexBasis: t("metrics.grade_pair"),
            minWidth: t("metrics.grade_pair"),
            maxWidth: t("metrics.grade_pair_max"),
            justifyContent: "center",
          }}
        >
          {pair.map((w) => (
            <Wheel key={w.key} g={g} w={w} locked={locked} model={model} />
          ))}
        </div>
      ))}
    </div>
  );
}

const CHANNELS = [
  { name: "Red", ink: "channel_red" },
  { name: "Green", ink: "channel_green" },
  { name: "Blue", ink: "channel_blue" },
] as const;

/** One instrument: its name, the wheel (its master a strip under it) and its
 * red, green and blue joined in one well, on one plate. */
function Wheel({
  g,
  w,
  locked,
  model,
}: {
  key?: string;
  g: GradeEffect;
  w: (typeof WHEELS_OF)[number];
  locked: boolean;
  model: ColorModel;
}) {
  const group = wheelGroup(g, w.key);
  const master = parameter(g, `${w.key}Master`);
  const rgb = (group?.value ?? [w.neutral, w.neutral, w.neutral]) as [
    number,
    number,
    number,
  ];
  // A grade that is off can still be set up before it is turned on.
  const disabled = locked || !group;
  return (
    <div
      role="group"
      label={w.title}
      data-pm-variant="plate"
      style={{
        display: "flex",
        flexDirection: "column",
        alignItems: "stretch",
        gap: t("metrics.gap"),
        padding: t("metrics.gap"),
        flexGrow: 1,
        flexBasis: t("metrics.grade_wheel"),
        // A wheel stops growing at its largest; the plate with it.
        maxWidth: t("metrics.grade_wheel_max"),
      }}
    >
      <text
        style={{
          color: t("colors.secondary"),
          fontSize: t("typography.label"),
          fontWeight: t("typography.semibold_weight"),
          textAlign: "center",
        }}
      >
        {w.title}
      </text>
      {group && (
        <UI.ColorWheel
          id={`${PANEL_ID}:wheel:${g.header.id}:${w.key}`}
          label={`${w.title} colour`}
          binding={group.binding}
          value={rgb}
          neutral={w.neutral}
          min={w.range[0]}
          max={w.range[1]}
          {...(master
            ? {
                master: {
                  value: master.parameter.value as number,
                  min: master.parameter.min ?? w.range[0],
                  max: master.parameter.max ?? w.range[1],
                  // Its strip under the wheel sets it (unless it is
                  // locked or keyed read-only here).
                  ...(locked || master.parameter.readonly
                    ? {}
                    : { binding: master.parameter.binding }),
                },
              }
            : {})}
          disabled={disabled}
          onKeyDown={stop}
        />
      )}
      {/* The master is the strip the wheel draws under itself; a channel's
          ink says which it is. */}
      <UI.Cell
        role="group"
        label={`${w.title} red, green and blue`}
        style={{ flexGrow: 0 }}
      >
        {CHANNELS.flatMap(({ name, ink }, i) => {
          const row = parameter(g, `${w.key}${name}`);
          if (!row) return [];
          const p = row.parameter;
          return [
            ...(i ? [<UI.Cut key={`cut-${name}`} />] : []),
            <UI.NumberField
              key={name}
              id={`${PANEL_ID}:field:${row.id}`}
              label={`${w.title} ${name}`}
              title={`${w.title} ${name}`}
              binding={p.binding}
              value={p.value as number}
              step={p.step}
              min={p.min}
              max={p.max}
              precision={2}
              mixed={p.mixed}
              disabled={locked || p.readonly}
              onKeyDown={stop}
              onClick={stop}
              onPointerDown={menuFor(row, model)}
              style={{ color: t(`colors.${ink}`) }}
            />,
          ];
        })}
      </UI.Cell>
    </div>
  );
}

/** One curve's drawn editor, on the panel's inset. */
function CurveControl({
  g,
  locked,
}: {
  key?: string;
  g: GradeEffect;
  locked: boolean;
}) {
  const group = curveGroup(g);
  if (!group) return null;
  const channel = Number(parameter(g, "channel")?.parameter.value ?? 0);
  return (
    <div
      role="group"
      label="Curve"
      style={{
        paddingTop: t("metrics.inner_radius"),
        paddingBottom: t("metrics.gap"),
        paddingLeft: t("metrics.inset"),
        paddingRight: t("metrics.inset"),
      }}
    >
      <UI.CurveEditor
        id={`${PANEL_ID}:curve:${g.header.id}`}
        label="Curve"
        binding={group.binding}
        value={group.value}
        channel={channel}
        disabled={locked}
        onKeyDown={stop}
        style={{ maxWidth: t("metrics.curve_editor_wide") }}
      />
    </div>
  );
}

function Heading({
  title,
  detail,
  locked,
}: {
  title: string;
  detail: string;
  locked: boolean;
}) {
  // As Properties names its layer: the label rank, the kind after the name
  // in the muted ink, a lock when it can't be edited.
  return (
    <div
      role="heading"
      label={detail ? `${title} · ${detail}` : title}
      style={{
        display: "flex",
        flexDirection: "row",
        alignItems: "center",
        gap: t("metrics.inner_radius"),
        height: t("metrics.row"),
        minHeight: t("metrics.row"),
        marginTop: t("metrics.pill_inset"),
        paddingLeft: t("metrics.inset"),
        paddingRight: t("metrics.inset"),
      }}
    >
      <text
        title={title}
        style={{
          color: t("colors.text"),
          fontSize: t("typography.label"),
          fontWeight: t("typography.semibold_weight"),
          whiteSpace: "nowrap",
          overflow: "hidden",
          textOverflow: "ellipsis",
        }}
      >
        {title}
      </text>
      {detail && (
        <text
          style={{
            color: t("colors.muted"),
            fontSize: t("typography.label"),
            whiteSpace: "nowrap",
          }}
        >
          {`· ${detail}`}
        </text>
      )}
      {locked && (
        <text
          attr={{ symbol: "lock" }}
          title="Locked layers can’t be edited."
          style={{
            color: t("colors.muted"),
            symbolSize: t("metrics.symbol_inline"),
          }}
        />
      )}
    </div>
  );
}

/** A right click on a value offers Reset. */
const menuFor = (row: ParameterRow, model: ColorModel) => (e: SurfaceEvent) => {
  if (e.button !== 2) return;
  stop(e);
  void model.controlMenu(row).catch((error) => model.platform.report(error));
};

/** One value on the grid: its field in a well, under its name, and its
 * keyframe mark at the well's end. */
function control(
  row: ParameterRow,
  locked: boolean,
  model: ColorModel,
  place: { bare?: boolean; wide?: boolean } = {},
) {
  const p = row.parameter;
  const disabled = locked || p.readonly;
  const common = {
    id: `${PANEL_ID}:field:${row.id}`,
    label: p.label,
    binding: p.binding,
    disabled,
    mixed: p.mixed,
    onKeyDown: stop,
    onClick: stop,
  };
  const quiet = locked || !row.enabled;
  const field =
    p.control === "toggle" ? (
      <UI.Checkbox {...common} value={p.value as boolean} />
    ) : p.control === "color" ? (
      <UI.ColourWell {...common} value={p.value as string} />
    ) : p.control === "choice" ? (
      <UI.PopUpButton {...common} value={p.value} options={p.options ?? []} />
    ) : p.control === "number" ? (
      <UI.NumberField
        {...common}
        value={p.value as number}
        step={p.step}
        min={p.min}
        max={p.max}
        precision={p.precision}
        unit={p.unit}
      />
    ) : (
      <text
        style={{ color: t("colors.muted"), fontSize: t("typography.body") }}
      >
        {typeof p.value === "string" || typeof p.value === "number"
          ? String(p.value)
          : "Custom value"}
      </text>
    );
  return (
    <UI.Value
      key={row.id}
      label={p.label}
      {...place}
      check={p.control === "toggle"}
      plain={p.control === "opaque"}
      metadata={{ parameter: p.id }}
      onPointerDown={menuFor(row, model)}
      style={quiet ? { color: t("colors.muted") } : undefined}
      trailing={
        // A menu's well shows the mark only once it is animated, so its
        // chevrons never move; its own menu keys it.
        p.control === "choice" && !p.animated ? null : (
          <UI.KeyMark
            label={p.label}
            state={p.keyAtPlayhead ? "key" : p.animated ? "animated" : "still"}
            disabled={disabled}
            onActivate={(e) =>
              model.send({
                type: "parameter",
                id: p.id,
                action: e.altKey ? "stopwatch" : "diamond",
              })
            }
          />
        )
      }
    >
      {field}
    </UI.Value>
  );
}
