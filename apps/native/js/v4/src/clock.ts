/** Wall-clock words for an instant as the Mac's own clock reads it. Date and
 * Intl go by the bundled ICU's zone rules, which can lag the OS's
 * (Vancouver's permanent UTC-7): the runtime reads the OS's offset
 * (`__localOffset`, localtime_r), and an instant moved by it is formatted
 * in UTC. */

/** Minutes east of UTC the clock reads at an instant. */
export type Offset = (at: number) => number;
declare const __localOffset: ((at: number) => number | undefined) | undefined;
export const hostOffset: Offset = (at) => {
  const minutes = typeof __localOffset === "function" ? __localOffset(at) : undefined;
  return typeof minutes === "number" ? minutes : -new Date(at).getTimezoneOffset();
};

/** A Date whose UTC fields are the clock's at `at`. */
function wall(at: number, offset: Offset): Date {
  return new Date(at + offset(at) * 60_000);
}
export function clockTime(
  at: number,
  options: Intl.DateTimeFormatOptions,
  offset: Offset = hostOffset,
): string {
  return wall(at, offset).toLocaleTimeString(undefined, { ...options, timeZone: "UTC" });
}
export function clockDate(
  at: number,
  options: Intl.DateTimeFormatOptions,
  offset: Offset = hostOffset,
): string {
  return wall(at, offset).toLocaleDateString(undefined, { ...options, timeZone: "UTC" });
}
/** Days from the clock's day at `at` to its day at `now`: 0 today, 1 yesterday. */
export function daysAgo(at: number, now: number, offset: Offset = hostOffset): number {
  const day = (t: number) => Math.floor(wall(t, offset).getTime() / 86_400_000);
  return day(now) - day(at);
}
