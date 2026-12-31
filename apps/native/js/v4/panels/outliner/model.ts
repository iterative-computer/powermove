/**
 * The Outliner's model: the open composition's 3D scene as the native side
 * tells it (`outliner.state`), the rows the panel shows of it, and what a row
 * asks for (`panel.outliner`: a selection, or one Undo step).
 */
export const COMMAND = "panel.outliner";

/** One part of an imported model. */
export interface Part {
  v: string;
  label: string;
  raw?: string;
  alias?: string;
  material?: string;
  group?: string;
  swatch?: string | null;
  depth: number;
  parent: string | null;
  children: number;
  visible: boolean;
  edited: boolean;
}
/** One layer of the scene, or a group or null that carries some. */
export interface SceneRow {
  id: string;
  label: string;
  kind: string;
  depth: number;
  parent: string | null;
  children: number;
  visible: boolean;
  locked: boolean;
  selected: boolean;
  parts: Part[];
}
export interface SceneState {
  open: boolean;
  rows: SceneRow[];
  /** The model part Properties shows. */
  part: { layer: string; key: string } | null;
}
export type SceneAction =
  | { type: "select"; layers: string[]; part?: string }
  | { type: "visible"; layer: string; part?: string; value: boolean }
  | { type: "rename"; layer: string; name: string };

/** One line of the tree. */
export interface Line {
  key: string;
  kind: "layer" | "folder" | "part";
  layer: string;
  label: string;
  title: string;
  depth: number;
  /** The scene's kind of the layer (`kindSymbol`). */
  mark: string;
  part?: string;
  swatch?: string | null;
  /** Unset: nothing is under it. */
  open?: boolean;
  /** At the row's end: how many it holds, else what it is or is made of. */
  detail: string;
  visible: boolean;
  /** Something that carries it is hidden, so it is not drawn either. */
  dimmed: boolean;
  locked: boolean;
  selected: boolean;
  edited: boolean;
}
/** A layer's mark, as the timeline draws its kind. */
export const marks: Record<string, string> = {
  model3d: "cube",
  light3d: "lightbulb",
  camera3d: "camera",
  text: "textformat",
  shape: "square.on.circle",
  solid: "square.fill",
  image: "photo",
  video: "film",
  precomp: "rectangle.stack",
  group: "square.stack",
  null: "xmark.square",
  extension: "wand.and.rays",
};
/** What a layer with nothing under it says it is. */
const kinds: Record<string, string> = {
  model3d: "Model",
  light3d: "Light",
  camera3d: "Camera",
  text: "Text",
  shape: "Shape",
  solid: "Solid",
  image: "Image",
  video: "Video",
  precomp: "Composition",
  group: "Group",
  null: "Null",
};
export const layerKey = (id: string) => `layer:${id}`;
export const partKey = (layer: string, part: string) => `part:${layer}:${part}`;
export const folderKey = (layer: string, name: string) =>
  `folder:${layer}:${name}`;

const plain = (s: string) => s.toLowerCase().replace(/[\s._-]+/g, "");

export interface View {
  query: string;
  /** Parts as the model's file nests them, not in named folders. */
  original: boolean;
  /** Disclosures the person opened or closed. */
  open: ReadonlyMap<string, boolean>;
}

/** The rows on show, in order. */
export function lines(state: SceneState, view: View): Line[] {
  const query = plain(view.query);
  const { part } = state;
  const byId = new Map(state.rows.map((row) => [row.id, row]));
  const models = state.rows.filter((row) => row.parts.length);
  const matches = (words: (string | null | undefined)[]) =>
    words.some((word) => word && plain(word).includes(query));
  const found = new Map<string, Part[]>();
  const kept = new Set<string>();
  if (query)
    for (const row of state.rows) {
      const parts = row.parts.filter((p) =>
        matches([p.label, p.raw, p.alias, p.material, p.group]),
      );
      found.set(row.id, parts);
      if (!parts.length && !matches([row.label])) continue;
      // What carries a match stays, so its place still reads.
      for (
        let at: SceneRow | undefined = row;
        at && !kept.has(at.id);
        at = at.parent ? byId.get(at.parent) : undefined
      )
        kept.add(at.id);
    }
  const isOpen = (key: string, otherwise: boolean) =>
    query ? true : (view.open.get(key) ?? otherwise);

  const out: Line[] = [];
  const shut = new Set<string>();
  const hidden = new Set<string>();
  for (const row of state.rows) {
    const under = row.parent !== null;
    const off = under && hidden.has(row.parent!);
    if (off || !row.visible) hidden.add(row.id);
    if (query ? !kept.has(row.id) : under && shut.has(row.parent!)) {
      shut.add(row.id);
      continue;
    }
    const key = layerKey(row.id);
    const parts = query ? found.get(row.id)! : row.parts;
    // A scene's layers stand open; a model's parts wait to be asked for,
    // unless one is selected, it carries layers or it is the only model.
    const open = isOpen(
      key,
      !row.parts.length ||
        row.children > 0 ||
        models.length === 1 ||
        part?.layer === row.id,
    );
    if (!open) shut.add(row.id);
    const active = part?.layer === row.id ? part.key : null;
    out.push({
      key,
      kind: "layer",
      layer: row.id,
      label: row.label,
      title: row.label,
      depth: row.depth,
      mark: row.kind,
      open: row.children || parts.length ? open : undefined,
      detail:
        String(row.children + parts.length || "") || (kinds[row.kind] ?? ""),
      visible: row.visible,
      dimmed: off,
      locked: row.locked,
      selected: row.selected && active === null,
      edited: false,
    });
    if (open && parts.length)
      out.push(
        ...partLines(row, parts, active, off, query !== "", view, isOpen),
      );
  }
  return out;
}

