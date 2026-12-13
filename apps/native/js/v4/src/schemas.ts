import type { Json } from "./protocol";
import type { SurfaceProps } from "./jsx-runtime";

/** Explicit extension data. Native renderers never interpret this bag. */
export type Metadata = Record<string, Json>;
/** Opaque host-owned lease, scoped to realm generation. */
export type ResourceHandle = string;
export type Anchor = number | { x: number; y: number };
/** A colour: `#rrggbb`, `#rrggbbaa`, or a token name (`colors.accent`). */
export type DrawPaint = string;
/** One drawing operation of `<canvas ops>`; later ones draw over earlier. */
export type DrawOp = { opacity?: number } & (
  | {
      t: "rect";
      x: number;
      y: number;
      w: number;
      h: number;
      fill?: DrawPaint;
      stroke?: DrawPaint;
      lineWidth?: number;
      radius?: number;
    }
  | {
      t: "line";
      x1: number;
      y1: number;
      x2: number;
      y2: number;
      color: DrawPaint;
      width?: number;
    }
  | {
      t: "path";
      points: [number, number][];
      fill?: DrawPaint;
      stroke?: DrawPaint;
      width?: number;
      closed?: boolean;
    }
  | {
      t: "text";
      x: number;
      y: number;
      text: string;
      color?: DrawPaint;
      size?: number;
      weight?: number;
      w?: number;
      align?: "left" | "center" | "right";
      mono?: boolean;
    }
  /** A picture: a media asset's poster (`asset`), or a host key (`thumb/…`, or a filmstrip frame `thumb/…/f0`–`f7`). */
  | {
      t: "image";
      x: number;
      y: number;
      w: number;
      h: number;
      asset?: string;
      /** with `asset`: the frame this many seconds into the media (skimming) */ time?: number;
      resource?: ResourceHandle;
      radius?: number;
      fit?: "cover" | "contain";
    }
  /** A media asset's filmstrip (by its id, or a poster key) tiled across, `from`–`to` (0–1) of the media, as a timeline shows a clip. */
  | {
      t: "strip";
      x: number;
      y: number;
      w: number;
      h: number;
      asset?: string;
      resource?: ResourceHandle;
      from?: number;
      to?: number;
    }
  /** Operations placed in a box (their x/y from its corner); `clip` cuts them at its edges. */
  | {
      t: "group";
      x: number;
      y: number;
      w: number;
      h: number;
      clip?: boolean;
      ops: DrawOp[];
    }
);
export interface Point {
  x: number;
  y: number;
}
export interface PrimitiveProps {
  div: SurfaceProps;
  text: SurfaceProps;
  img: SurfaceProps & {
    src?: ResourceHandle;
    resource?: ResourceHandle;
    alt?: string;
  };
  input: SurfaceProps & {
    value?: string | number;
    checked?: boolean;
    min?: number;
    max?: number;
    step?: number;
    speed?: number;
    precision?: number;
    unit?: string;
  };
  textarea: SurfaceProps & { value?: string };
  button: SurfaceProps;
  scroll: SurfaceProps;
  "virtual-list": SurfaceProps & {
    count?: number;
    range?: [number, number];
    itemSize?: number;
  };
  anchored: SurfaceProps & { anchor?: Anchor; placement?: string };
  path: SurfaceProps & { d?: string; points?: Point[] };
  canvas: SurfaceProps & {
    surface?: ResourceHandle;
    resource?: ResourceHandle;
    /** What to draw, in order, in the canvas's own points. Its pointer
     * events carry `value: { x, y, width, height }`: where in it. */
    ops?: DrawOp[];
  };
  frame: SurfaceProps & {
    surface?: ResourceHandle;
    resource?: ResourceHandle;
    time?: number;
  };
  markdown: SurfaceProps & { source?: string };
  code: SurfaceProps & { source?: string; language?: string };
  Glass: SurfaceProps & { surface?: string; material?: string };
  material: SurfaceProps & { material?: string };
  webview: SurfaceProps & { src?: string; source?: string };
}
