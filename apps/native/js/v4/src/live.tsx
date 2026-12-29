/**
 * `powermove/live`: a panel's live parts, ready made. The selection, the
 * playhead, and the selected layer's own fields: they drag, take arithmetic,
 * key, undo and show mixed values as the Properties panel's do, because they
 * are the same bindings. Nothing here needs `activate` or `ctx`.
 */
import { useContext, useEffect, useState } from "preact/hooks";
import {
  Checkbox,
  ColourWell,
  DisclosureGroup,
  InspectorRow,
  NumberField,
  PopUpButton,
  SegmentedControl,
  TextField,
  ToolbarItem,
  token,
  type HostRows,
  type Option,
  type SegmentOption,
} from "./components/index";
import type { ExportJob, ExportOptions, ImportedAsset } from "./builtin";
import type { HostClient, LayerValues } from "./host-api";
import type { SurfaceProps } from "./jsx-runtime";
import { Label } from "./label";
import type { Json } from "./protocol";

type Style = NonNullable<SurfaceProps["style"]>;
interface Binding {
  handle: string;
  channels: string[];
}
interface Bound<T> {
  binding: Binding;
  value: T;
  mixed?: boolean;
  disabled?: boolean;
}
export interface Axis extends Bound<number> {
  /** "X", "Y", "Z"; none for a single number. */
  axis?: string;
  unit?: string;
  step: number;
  precision?: number;
  min?: number;
  max?: number;
}
/** What a row is edited with. */
export type FieldControl =
  | { kind: "number" | "point"; axes: Axis[] }
  | ({ kind: "text"; multiline?: boolean } & Bound<string>)
  | ({
      kind: "choice" | "font";
      options: (string | Option)[];
      rows?: HostRows;
    } & Bound<Json>)
  | ({ kind: "toggle" } & Bound<boolean>)
  | ({
      kind: "colour";
      hex?: string;
      opacity?: number;
      hexBinding?: Binding;
      opacityBinding?: Binding;
    } & Bound<string>)
  | ({ kind: "fill"; description: string } & Bound<Json>)
  | { kind: "gradient"; start: string; end: string }
  | ({ kind: "segmented"; options: SegmentOption[] } & Bound<string>)
  | { kind: "status"; value: string };
/** One property of the selection. */
export interface FieldRow {
  id: string;
  label: string;
  control: FieldControl;
  locked?: boolean;
  disabled?: boolean;
  hidden?: boolean;
  /** None: it cannot be keyed. */
  animation?: "static" | "animated" | "key-at-playhead";
}
/** A group of properties, as the Properties panel orders them. */
export interface FieldSection {
  id: string;
  title: string;
  rows: FieldRow[];
}
export interface Fields {
  /** What is selected; null for nothing (rows are then the composition's). */
  layer: { id: string; name: string; type: string; locked: boolean } | null;
  /** How many layers are selected. */
  count: number;
  sections: FieldSection[];
  /** A row by id ("position", "content.size"), or undefined when the
   * selection has no such property. */
  get(id: string): FieldRow | undefined;
}
/** A layer as `useSelection` and `useProject` give it. */
export interface LiveLayer {
  id: string;
  name: string;
  type: string;
  start: number;
  end: number;
  duration: number;
  content?: any;
  [key: string]: any;
}
export interface LiveProject {
  composition: {
    name?: string;
    fps: number;
    duration: number;
    width?: number;
    height?: number;
    [key: string]: any;
  };
  /** The open composition's layers, top first. */
  layers: LiveLayer[];
  [key: string]: any;
}

type LiveEvent =
  | "selection"
  | "document"
  | "time"
  | "playback"
  | "tool"
  | "export";
interface Connection {
  host: HostClient;
  on(event: LiveEvent, handler: (payload: any) => unknown): () => void;
  platform(operation: string, input?: unknown): Promise<any>;
  report(error: unknown): void;
}
let app: Connection | undefined;
function connection(): Connection {
  if (!app) throw new Error("powermove/live works inside a panel");
  return app;
}
/** The realm's entry calls this before a panel mounts; panels never do. */
export function connectLive(next: Connection) {
  app = next;
}

/** A value read again whenever one of `events` happens, shared by every
 * component that uses it. Reads never overlap. */