/** A part's material, unless its name says it already ("Glass #2"). */
const madeOf = ({ label, material = "" }: Part) =>
  label.replace(/ #\d+$/, "") === material ? "" : material;

function partLines(
  row: SceneRow,
  parts: Part[],
  active: string | null,
  off: boolean,
  searching: boolean,
  view: View,
  isOpen: (key: string, otherwise: boolean) => boolean,
): Line[] {
  const out: Line[] = [];
  const line = (part: Part, depth: number, open?: boolean): Line => ({
    key: partKey(row.id, part.v),
    kind: "part",
    layer: row.id,
    part: part.v,
    label: (view.original ? part.raw : part.alias) || part.label,
    title: [part.raw || part.label, part.material].filter(Boolean).join(" · "),
    depth: row.depth + 1 + depth,
    mark: "part",
    swatch: part.swatch,
    open,
    detail: open === undefined ? madeOf(part) : String(part.children),
    visible: part.visible,
    dimmed: off || !row.visible,
    locked: row.locked,
    selected: row.selected && part.v === active,
    edited: part.edited,
  });
  if (!view.original && parts.some((p) => p.group)) {
    const folders = new Map<string, Part[]>();
    for (const part of parts) {
      const name = part.group || "Other";
      const list = folders.get(name);
      if (list) list.push(part);
      else folders.set(name, [part]);
    }
    for (const [name, inside] of folders) {
      const key = folderKey(row.id, name);
      const open = isOpen(
        key,
        inside.some((p) => p.v === active),
      );
      out.push({
        key,
        kind: "folder",
        layer: row.id,
        label: name,
        title: name,
        depth: row.depth + 1,
        mark: "folder",
        open,
        detail: String(inside.length),
        visible: true,
        dimmed: off || !row.visible,
        locked: row.locked,
        selected: false,
        edited: false,
      });
      if (open) out.push(...inside.map((part) => line(part, 1)));
    }
    return out;
  }
  if (searching) return parts.map((part) => line(part, 0));
  // The parts that lead to the selected one stand open with it.
  const byKey = new Map(parts.map((part) => [part.v, part]));
  const leads = new Set<string>();
  for (
    let at = active === null ? undefined : byKey.get(active);
    at && !leads.has(at.v);
    at = at.parent === null ? undefined : byKey.get(at.parent)
  )
    leads.add(at.v);
  const siblings = new Map<string | null, number>();
  for (const { parent } of parts)
    siblings.set(parent, (siblings.get(parent) ?? 0) + 1);
  const shut = new Set<string>();
  for (const part of parts) {
    if (part.parent !== null && shut.has(part.parent)) {
      shut.add(part.v);
      continue;
    }
    const open = part.children
      ? isOpen(
          partKey(row.id, part.v),
          leads.has(part.v) || siblings.get(part.parent) === 1,
        )
      : undefined;
    if (open === false) shut.add(part.v);
    out.push(line(part, part.depth, open));
  }
  return out;
}

/** The layers a click on `line` leaves selected: that one, the span from the
 * last one clicked (Shift), or the others with it added or taken (Command). */
export function pick(
  state: SceneState,
  shown: Line[],
  line: Line,
  anchor: string | null,
  keys: { shift?: boolean; command?: boolean },
): string[] {
  const chosen = state.rows.filter((row) => row.selected).map((row) => row.id);
  if (keys.shift && anchor) {
    const order = shown.filter((l) => l.kind === "layer").map((l) => l.layer);
    const [a, b] = [order.indexOf(anchor), order.indexOf(line.layer)];
    if (a >= 0 && b >= 0)
      return order.slice(Math.min(a, b), Math.max(a, b) + 1);
  }
  if (keys.command)
    return chosen.includes(line.layer)
      ? chosen.filter((id) => id !== line.layer)
      : [...chosen, line.layer];
  return [line.layer];
}

/** Reads and drives the native side, one request at a time. */
export class OutlinerModel {
  private current: SceneState = { open: false, rows: [], part: null };
  private listeners = new Set<() => void>();
  private serial: Promise<unknown> = Promise.resolve();
  constructor(
    private readonly read: () => SceneState,
    private readonly run: (action: SceneAction) => Promise<unknown>,
    private readonly report: (error: unknown) => void,
  ) {}
  snapshot = () => this.current;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };
  settled() {
    return this.serial;
  }
  refresh() {
    try {
      this.current = this.read();
    } catch (error) {
      this.report(error);
    }
    this.listeners.forEach((f) => f());
  }
  send(action: SceneAction) {
    this.serial = this.serial.then(async () => {
      try {
        await this.run(action);
      } catch (error) {
        this.report(error);
      } finally {
        this.refresh();
      }
    });
  }
}
