export const primitives = [
  "div",
  "text",
  "img",
  "input",
  "textarea",
  "button",
  "scroll",
  "virtual-list",
  "anchored",
  "path",
  "canvas",
  "frame",
  "markdown",
  "code",
  "Glass",
  "material",
  "webview",
] as const;
export type Primitive = (typeof primitives)[number];
export type Json =
  | null
  | boolean
  | number
  | string
  | Json[]
  | { [key: string]: Json };
export type Props = Record<string, Json>;
export interface ListenerFlags {
  capture: boolean;
  bubble: boolean;
  preventDefault: boolean;
  keys: string[];
}
export type Op =
  | { op: "create"; id: number; type: Primitive }
  | { op: "insertBefore"; parent: number; id: number; before: number | null }
  | { op: "remove"; id: number }
  | { op: "setProps"; id: number; patch: Props }
  | { op: "setText"; id: number; text: string }
  | { op: "setListeners"; id: number; flags: Record<string, ListenerFlags> };
export interface Commit {
  baseRevision: number;
  ops: Op[];
}
export interface Ack {
  accepted: boolean;
  revision: number;
  error?: unknown;
}
/** Must queue to the validation worker. A Promise is awaited only in the JS worker. */
export type Transport = (commit: Commit) => Promise<Ack>;
export interface EventPlan {
  revision: number;
  target: number;
  preventDefault: boolean;
  deliveries: { id: number; capture: boolean }[];
  /** The target's `id` prop when the host planned it; a render that lands
      first does not stale an activation of the same identified element. */
  semantic?: string;
}
/** UTF-16 code-unit offsets (Cocoa/JS), end exclusive. */
export type TextRange = [number, number];
export interface InputObservation {
  value: string;
  selection: TextRange;
  composing: boolean;
  composition: TextRange | null;
  sequence: number;
}
export interface EventDetail {
  key?: string;
  code?: string;
  repeat?: boolean;
  value?: Json;
  /** The draft generation when the native Agent editor sampled its text. */
  composerEpoch?: number;
  shiftKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
  pointerId?: number;
  x?: number;
  y?: number;
  button?: number;
  buttons?: number;
  clickCount?: number;
  deltaX?: number;
  deltaY?: number;
  selection?: TextRange;
  composing?: boolean;
  composition?: TextRange | null;
  drag?: {
    types: string[];
    data: Record<string, Json>;
    effect: "none" | "copy" | "move" | "link";
  };
  range?: TextRange;
  /** A virtual list's `rangechange`: its viewport width in points. */
  width?: number;
}
export interface SurfaceEvent extends EventDetail {
  type: string;
  target: number;
  currentTarget: number;
  defaultPrevented: boolean;
  preventDefault(): void;
  stopPropagation(): void;
  stopImmediatePropagation(): void;
}
export interface SnapshotNode {
  id: number;
  type: string;
  children: number[];
  props: Props;
  text: string;
}
export function textRange(range: TextRange, length: number): TextRange {
  if (
    !Array.isArray(range) ||
    range.length !== 2 ||
    !range.every(Number.isSafeInteger) ||
    range[0] < 0 ||
    range[0] > range[1] ||
    range[1] > length
  )
    throw new RangeError("Invalid UTF-16 range");
  return [...range];
}
export function json(value: unknown): Json {
  if (value === null || typeof value === "string" || typeof value === "boolean")
    return value;
  if (typeof value === "number" && Number.isFinite(value)) return value;
  const seen = new Set<object>();
  function visit(v: unknown): Json {
    if (v === null || typeof v === "string" || typeof v === "boolean") return v;
    if (typeof v === "number" && Number.isFinite(v)) return v;
    if (typeof v !== "object" || v === null)
      throw new TypeError("Surface props must be finite JSON data");
    if (seen.has(v)) throw new TypeError("Cyclic surface prop");
    seen.add(v);
    let result: Json;
    if (Array.isArray(v)) {
      const out = new Array<Json>(v.length);
      for (let i = 0; i < v.length; i++) out[i] = visit(v[i]);
      result = out;
    } else {
      const proto = Object.getPrototypeOf(v);
      if (proto !== Object.prototype && proto !== null)
        throw new TypeError("Surface props must be plain records");
      const record: Record<string, Json> = Object.create(null);
      for (const key of Object.keys(v)) {
        const descriptor = Object.getOwnPropertyDescriptor(v, key);
        if (!descriptor || !descriptor.enumerable) continue;
        if (!("value" in descriptor))
          throw new TypeError("Surface props cannot contain accessors");
        if (descriptor.value !== undefined)
          record[key] = visit(descriptor.value);
      }
      result = record;
    }
    seen.delete(v);
    return result;
  }
  return visit(value);
}
export function validateJson(value: unknown): void {
  if (value === null || typeof value === "string" || typeof value === "boolean")
    return;
  if (typeof value === "number" && Number.isFinite(value)) return;
  const seen = new Set<object>();
  function visit(v: unknown): void {
    if (v === null || typeof v === "string" || typeof v === "boolean") return;
    if (typeof v === "number" && Number.isFinite(v)) return;
    if (typeof v !== "object" || v === null)
      throw new TypeError("Surface props must be finite JSON data");
    if (seen.has(v)) throw new TypeError("Cyclic surface prop");
    seen.add(v);
    if (Array.isArray(v)) {
      for (let i = 0; i < v.length; i++) visit(v[i]);
    } else {
      const proto = Object.getPrototypeOf(v);
      if (proto !== Object.prototype && proto !== null)
        throw new TypeError("Surface props must be plain records");
      for (const key of Object.keys(v)) {
        const descriptor = Object.getOwnPropertyDescriptor(v, key);
        if (!descriptor || !descriptor.enumerable) continue;
        if (!("value" in descriptor))
          throw new TypeError("Surface props cannot contain accessors");
        if (descriptor.value !== undefined) visit(descriptor.value);
      }
    }
    seen.delete(v);
  }
  visit(value);
}
export function cloneJson<T extends Json>(value: T): T {
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) {
    const out = new Array<Json>(value.length);
    for (let i = 0; i < value.length; i++) out[i] = cloneJson(value[i]);
    return out as T;
  }
  const out: Record<string, Json> = {};
  for (const key of Object.keys(value)) out[key] = cloneJson(value[key]);
  return out as T;
}
export function sameJson(a: Json | undefined, b: Json | undefined): boolean {
  if (a === b) return true;
  if (
    a === null ||
    b === null ||
    typeof a !== "object" ||
    typeof b !== "object"
  )
    return false;
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!sameJson(a[i], b[i])) return false;
    return true;
  }
  if (Array.isArray(b)) return false;
  const aKeys = Object.keys(a);
  const bKeys = Object.keys(b);
  if (aKeys.length !== bKeys.length) return false;
  for (const key of aKeys) {
    if (!Object.prototype.hasOwnProperty.call(b, key)) return false;
    if (!sameJson(a[key], b[key])) return false;
  }
  return true;
}
/** Complete native worker envelope; generation is checked before any callback. */
export interface NativeEvent {
  generation: number;
  plan: EventPlan;
  type: string;
  detail: EventDetail;
}
export function eventDetail(value: EventDetail): EventDetail {
  const detail = json(value) as unknown as EventDetail;
  for (const key of ["key", "code"] as const)
    if (detail[key] !== undefined && typeof detail[key] !== "string")
      throw new TypeError(`Invalid event ${key}`);
  for (const key of [
    "repeat",
    "shiftKey",
    "altKey",
    "ctrlKey",
    "metaKey",
    "composing",
  ] as const)
    if (detail[key] !== undefined && typeof detail[key] !== "boolean")
      throw new TypeError(`Invalid event ${key}`);
  for (const key of ["x", "y", "deltaX", "deltaY"] as const)
    if (detail[key] !== undefined && typeof detail[key] !== "number")
      throw new TypeError(`Invalid event ${key}`);
  for (const key of ["button", "buttons", "clickCount", "pointerId", "composerEpoch"] as const)
    if (
      detail[key] !== undefined &&
      (!Number.isSafeInteger(detail[key]) || detail[key]! < 0)
    )
      throw new TypeError(`Invalid event ${key}`);
  for (const key of ["range", "selection", "composition"] as const)
    if (detail[key] !== undefined && detail[key] !== null)
      textRange(
        detail[key],
        typeof detail.value === "string" && key !== "range"
          ? detail.value.length
          : Number.MAX_SAFE_INTEGER,
      );
  if (detail.composition && detail.composing !== true)
    throw new TypeError("Composition range requires composing input");
  if (
    detail.drag &&
    (!Array.isArray(detail.drag.types) ||
      !detail.drag.types.every((t) => typeof t === "string") ||
      !detail.drag.data ||
      Array.isArray(detail.drag.data) ||
      typeof detail.drag.data !== "object" ||
      !["none", "copy", "move", "link"].includes(detail.drag.effect))
  )
    throw new TypeError("Invalid drag data");
  return detail;
}
