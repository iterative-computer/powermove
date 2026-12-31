/* What rendering in the cloud costs, what it may take, and which builds it draws: the CLOUD_RENDER secret, never the
   repository. JSON, as `Settings` below; amounts in whole nano-USD.

   Without one that parses nobody renders in the cloud. `on: false` switches it off for all, and an engine that is null or
   not named for that build of the app: then nothing new starts, and what a machine is drawing already is finished. */
import { z } from 'zod';
import { EngineBuild, type CloudFailure, type RenderSettings } from '@powermove/registry/wire';
import { creditUnit } from '../aero/pricing';
import { V2Error } from '../v2-error';

const Nano = z.number().int().positive(), Count = z.number().int().positive(), Seconds = z.number().positive().max(86_400);
const Settings = z.strictObject({
  version: z.string().min(1).max(200), on: z.boolean(),
  /** For each build of the app's engine, the provider's image that draws it. */
  engines: z.record(EngineBuild, z.string().min(1).max(200).nullable()),
  /** What a second of drawing costs a workspace, and what a second of a machine costs us. */ drawnNano: Nano, machineNano: Nano,
  /** How long drawing takes: `start`, and for each frame the longer of `megapixel` for each million of its pixels and
      `share` of what the Mac took. A render may take `margin` times that, more where a workspace's took longer before. */
  estimate: z.strictObject({ start: Seconds, megapixel: Seconds, share: z.number().positive().max(100), margin: z.number().min(1).max(20) }),
  limits: z.strictObject({
    /** Machines at once, for all and for one workspace. */ machines: Count, workspace: Count, /** Renders one person has under way. */ person: Count,
    /** How long one may draw. */ seconds: Count, /** What machines cost us in a day (UTC), for all and for one workspace. */ dayNano: Nano, workspaceDayNano: Nano,
  }),
  /** In 30 days, for one workspace: `seconds` of machines that came to nothing before Cloud pauses for it, and `paybacks` on its word.
      As many workspaces as `together` failing within an hour are our fault. */
  free: z.strictObject({ seconds: Count, together: z.number().int().min(2), paybacks: z.number().int().nonnegative() }),
}).refine(({ limits }) => limits.workspace <= limits.machines && limits.workspaceDayNano <= limits.dayNano);
export type Settings = z.infer<typeof Settings>;

const parsed = new Map<string, Settings | null>();
export function settingsOf(env: CloudflareBindings): Settings | null {
  const raw = env.CLOUD_RENDER;
  if (!raw) return null;
  if (!parsed.has(raw)) {
    let value: unknown;
    try { value = JSON.parse(raw); } catch { value = null; }
    const result = Settings.safeParse(value);
    if (!result.success) console.error('CLOUD_RENDER malformed');
    parsed.set(raw, result.success ? result.data : null);
  }
  return parsed.get(raw)!;
}
export const unavailable = (reason: 'off' | 'version' | 'busy') => new V2Error(503, 'cloud_unavailable', undefined, reason);
/** What a new render goes by, or why there is none now. `unit`: one credit. */
export function offered(env: CloudflareBindings, engine: string): Settings & { unit: number } {
  const settings = settingsOf(env), unit = creditUnit(env);
  if (!settings?.on || unit === null) throw unavailable('off');
  if (!settings.engines[engine]) throw unavailable('version');
  return { ...settings, unit };
}

/** What a second of footage has at most, by quality: `priority.rs` in the engine has the same. */
const KBPS = { draft: 4_000, social: 8_000, high: 16_000, max: 40_000 } as const;
const TICKS = 705_600_000;
export interface Priced { frames: number; expected: number; seconds: number; maximumNano: number; room: number }
/** `slower`: how much longer than expected this workspace's renders took. */
export function priceOf({ drawnNano, estimate, limits, unit }: Settings & { unit: number }, { size, frameRate, range, delivery, quality }: RenderSettings, frameMicros: number, slower: number): Priced {
  const length = (range.end - range.start) / TICKS, frames = Math.max(1, Math.ceil(length * frameRate.num / frameRate.den));
  const frame = Math.max(estimate.megapixel * size.width * size.height / 1e6, estimate.share * frameMicros / 1e6), expected = Math.ceil(estimate.start + frames * frame);
  const seconds = Math.ceil(expected * estimate.margin * slower);
  // Twice what was asked for, since an encoder may go over, with sound that isn't compressed, and room for the file's own index.
  const room = Math.ceil(length * ((delivery.bitrateKbps ?? KBPS[quality]) * 250 + 400_000) + frames * 200 + 4e6);
  if (seconds > limits.seconds || !Number.isSafeInteger(room)) throw new V2Error(422, 'too_long');
  return { frames, expected, seconds, maximumNano: Math.ceil(seconds * drawnNano / unit) * unit, room };
}
export const failure = (reason: CloudFailure['reason'], more: Partial<CloudFailure> = {}): CloudFailure => ({ reason, files: [], composition: null, layer: null, asset: null, frame: null, ...more });
