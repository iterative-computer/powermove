// Extracted from v1.2.0 core/export-defaults.ts; pure data helpers unchanged.
/**
 * Per-project export defaults.
 *
 * The Export dialog opens with these values, and the Settings › Project tab
 * edits them, so a project remembers how it is meant to be delivered instead of
 * relying on one global preference shared by every project.
 */

export type ExportFormat =
  | "prores"
  | "mp4"
  | "webm"
  | "rec"
  | "png"
  | "still"
  | "json"
  | "web";
export type ExportQuality = "draft" | "high" | "max";
export type ExportRange = "work" | "all";

export interface ExportDefaults {
  format: ExportFormat;
  /** Multiplier applied to the composition size when rendering. */
  scale: number;
  fps: number;
  range: ExportRange;
  quality: ExportQuality;
  mblur: boolean;
  audio: boolean;
  alpha: boolean;
}

export interface ExportOption<T> {
  v: T;
  label: string;
}

export const EXPORT_FORMAT_OPTIONS: Array<ExportOption<ExportFormat>> = [
  { v: "prores", label: "QuickTime · ProRes 4444" },
  { v: "mp4", label: "MP4 · H.264" },
  { v: "webm", label: "WebM · VP9" },
  { v: "rec", label: "WebM · realtime capture" },
  { v: "png", label: "PNG sequence" },
  { v: "still", label: "Still frame (PNG)" },
  { v: "web", label: "Web animation · Code + assets (.zip)" },
  { v: "json", label: "Project file (.pmv)" },
];

export const EXPORT_QUALITY_OPTIONS: Array<ExportOption<ExportQuality>> = [
  { v: "draft", label: "Draft · 4 Mbps" },
  { v: "high", label: "High · 16 Mbps" },
  { v: "max", label: "Max · 40 Mbps" },
];

export const EXPORT_RANGE_OPTIONS: Array<ExportOption<ExportRange>> = [
  { v: "work", label: "Work area" },
  { v: "all", label: "Full composition" },
];

export interface ExportPlan {
  /** Output size, rounded to even pixels the way the renderer does. */
  width: number;
  height: number;
  seconds: number;
  frames: number;
  /** Format-specific line: estimated size, file count, or what gets packed. */
  note: string;
}

const FORMATS = new Set(EXPORT_FORMAT_OPTIONS.map((option) => option.v));
const QUALITIES = new Set(EXPORT_QUALITY_OPTIONS.map((option) => option.v));
const RANGES = new Set(EXPORT_RANGE_OPTIONS.map((option) => option.v));

/** Any output size is allowed; these bound the resulting scale factor. */
export const MIN_EXPORT_SCALE = 0.01;
export const MAX_EXPORT_SCALE = 16;

export function clampExportScale(value: unknown, fallback = 1): number {
  const scale = Number(value);
  if (!Number.isFinite(scale) || scale <= 0) return fallback;
  return Math.min(MAX_EXPORT_SCALE, Math.max(MIN_EXPORT_SCALE, scale));
}

function pick<T>(allowed: Set<T>, value: unknown, fallback: T): T {
  return allowed.has(value as T) ? (value as T) : fallback;
}

function bool(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

/** Coerce stored or partial export options into a complete, safe set. */
export function normalizeExportDefaults(
  raw: unknown,
  fallbackFps = 30,
): ExportDefaults {
  const source =
    raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const fps = Number(source.fps);
  const baseFps =
    Number.isFinite(fallbackFps) && fallbackFps > 0
      ? Math.min(240, fallbackFps)
      : 30;
  return {
    format: pick(FORMATS, source.format, "mp4"),
    scale: clampExportScale(source.scale),
    fps: Number.isFinite(fps) && fps > 0 ? Math.min(240, fps) : baseFps,
    range: pick(RANGES, source.range, "work"),
    quality: pick(QUALITIES, source.quality, "high"),
    mblur: bool(source.mblur, true),
    audio: bool(source.audio, true),
    alpha: bool(source.alpha, false),
  };
}
