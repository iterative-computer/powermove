import type { HostOperation, HostQuery } from "../../src/host-api";
import type { Json } from "../../src/protocol";
import type { HostRows, Option, SegmentOption } from "../../src/components";
import type {
  InspectorSectionSlotId,
  PenToolDefaults,
  ShapeToolDefaults,
  TextToolDefaults,
  ToolDefaults,
  ToolKind,
  ToolState,
} from "../../src/builtin";

export type {
  InspectorSectionSlotId,
  PenToolDefaults,
  ShapeToolDefaults,
  TextToolDefaults,
  ToolDefaults,
  ToolKind,
  ToolState,
};

export interface InspectorSectionSlot {
  slot: InspectorSectionSlotId;
  id: string;
  owner?: string;
  title?: string;
  collapsed?: boolean;
  rows?: Row[];
  text?: string;
}

/** Read-only presentation, supplied by pm-panel-inspector's application adapter.
 * No writable document, layer collection or 60k-selection expansion belongs here.
 */
export type Target =
  | { kind: "no-project" }
  | { kind: "composition"; key: string }
  | {
      kind: "layers";
      key: string;
      count: number;
      first: {
        id: string;
        name: string;
        type: string;
        typeLabel: string;
        locked: boolean;
        audio: boolean;
        acceptsEffects: boolean;
        /** A Studio 3D layer: 2D alignment doesn't apply to it. */
        studio?: boolean;
        /** The viewer couldn't draw this layer: what happened and the fix. */
        error?: string;
      };
      sharedType: string | null;
    };
export interface Binding {
  /** Model-issued, generation-owned handle. Never manufacture a path as a handle. */
  handle: string;
  channels: string[];
}
interface Field<T> {
  binding: Binding;
  value: T;
  mixed?: boolean;
  disabled?: boolean;
}
export interface NumberAxis extends Field<number> {
  axis?: string;
  animation?: Row["animation"];
  unit?: string;
  step: number;
  precision?: number;
  min?: number;
  max?: number;
}
export interface ModelPartItem {
  alias?: string | null;
  raw?: string;
  group?: string | null;
  material?: string | null;
  swatch?: string | null;
  v: string;
  label: string;
  parent: string | null;
  depth: number;
  children: number;
  visible: boolean;
  edited: boolean;
}
export interface PartsSectionData {
  fields?: Record<string, string>;
  editableLabels?: boolean;
  canUndoLabels?: boolean;
  layer: string;
  active: string | null;
  activeName: string | null;
  activeEdited: boolean;
  items: ModelPartItem[];
}
export type Control =
  | { kind: "number" | "point"; axes: NumberAxis[] }
  | ({ kind: "text"; multiline?: boolean } & Field<string>)
  | ({
      kind: "choice" | "font";
      options: (string | Option)[];
      /** Filled by the host when the menu opens (Parent, Track Matte). */
      rows?: HostRows;
    } & Field<Json>)
  | ({ kind: "toggle" } & Field<boolean>)
  | ({
      kind: "colour";
      hexBinding?: Binding;
      hex?: string;
      /** In percent; a colour that cannot be seen through has none. */
      opacityBinding?: Binding;
      opacity?: number;
    } & Field<string>)
  | ({ kind: "fill"; description: string } & Field<Json>)
  | { kind: "gradient"; start: string; end: string }
  | ({ kind: "segmented"; options: SegmentOption[] } & Field<string>)
  /** A read-only fact in the value column (`Font  Not installed`). */
  | { kind: "status"; value: string };
export interface Row {
  copyable?: boolean;
  pasteable?: boolean;
  id: string;
  label: string;
  control: Control;
  locked?: boolean;
  disabled?: boolean;
  /** Addressable by intents but drawn elsewhere (the finish shelf). */
  hidden?: boolean;
  animation?: "static" | "animated" | "key-at-playhead";
  linked?: boolean;
  removable?: boolean;
  smartControl?: "add" | "remove";
  separateDimensions?: boolean;
  expression?: { binding: Binding; source: string; error: string | null };
  error?: { kind: "number" } | { kind: "range"; min: number; max: number };
  /** Whole-path keys use the same diamond in the trailing slot. */
  pathNavigation?: { previous?: number; next?: number };
  stepper?: string;
  keyTrailing?: boolean;
  pointPosition?: boolean;
}
export interface VectorAction {
  id: string;
  label: string;
  value?: Json;
  disabled?: boolean;
}
export interface VectorAnimator {
  id: string;
  name: string;
  live?: boolean;
  repeater?: boolean;
  rows: Row[];
}
export type SectionAction =
  | "mask"
  | "animator"
  | "release-precomp"
  | "refresh-fonts"
  | "use-this-font"
  | "set-up-studio"
  | "time-remap"
  | "freeze-frame"
  | "reverse"
  | "remove-transition"
  | "fit-frame"
  | "fill-frame"
  | "centre-frame"
  | "reset-transform";