function shared<T>(
  first: T,
  events: LiveEvent[],
  read: (last: T) => Promise<T>,
  options: {
    skip?: (event: string, payload: any, last: T) => boolean;
    left?: () => Promise<void>;
  } = {},
) {
  let value = first;
  let busy = false;
  let again = false;
  let stops: (() => void)[] = [];
  const listeners = new Set<() => void>();
  const refresh = async () => {
    if (busy) {
      again = true;
      return;
    }
    busy = true;
    try {
      do {
        again = false;
        try {
          value = await read(value);
          for (const listener of [...listeners]) listener();
        } catch (error) {
          app?.report(error);
        }
      } while (again && listeners.size);
      if (!listeners.size) await options.left?.();
    } finally {
      busy = false;
    }
  };
  return {
    get: () => value,
    refresh,
    use(): T {
      const [, draw] = useState(0);
      useEffect(() => {
        const listener = () => draw((n) => n + 1);
        listeners.add(listener);
        if (listeners.size === 1) {
          stops = events.map((event) =>
            connection().on(event, (payload) => {
              if (!options.skip?.(event, payload, value)) void refresh();
            }),
          );
          void refresh();
        } else listener();
        return () => {
          listeners.delete(listener);
          if (listeners.size) return;
          for (const stop of stops.splice(0)) stop();
          if (!busy) void options.left?.();
        };
      }, []);
      return value;
    },
  };
}

const NO_PROJECT: LiveProject = {
  composition: { fps: 30, duration: 0 },
  layers: [],
};
const project = shared<LiveProject>(NO_PROJECT, ["document"], async () => {
  const value = (await connection().host.query("project")).value as any;
  return value?.composition
    ? { ...value, layers: value.layers ?? [] }
    : NO_PROJECT;
});
/** The open composition and its layers, as they change. */
export function useProject(): LiveProject {
  return project.use();
}
const selection = shared<LiveLayer[]>(
  [],
  ["selection", "document"],
  async () => {
    const value = (await connection().host.query("selection")).value as any;
    return value?.selectedLayers ?? [];
  },
);
/** The selected layers, as they change. */
export function useSelection(): LiveLayer[] {
  return selection.use();
}
let clock = { time: 0, playing: false };
const playhead = shared(clock, ["time", "playback"], async () => clock, {
  skip(event, payload) {
    clock = {
      time: typeof payload?.time === "number" ? payload.time : clock.time,
      playing:
        typeof payload?.playing === "boolean" ? payload.playing : clock.playing,
    };
    return false;
  },
});
/** The playhead, about thirty times a second while it plays. Use it only in
 * the small component that shows the time, so the panel is not redrawn. */
export function usePlayhead(): { time: number; playing: boolean } {
  const [, started] = useState(0);
  const value = playhead.use();
  useEffect(() => {
    void connection()
      .host.query("time")
      .then((ack) => {
        const now = ack.value as any;
        if (typeof now === "number") clock = { ...clock, time: now };
        else if (now)
          clock = {
            time: now.time ?? clock.time,
            playing: now.playing ?? clock.playing,
          };
        void playhead.refresh();
        started((n) => n + 1);
      })
      .catch(connection().report);
  }, []);
  return value;
}

/** What the last "tool" event said; it is ahead of the app's own answer. */
let held: string | undefined;
const tool = shared(
  "select",
  ["tool"],
  async () =>
    held ??
    ((await connection().host.query("project", ["tool"])).value as any)?.tool ??
    "select",
  {
    skip(_event, payload) {
      if (typeof payload?.tool === "string")
        held = payload.tool.replace(/^tool(.)/, (_: string, c: string) =>
          c.toLowerCase(),
        );
      return false;
    },
    // Nobody listens now: ask again next time.
    left: async () => void (held = undefined),
  },
);
/** The tool in hand, as it changes: `run("toolPen")` and its key switch it. */
export function useTool(): string {
  return tool.use();
}
const exported = shared<ExportJob[]>([], ["export"], async () =>
  ((await connection().platform("ext.exports.list", {})) as ExportJob[])
    .slice()
    .reverse(),
);
/** This project's exports, newest first, as they go: `{ id, name, format,
 * status, progress: { fraction }, path, error }`. The person's own and an
 * agent's too. */
export function useExports(): ExportJob[] {
  return exported.use();
}
/** Renders to a file: `startExport({ format: "gif", path: "~/Desktop/Loop.gif" })`.
 * It shows in `useExports` at once. */
