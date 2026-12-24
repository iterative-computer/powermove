/** A stored colour is `#RRGGBB`, or `#RRGGBBAA` when it lets something
 * through. Its colour and its opacity are edited apart. */
const stored = /^#?([0-9a-f]{6})([0-9a-f]{2})?$/i;

/** Its colour, and its opacity in percent; none for what is no such colour
 * (a pen's fill of `none`). */
export function split(value: string) {
  const [, rgb, alpha = "FF"] = stored.exec(value) ?? [];
  return rgb === undefined
    ? undefined
    : {
        hex: `#${rgb.toUpperCase()}`,
        opacity: Math.round((parseInt(alpha, 16) / 255) * 100),
      };
}
export function withOpacity(value: string, percent: number) {
  const colour = split(value);
  if (!colour) return value;
  const alpha = Math.round((Math.min(100, Math.max(0, percent)) / 100) * 255);
  return alpha === 255
    ? colour.hex
    : `${colour.hex}${alpha.toString(16).toUpperCase().padStart(2, "0")}`;
}
/** What was typed for a colour, seen through as the old one was unless it
 * says how much itself. */
export function keepingOpacity(typed: string, old: string) {
  const [whole, , alpha] = stored.exec(typed) ?? [];
  const before = split(old);
  return whole === undefined || alpha !== undefined || !before
    ? typed
    : withOpacity(typed, before.opacity);
}