export interface AnimatorPreset {
  id: string | null;
  label: string;
  disabled: boolean;
}
export interface AnimatorAddItem {
  id?: string | null;
  label?: string;
  header?: boolean;
  separator?: boolean;
  disabled?: boolean;
  checked?: boolean;
  children?: AnimatorAddItem[];
}
/** A finish tile drawn as a tiny shaded sphere (colours are content). */
export interface Finish {
  id: string;
  label: string;
  rim: string;
  body: string;
  highlight: string;
  /** The lit body's size, the highlight's and the glint's, as percentages
   * of the tile (swatch artwork, from the material). */
  size: string;
  spot: string;
  glintSize: string;
  /** A clear coat's sharp glint colour, or null for none. */
  glint: string | null;
}
export interface Section {
  copyable?: boolean;
  pasteable?: boolean;
  id: string;
  title: string;
  collapsed: boolean;
  rows: Row[];
  action?: SectionAction;
  /** Several quiet actions in a row (Time: remap, freeze, reverse). */
  actions?: SectionAction[];
  animators?: {
    id: string;
    name: string;
    rows: Row[];
    addItems?: (AnimatorAddItem | null)[];
  }[];
  presets?: AnimatorPreset[];
  /** Masks: a heading row with Remove, then that mask's rows. */
  masks?: { id: string; name: string; rows: Row[] }[];
  /** Audio Effects: each effect's heading with Remove, its graph (the
   * EQ's response, a dynamics effect's gain reduction), then its rows. */
  audioEffects?: AudioEffectCard[];
  /** Add Audio Effect: every audio effect under its group's heading. */
  audioMenu?: AnimatorAddItem[];
  /** Every effect of the chain is off (Bypass shows pressed). */
  audioBypassed?: boolean;
  /** One quiet line under the rows that explains them (a 3D preset's cost). */
  note?: string;
  /** Studio finishes: swatch tiles under the heading; a click applies one. */
  finishes?: Finish[];
  /** The imported-model part a viewer double-click picked. */
  focused?: boolean;
  parts?: PartsSectionData;
  vectorActions?: VectorAction[];
  vectorAnimators?: VectorAnimator[];
  vectorMenu?: AnimatorAddItem[];
  vectorPathChoices?: AnimatorAddItem[];
  vectorDisclosure?: Section;
  morph?: { from: MorphShape; to: MorphShape };
}
export interface AudioEffectCard {
  id: string;
  name: string;
  on: boolean;
  rows: Row[];
  /** Drawn by the host: `curve` (dB, 20 Hz–20 kHz log spaced, ±`range`)
   * or the live gain `reduction` of `effect` on `strip`. */
  graph?:
    | { curve: number[]; range: number }
    | { reduction: { strip: string; effect: string } };
}
export interface MorphShape {
  name: string;
  points: number;
  contours: { closed: boolean; points: number[][] }[];
}
export interface InspectorSnapshot {
  target: Target;
  /** Already ordered, applicable rows only. Mixed state computed by the model
   * for visible properties, never by walking selected layers in the view. */
  sections: Section[];
  sectionSlots?: InspectorSectionSlot[];
  vectorPicker?: AnimatorAddItem[];
  /** Which parts the view cuts out of a section are folded, by part id. */
  folds?: Record<string, boolean>;
  playing: boolean;
  time: number;
}
export type Alignment =
  | "left"
  | "hcenter"
  | "right"
  | "top"
  | "vcenter"
  | "bottom";
export type SettingsAction = "copy-settings" | "paste-settings";
export type RowAction =
  | SettingsAction
  | "pick-focus"
  | "toggle-smart-control"
  | "add-key"
  | "remove-animation"
  | "edit-expression"
  | "remove-expression"
  | "reset"
  | "show-graph"
  | "link"
  | "separate-dimensions"
  | "remove-animator-property"
  | `ease:${string}`;