export async function startExport(
  options: ExportOptions = {},
): Promise<ExportJob | undefined> {
  try {
    const job = await connection().platform("ext.exports.start", options);
    void exported.refresh();
    return job;
  } catch (error) {
    connection().report(error);
  }
}
/** Stops an export, or takes it out of the line. */
export async function cancelExport(id: string) {
  try {
    await connection().platform("ext.exports.cancel", { id });
    void exported.refresh();
  } catch (error) {
    connection().report(error);
  }
}
/** Brings files into the project: `const [shot] = await importMedia()` opens
 * the system's picker and answers with the new media once it is in the
 * project, ready to use by its `id`; `importMedia(paths)` takes files already
 * known (a drop). Empty when the person cancelled or nothing could be read,
 * and then the person is told why. */
export async function importMedia(
  paths?: string[] | null,
  options: { addToTimeline?: boolean; folder?: string; title?: string } = {},
): Promise<ImportedAsset[]> {
  const { title, ...into } = options;
  try {
    paths ??= await connection().platform("ext.dialogs.openFiles", {
      title: title ?? "Import Media",
      multiple: true,
    });
    if (!paths?.length) return [];
    const { assets, failed } = await connection().platform(
      "ext.media.importFiles",
      { paths, ...into },
    );
    for (const { name, error } of failed) {
      connection().report(new Error(name ? `${name}: ${error}` : error));
    }
    return assets;
  } catch (error) {
    connection().report(error);
    return [];
  }
}
const NO_VALUES: LayerValues = { time: 0, layers: {} };
/** Several layers' properties at the playhead, with their keyframes, as they
 * change: `useValues(ids, ["opacity"]).layers[id]?.opacity` is `{ value,
 * keyframes: [{ time, value }] }`. For lists and timelines; a layer's own
 * controls are `<Field>`. Ten times a second at most. */
export function useValues(ids: string[], paths?: string[]): LayerValues {
  const [values, set] = useState(NO_VALUES);
  useEffect(() => {
    if (!ids.length) {
      set(NO_VALUES);
      return;
    }
    let live = true;
    let busy = false;
    let again = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      if (busy || timer !== undefined) {
        again = true;
        return;
      }
      busy = true;
      again = false;
      try {
        const next = await connection().host.values(
          ids,
          paths ? { paths } : {},
        );
        if (live) set(next);
      } catch (error) {
        // A layer removed a moment ago: the next project names the ones left.
        if (
          live &&
          !/no such layer|unknown layer|not found/i.test(String(error))
        )
          app?.report(error);
      } finally {
        busy = false;
      }
      if (!live) return;
      timer = setTimeout(() => {
        timer = undefined;
        if (again && live) void read();
      }, 100);
    };
    const stops = (["document", "time"] as const).map((event) =>
      connection().on(event, () => void read()),
    );
    void read();
    return () => {
      live = false;
      clearTimeout(timer);
      for (const stop of stops) stop();
    };
  }, [JSON.stringify([ids, paths])]);
  return values;
}

