// @ts-nocheck: v1 reference source, maintained here
/* Text animators. Each animator selects characters, words or lines and pushes
   them away from their resting pose by its property values, scaled by a
   per-unit weight in 0…1 (Back and Spring easing briefly overshoot it).

   - stagger: time-based. Every unit eases from the animated values to rest
     ("in") or from rest to them ("out"), one after another. No keyframes.
   - range:   After Effects style. Start/End/Offset choose the affected units;
     keyframe them to sweep the selection across the text.
   - wave:    a continuous ripple; the weight oscillates in −1…1.

   Animators without a `mode` predate these modes: they are range selectors
   whose unit lives in the `unit` channel. */

export type TextAnimatorMode = 'stagger' | 'range' | 'wave';
export type TextAnimatorUnit = 'characters' | 'words' | 'lines';
export type TextAnimatorOrder = 'forward' | 'reverse' | 'center' | 'edges' | 'random';

/** Offsets are added at full weight; scale and opacity are target percentages. */
export const TEXT_ANIMATOR_PROPERTIES = {
  opacity: { label: 'Opacity', rest: 100, unit: '%', min: 0, max: 100, step: 1 },
  x: { label: 'Position X', rest: 0, unit: 'px', step: 1 },
  y: { label: 'Position Y', rest: 0, unit: 'px', step: 1 },
  scale: { label: 'Scale', rest: 100, unit: '%', step: 1 },
  rotation: { label: 'Rotation', rest: 0, unit: '°', step: 1 },
  skew: { label: 'Skew', rest: 0, unit: '°', step: 1 },
  tracking: { label: 'Tracking', rest: 0, unit: 'px', step: 0.5 },
  blur: { label: 'Blur', rest: 0, unit: 'px', min: 0, step: 0.5 },
  color: { label: 'Color', rest: '#ffffff' }
} as const;
export type TextAnimatorProperty = keyof typeof TEXT_ANIMATOR_PROPERTIES;

export const TEXT_ANIMATOR_SETTINGS: Record<string, string> = {
  amount: 'Amount', delay: 'Start', duration: 'Duration', stagger: 'Stagger',
  start: 'Range start', end: 'Range end', offset: 'Range offset', smoothness: 'Softness',
  speed: 'Speed', spread: 'Spread', unit: 'Based on'
};

export const textAnimatorLabel = (key: string): string =>
  (TEXT_ANIMATOR_PROPERTIES as Record<string, { label: string }>)[key]?.label ?? TEXT_ANIMATOR_SETTINGS[key] ?? key;

const num = (value: unknown, fallback = 0): number => {
  const n = Number(value);
  return Number.isFinite(n) ? n : fallback;
};
const clamp01 = (value: number): number => Math.max(0, Math.min(1, value));

export function animatorMode(animator: any): TextAnimatorMode {
  return animator?.mode === 'stagger' || animator?.mode === 'wave' ? animator.mode : 'range';
}

/* Deterministic shuffle so "random" order is stable across frames and exports. */
const permutations = new Map<string, number[]>();

function rankSpan(order: TextAnimatorOrder | undefined, count: number): number {
  return order === 'center' || order === 'edges' ? Math.max(0, (count - 1) / 2) : Math.max(0, count - 1);
}

const SPRING = { damping: 11, stiffness: 170, mass: 1 };

/** Seconds from the animator's start until every unit has settled. */
export function staggerLength(values: any, count: number, order?: TextAnimatorOrder): number {
  return Math.max(0, num(values.duration, .5)) + Math.max(0, num(values.stagger)) * rankSpan(order, count);
}

/** Unit counts for wrapped lines, segmented exactly as the text layout does. */
export function countTextUnits(lines: Array<{ text: string }>, unit: TextAnimatorUnit): number {
  if (unit === 'lines') return lines.filter(line => line.text.length).length;
  if (unit === 'words') return lines.reduce((sum, line) => sum + (line.text.match(/\S+/gu)?.length ?? 0), 0);
  if (lines.length === 0) return 0;
  const segmenter = typeof Intl !== 'undefined' && Intl.Segmenter
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' }) : null;
  let count = 0;
  lines.forEach(line => {
    if (segmenter) {
      for (const { segment } of segmenter.segment(line.text)) if (!/^\s+$/u.test(segment)) count++;
    } else {
      for (const segment of line.text) if (!/^\s+$/u.test(segment)) count++;
    }
  });
  return count;
}

/** The window a stagger animator occupies, in seconds from the layer's in point. */
export function staggerWindow(values: any, count: number, order?: TextAnimatorOrder) {
  const start = num(values.delay), duration = Math.max(0, num(values.duration, .5));
  const cascade = Math.max(0, num(values.stagger)) * rankSpan(order, count);
  return { start, duration, cascade, end: start + duration + cascade };
}

function parseColor(value: unknown): [number, number, number] | null {
  const text = String(value || '').trim();
  let match = /^#([0-9a-f]{3,8})$/i.exec(text);
  if (match) {
    let hex = match[1]!;
    if (hex.length <= 4) hex = [...hex.slice(0, 3)].map(c => c + c).join('');
    return [parseInt(hex.slice(0, 2), 16), parseInt(hex.slice(2, 4), 16), parseInt(hex.slice(4, 6), 16)];
  }
  match = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/i.exec(text);
  return match ? [num(match[1]), num(match[2]), num(match[3])] : null;
}

type Matrix = [number, number, number, number, number, number];
const multiply = (m: Matrix, n: Matrix): Matrix => [
  m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1],
  m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3],
  m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]
];