export type Intent =
  | { type: SettingsAction; target: string; section?: string; property?: string }
  | { type: "key"; row: string; removeAnimation: boolean }
  | { type: "row-action"; row: string; action: RowAction }
  | { type: "align"; alignment: Alignment }
  | { type: "anchor-preset"; row: "anchor"; x: 0 | 1 | 2; y: 0 | 1 | 2 }
  | { type: "distribute"; axis: "horizontal" | "vertical" }
  | { type: "flip"; axis: "horizontal" | "vertical" }
  | { type: "collapse"; section: string; collapsed: boolean }
  | { type: "section-action"; section: string; action: SectionAction }
  | { type: "drop-effect"; effect: Json; target: string }
  | { type: "stagger-curve"; row: string; handle: string; curve: number[] }
  | { type: "add-animator"; preset: string }
  | { type: "remove-animator"; animator: string }
  | { type: "add-animator-property"; animator: string; item: string }
  | { type: "remove-mask"; mask: string }
  | {
      type: "audio-action";
      action: "add" | "remove" | "bypass";
      effect?: string;
    }
  | { type: "vector-action"; action: string; value?: Json }
  | { type: "set-value"; row: string; value: Json };
export type ModelOperation = Extract<
  HostOperation,
  { type: "command" | "edit" }
>;
/** Real model owns applicability, ancestor locks, scale ratios, current time,
 * mixed deltas, animation/expressions and typed kernel command translation.
 * Null means declined; it must never mean a fabricated successful write.
 */
export interface InspectorModel {
  update(query: HostQuery, publication: Json): void;
  inspect(): InspectorSnapshot;
  plan(intent: Intent): ModelOperation | null;
}
export interface MenuItem {
  label: string;
  action: RowAction;
  enabled: boolean;
  checked?: boolean;
  separatorBefore?: boolean;
}
export type NativeRequest =
  | { type: "section-menu"; anchor: number; section: string; items: MenuItem[] }
  | { type: "add-effect-menu"; anchor: number; target: string }
  | { type: "new-layer-menu"; anchor: number; items: (string | null)[] }
  | { type: "row-menu"; anchor: number; row: string; items: MenuItem[] }
  | { type: "animator-menu"; anchor: number; items: AnimatorPreset[] }
  | { type: "vector-menu"; anchor: number; items: AnimatorAddItem[] }
  | { type: "audio-menu"; anchor: number; items: AnimatorAddItem[] }
  | {
      type: "animator-add-menu";
      anchor: number;
      animator: string;
      items: (AnimatorAddItem | null)[];
    }
  | {
      type: "font-menu";
      anchor: number;
      row: string;
      /** The family shown, checked and in view when the picker opens. */
      current?: string;
    }
  | { type: "fill-popover"; anchor: number; row: string }
  | { type: "point-pad"; anchor: number; row: string }
  | { type: "parent-pick"; anchor: number; row: string }
  | { type: "focus-timeline" };
/** Native controls/menu callbacks enqueue model intents; never synchronously call
 * JS on the UI thread. Implemented by a Linux recorder in tests, AppKit in app.
 */
export interface NativeServices {
  anchorPreset?(): [number, number] | null;
  request(request: NativeRequest): Promise<Json | void>;
}
export interface ReadoutClock {
  schedule(callback: () => void): () => void;
}
/** The model's sections whose rows the panel spreads over several of its own
 * (`compose`), each with its own fold. */
const spread = new Set(["transform", "content", "layer", "composition"]);
/** Folded with nothing of it on the panel: its rows need no bindings. */
export function away(section: Section): boolean {
  return !!section.collapsed && !spread.has(section.id);
}
/** A section's own rows and its masks' rows. */
export function sectionRows(section: Section): Row[] {
  return [
    ...section.rows,
    ...(section.animators ?? []).flatMap((animator) => animator.rows),
    ...(section.vectorAnimators ?? []).flatMap((animator) => animator.rows),
    ...(section.masks ?? []).flatMap((mask) => mask.rows),
    ...(section.vectorDisclosure && !section.vectorDisclosure.collapsed
      ? sectionRows(section.vectorDisclosure)
      : []),
  ];
}
export function rowBindings(row: Row): Binding[] {
  if (row.control.kind === "status" || row.control.kind === "gradient")
    return [];
  const fields = "axes" in row.control ? row.control.axes : [row.control];
  return [
    ...fields.map((field) => field.binding),
    ...(row.control.kind === "colour"
      ? [row.control.hexBinding, row.control.opacityBinding].filter(
          (binding) => !!binding,
        )
      : []),
    ...(row.expression ? [row.expression.binding] : []),
  ];
}
/** One comment thread as the list shows it with the Comment tool. */
export interface CommentRow {
  id: string;
  /** Its pin's label in the viewer. */
  number: number;
  resolved: boolean;
  time: number;
  text: string;
  /** The layer it is pinned to, or "". */
  layer: string;
  /** Where in the interface it is ("Timeline · Add Keyframe"), or "" for one
   * on the picture. */
  place?: string;
  /** The composition it is in when that is not the open one, or "". */
  composition: string;
  replies: number;
  /** An agent wrote its newest message. */
  answered: boolean;
}