/** A row's bindings, which the host must know before its fields work. */
function bindings(row: FieldRow): Binding[] {
  const c = row.control;
  if (c.kind === "status" || c.kind === "gradient") return [];
  if ("axes" in c) return c.axes.map((axis) => axis.binding);
  return [
    c.binding,
    ...(c.kind === "colour" ? [c.hexBinding, c.opacityBinding] : []),
  ].filter((b): b is Binding => !!b);
}
const every = (section: any): FieldRow[] => [
  ...(section.rows ?? []),
  ...[section.animators, section.vectorAnimators, section.masks].flatMap(
    (group) => (group ?? []).flatMap((item: any) => item.rows ?? []),
  ),
  ...(section.vectorDisclosure ? every(section.vectorDisclosure) : []),
];
const bound = new Map<string, string>();
/** Rows some component shows: only these are bound. */
const shown = new Map<string, number>();
interface FieldState {
  fields: Fields;
  rows: Map<string, FieldRow>;
  moves: boolean;
  at: number;
}
const NO_FIELDS: Fields = {
  layer: null,
  count: 0,
  sections: [],
  get: () => undefined,
};
const fields = shared<FieldState>(
  { fields: NO_FIELDS, rows: new Map(), moves: false, at: 0 },
  ["selection", "document", "time", "playback"],
  async () => {
    const { host } = connection();
    const shot = ((await host.command("panel.inspector", { type: "read" }))
      .value ?? {}) as any;
    const sections: FieldSection[] = (shot.sections ?? []).map(
      (section: any) => ({
        id: section.id,
        title: section.title,
        rows: every(section).filter((row) => !row.hidden),
      }),
    );
    const rows = new Map<string, FieldRow>();
    for (const section of shot.sections ?? [])
      for (const row of every(section)) rows.set(row.id, row);
    const want = new Map<string, string[]>();
    for (const id of shown.keys()) {
      const row = rows.get(id);
      if (row)
        for (const { handle, channels } of bindings(row))
          want.set(handle, channels);
    }
    for (const [handle, channels] of want) {
      const key = JSON.stringify(channels);
      if (bound.get(handle) === key) continue;
      if (bound.delete(handle)) await host.disposeBinding(handle);
      await host.registerBinding(handle, channels);
      bound.set(handle, key);
    }
    for (const handle of [...bound.keys()])
      if (!want.has(handle)) {
        bound.delete(handle);
        await host.disposeBinding(handle);
      }
    const target = shot.target;
    const first = target?.kind === "layers" ? target.first : null;
    return {
      rows,
      at: Date.now(),
      moves:
        [...rows.values()].some(
          (row) => !!row.animation && row.animation !== "static",
        ) || !first,
      fields: {
        layer: first
          ? {
              id: first.id,
              name: first.name,
              type: first.type,
              locked: !!first.locked,
            }
          : null,
        count: first ? target.count : 0,
        sections,
        get: (id) => rows.get(id),
      },
    };
  },
  {
    // The time changes only keyed values; ten times a second is enough to
    // follow them while it plays.
    skip: (event, payload, last) =>
      event === "time" &&
      (!last.moves ||
        (payload?.playing === true && Date.now() - last.at < 100)),
    async left() {
      for (const handle of [...bound.keys()]) {
        bound.delete(handle);
        await connection()
          .host.disposeBinding(handle)
          .catch(() => {});
      }
    },
  },
);
/** The selection's properties: everything the Properties panel can edit. */
export function useFields(): Fields {
  return fields.use().fields;
}
/** A row as it is now, its fields bound while the component is shown. */
function useRow(id: string): { row?: FieldRow; ready: boolean } {
  const state = fields.use();
  useEffect(() => {
    shown.set(id, (shown.get(id) ?? 0) + 1);
    void fields.refresh();
    return () => {
      const left = (shown.get(id) ?? 1) - 1;
      if (left) shown.set(id, left);
      else shown.delete(id);
    };
  }, [id]);
  const row = state.rows.get(id);
  return {
    row,
    ready: !!row && bindings(row).every((b) => bound.has(b.handle)),
  };
}
async function send(intent: Json) {
  try {
    await connection().host.command("panel.inspector", intent);
    await fields.refresh();
  } catch (error) {
    connection().report(error);
  }
}
/** Sets a property of the selection, as typing in its field does. */
export function setField(id: string, value: Json) {
  return send({ type: "set-value", row: id, value });
}
/** Adds or removes a keyframe at the playhead, as a field's diamond does.
 * `all` removes every keyframe (After Effects' stopwatch turned off). */
export function toggleKey(id: string, all = false) {
  return send({ type: "key", row: id, removeAnimation: all });
}

export interface FieldProps {
  /** The property's row id: "position", "opacity", "content.size". */
  row: string;
  /** Only this axis of a point: 0 is X, 1 is Y, 2 is Z. */
  axis?: number;
  label?: string;
  /** Given to each control. */
  style?: Style;
  key?: string | number;
}
/** The live control of one property: a number that drags, a pop-up, a colour
 * well, a check, whatever it is edited with. Draws nothing when the
 * selection has no such property. */
