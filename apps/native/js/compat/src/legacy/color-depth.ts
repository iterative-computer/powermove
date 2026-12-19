// Extracted from v1.2.0 core/color-depth.ts; pure data helpers unchanged.
/** Bits per channel. RGBA8 has four 8-bit channels (32 bits per pixel). */
export type ColorDepth = 8 | 16 | 32;

/** Preserve the renderer's existing precision for older projects. */
export function normalizeColorDepth(value: unknown): ColorDepth {
  return value === 8 || value === 32 ? value : 16;
}