export function Field({ row: id, axis: only, label, style }: FieldProps) {
  const { row, ready } = useRow(id);
  const named = useContext(Label) !== undefined;
  if (!row) return null;
  const control = row.control;
  const name = label ?? row.label;
  const off = !!row.disabled || !!row.locked || !ready;
  if (control.kind === "status")
    return (
      <text style={{ color: token("colors.muted"), ...style }}>
        {control.value}
      </text>
    );
  if (control.kind === "gradient") return null;
  if ("axes" in control)
    return (
      <>
        {control.axes.map((axis, index) =>
          only !== undefined && only !== index ? null : (
            <NumberField
              key={axis.axis ?? index}
              id={`field:${id}:${index}`}
              label={axis.axis ? `${name} ${axis.axis}` : name}
              binding={axis.binding.handle}
              value={axis.value}
              mixed={axis.mixed}
              disabled={off || axis.disabled}
              unit={axis.unit}
              step={axis.step}
              precision={axis.precision}
              min={axis.min}
              max={axis.max}
              style={style}
            />
          ),
        )}
      </>
    );
  const common = {
    id: `field:${id}`,
    label: name,
    binding: control.binding.handle,
    mixed: control.mixed,
    disabled: off || control.disabled,
    style,
  };
  switch (control.kind) {
    case "text":
      return (
        <TextField
          {...common}
          value={control.value}
          multiline={control.multiline}
        />
      );
    case "toggle":
      return (
        <Checkbox
          {...common}
          label={named ? undefined : name}
          value={control.value}
        />
      );
    case "colour":
      return <ColourWell {...common} value={control.value} />;
    case "choice":
      return (
        <PopUpButton
          {...common}
          value={control.value}
          options={control.options}
          rows={control.rows}
        />
      );
    case "segmented":
      return (
        <SegmentedControl
          id={common.id}
          label={name}
          disabled={common.disabled}
          style={style}
          value={control.value}
          options={control.options}
          onChange={(value) => void setField(id, value)}
        />
      );
    case "font":
      return (
        <button
          id={common.id}
          label={name}
          title={name}
          disabled={common.disabled}
          aria-haspopup="menu"
          onClick={async (event) => {
            const current =
              typeof control.value === "string" ? control.value : undefined;
            const choice = await connection().platform("fontMenu", {
              anchor: event.currentTarget,
              current,
            });
            if (typeof choice === "string") await setField(id, choice);
          }}
          style={{
            height: token("metrics.field"),
            paddingLeft: token("space.sm"),
            alignItems: "center",
            background: token("colors.field"),
            borderRadius: token("metrics.control_radius"),
            color: token("colors.text"),
            fontSize: token("typography.body"),
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
            ...style,
          }}
        >
          {typeof control.value === "string" ? control.value : "Mixed"}
        </button>
      );
    case "fill":
      return (
        <text style={{ color: token("colors.secondary"), ...style }}>
          {control.description}
        </text>
      );
  }
}
/** A property's keyframe mark: outline when still, half when animated, full
 * on a keyframe; a click keys it. `symbols` swaps the marks ("stopwatch"). */
export function KeyButton({
  row: id,
  symbols = ["diamond", "diamond.lefthalf.filled", "diamond.fill"],
  style,
}: {
  row: string;
  symbols?: [still: string, animated: string, onKey: string];
  style?: Style;
  key?: string | number;
}) {
  const row = fields.use().rows.get(id);
  if (!row?.animation) return null;
  const at = ["static", "animated", "key-at-playhead"].indexOf(row.animation);
  return (
    <ToolbarItem
      id={`key:${id}`}
      label={`Keyframe, ${row.label}`}
      title={`Keyframe, ${row.label}`}
      disabled={!!row.disabled || !!row.locked}
      attr={{ symbol: symbols[Math.max(0, at)]! }}
      onClick={() => void toggleKey(id)}
      style={{
        color: token(at > 0 ? "colors.accent" : "colors.muted"),
        symbolSize: token("metrics.symbol_inline"),
        ...style,
      }}
    />
  );
}
/** A property on a line of its own: its name, its control, its key mark. */
export function PropertyRow({
  row: id,
  label,
  style,
}: {
  row: string;
  label?: string;
  style?: Style;
  key?: string | number;
}) {
  const row = fields.use().rows.get(id);
  if (!row) return null;
  return (
    <InspectorRow
      label={label ?? row.label}
      trailing={<KeyButton row={id} />}
      style={style}
    >
      <Field row={id} />
    </InspectorRow>
  );
}
/** A whole group under its heading: `<PropertySection id="transform" />`. */
export function PropertySection({
  id,
  title,
  open: first = true,
}: {
  id: string;
  title?: string;
  open?: boolean;
  key?: string | number;
}) {
  const section = useFields().sections.find((s) => s.id === id);
  const [open, setOpen] = useState(first);
  if (!section?.rows.length) return null;
  return (
    <DisclosureGroup
      label={title ?? section.title}
      open={open}
      onChange={setOpen}
    >
      {open
        ? section.rows.map((row) => <PropertyRow key={row.id} row={row.id} />)
        : null}
    </DisclosureGroup>
  );
}

/** Runs one of the editor's own commands by name, as its key or menu does
 * (`pm.commands.list()` names them). A failure is reported, not thrown. */
export async function run(command: string, ...args: Json[]) {
  try {
    return await connection().platform("ext.workspace.runCommand", {
      name: command,
      args,
    });
  } catch (error) {
    connection().report(error);
  }
}
/** One undoable edit in `pm.edit`'s commands (`set_layer`, `set_content`, `edit_timing`…). */
export async function edit(label: string, ...commands: Json[]) {
  try {
    await connection().host.apply(label, commands);
  } catch (error) {
    connection().report(error);
  }
}
/** One row of `openMenu`: `"-"` is a line between rows. */
export type MenuRow =
  | "-"
  | {
      label: string;
      /** What it does: a function, or one of the editor's commands by name,
       * whose key the row then shows. */
      run?: () => unknown;
      command?: string;
      args?: Json[];
      checked?: boolean;
      disabled?: boolean;
      /** A title above the rows after it. */
      header?: boolean;
      /** A submenu. */
      items?: MenuRow[];
    };
/** The system's menu at the pointer, for a button's `onClick` or a row's
 * `onContextMenu`; the chosen row runs. */
export async function openMenu(rows: MenuRow[]) {
  const chosen = new Map<string, () => unknown>();
  const convert = (row: MenuRow): Json => {
    if (row === "-") return { separator: true };
    const { label, checked = false, disabled = false } = row;
    if (row.header) return { label, header: true };
    const action =
      row.run ??
      (row.command ? () => run(row.command!, ...(row.args ?? [])) : undefined);
    // The host shows the key of the command a row is named after.
    const id =
      row.command && !chosen.has(row.command)
        ? row.command
        : `row:${chosen.size}`;
    if (action) chosen.set(id, action);
    return {
      id,
      label,
      checked,
      disabled: disabled || (!action && !row.items),
      ...(row.items ? { children: row.items.map(convert) } : {}),
    };
  };
  try {
    const id = await connection().platform("contextMenu", rows.map(convert));
    if (typeof id === "string") await chosen.get(id)?.();
  } catch (error) {
    connection().report(error);
  }
}
/** A drag that shows as it goes and is one Undo step: `step` with the edit
 * commands it stands for now, planned from where it began; then `commit`,
 * or `cancel` to put everything back. Steps made faster than they apply are
 * skipped, never queued. */
export function gesture(label: string) {
  const host = connection().host;
  const begun = host.beginGesture(label);
  let next: Json[] | undefined;
  let last: Promise<unknown> | undefined;
  const drain = async () => {
    try {
      while (next) {
        const commands = next;
        next = undefined;
        await host.stepGesture(await begun, commands);
      }
    } catch (error) {
      connection().report(error);
    } finally {
      last = undefined;
    }
  };
  const end = async (how: "commitGesture" | "cancelGesture") => {
    if (how === "cancelGesture") next = undefined;
    await last;
    try {
      await host[how](await begun);
    } catch (error) {
      connection().report(error);
    }
  };
  return {
    step(...commands: Json[]) {
      next = commands;
      last ??= drain();
    },
    commit: () => end("commitGesture"),
    cancel: () => end("cancelGesture"),
  };
}
/** Selects layers by id. */
export async function select(...ids: string[]) {
  try {
    await connection().host.select(ids);
  } catch (error) {
    connection().report(error);
  }
}
/** Seconds as `0:00:04:15`; `hours: false` leaves them out. */
export function timecode(seconds: number, fps: number, hours = true): string {
  const rate = Math.max(1, Math.round(fps));
  const frames = Math.max(0, Math.round(seconds * fps));
  const two = (n: number) => String(Math.floor(n)).padStart(2, "0");
  const rest = `${two((frames / rate / 60) % 60)}:${two((frames / rate) % 60)}:${two(frames % rate)}`;
  return hours ? `${Math.floor(frames / rate / 3600)}:${rest}` : rest;
}
