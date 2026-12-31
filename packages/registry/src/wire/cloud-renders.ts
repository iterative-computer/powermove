import { z } from 'zod';
import { Someone } from './avatar';
import { IsoDate, Sha1, Sha256, Uuid } from './common';
import { Empty, NoContent, Req } from './req';
import { RenderSettings, RunningExtension } from './renders';
import { Sync, SYNC_LIMITS } from './sync';

/* Rendering in Powermove Cloud, under `/v2/cloud-renders`: for members of a workspace on Aero. A render belongs to the
   workspace that pays for it, and a shared project's to that project's (`other_workspace` 409 through another). Only whoever
   asked for one sees it: `not_found` for everyone else. The workspace's owners read `Overview`, which has no picture.

   1. Price, from a few figures. Nothing else is said before the press.
   2. Start, signed (`start_cloud_render`): the render, the most it may cost, and each file that is normally kept off the
      cloud and may go up for this one. The most is held; settled once, when the video is in or the person cancels; and given
      back for anything else.
   3. Files: what the render is drawn from, as the Mac works it out. The answer says what must be sent. What someone sent stays
      theirs: nobody else can use it, or learn from any answer that it is here.
   4. Media and Uploads, then Ready.

   preparing -> sending -> waiting -> starting -> drawing -> checking -> done, or `failed` or `cancelled` from any of them. Closing the Mac loses
   nothing. Every step may be repeated: it answers as it did. `changed` 409 when the render is past it. */

const Size = z.number().int().nonnegative();
const Credits = z.number().int().nonnegative();
/** The build of the engine that packs the folder, and that draws it: both have to be the same. */
export const EngineBuild = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._+-]{0,99}$/);
export const CLOUD_LIMITS = {
  /** Files one Files request names, and one render. */ named: 5000, files: 200_000,
  /** Everything a render is drawn from, and its longest side. */ bytes: 150 * 2 ** 30, side: 8192,
  /** Files off the cloud that one yes names. */ offCloud: 5000,
} as const;

/** What a machine of ours can encode; the rest is for a Mac. */
export const CloudSettings = RenderSettings.superRefine(({ format, alpha, size, draftFromProxies }, ctx) => {
  const no = (path: string, message: string) => ctx.addIssue({ code: 'custom', path: [path], message });
  if (format.kind !== 'h264' && format.kind !== 'hevc') no('format', 'only H.264 and HEVC');
  if (alpha !== 'none') no('alpha', 'no alpha');
  if (Math.max(size.width, size.height) > (format.kind === 'h264' ? 4096 : CLOUD_LIMITS.side)) no('size', 'too large');
  if (draftFromProxies) no('draftFromProxies', 'no proxies');
});
/** How heavy it is to draw: how long this Mac took for a frame, in microseconds. The server makes its own of it. */
const Weight = z.strictObject({ frameMicros: z.number().int().min(0).max(3_600_000_000) });
const Figures = { workspaceId: Uuid, projectId: Uuid.nullable(), engine: EngineBuild, settings: CloudSettings, weight: Weight };

/** `maximum`: the most it costs, and what Start signs. `seconds`: how long a machine may draw; past it the render stops and
    costs nothing. `room`: what is kept free for the video in the workspace's storage. */
export const CloudPrice = z.object({ maximum: Credits, seconds: z.number().int().positive(), room: Size });
export type CloudPrice = z.infer<typeof CloudPrice>;

export const CloudState = z.enum(['preparing', 'sending', 'waiting', 'starting', 'drawing', 'checking', 'done', 'failed', 'cancelled']);
export type CloudState = z.infer<typeof CloudState>;
/** What a renderer may stop with. Which text, effect or file it was, the app works out from `CloudFailure`. */
export const CloudStop = z.enum(['folder', 'cannot_draw', 'missing', 'memory', 'disk', 'shader', 'broken', 'crashed']);
export type CloudStop = z.infer<typeof CloudStop>;
/** Besides those: `too_slow` it reached its limit; `files_gone` something it needs was taken away; `extension_blocked`; `no_access`
    the person or the project left the workspace; `version_off` this build isn't rendered any more; `expired` it waited too long;
    `ours` it was our fault. */
export const CloudReason = z.enum([...CloudStop.options, 'too_slow', 'files_gone', 'extension_blocked', 'no_access', 'version_off', 'expired', 'ours']);
export type CloudReason = z.infer<typeof CloudReason>;
/** Where in the project it stopped: the first 16 digits of the SHA-256 of an id. Whoever has the project finds it by that. */
const ShortId = z.string().regex(/^[0-9a-f]{16}$/);
/** Numbers and hashes only: nothing a machine says is ever shown as words. `files`: the render's own that were taken away. */
export const CloudFailure = z.object({ reason: CloudReason, files: z.array(Sha256).max(100), composition: ShortId.nullable(), layer: ShortId.nullable(), asset: ShortId.nullable(), frame: z.number().int().min(0).max(1_000_000_000).nullable() });
export type CloudFailure = z.infer<typeof CloudFailure>;

const Locked = {
  /** Where the app keeps the project. It says which project to show it with, and gives nobody anything. */
  documentId: z.string().min(1).max(200), /** The version it was, if that was ever shared. */ commit: Sha1.nullable(),
  comp: z.string().min(1).max(200).regex(/^[^\p{Cc}]*$/u), /** Those it draws with: one blocked meanwhile stops it. */ extensions: z.array(RunningExtension).max(500),
};
export const CloudRender = z.object({
  id: Uuid, workspaceId: Uuid, projectId: Uuid.nullable(), engine: EngineBuild, settings: RenderSettings, ...Locked,
  state: CloudState, askedAt: IsoDate, endedAt: IsoDate.nullable(), /** When it is given up unless it gets on. */ expiresAt: IsoDate.nullable(),
  maximum: Credits, /** What it cost, once that is settled. */ cost: Credits.nullable(),
  /** In thousandths. */ drawn: z.number().int().min(0).max(1000), /** Renders before it, while it waits. */ ahead: z.number().int().nonnegative().nullable(),
  offCloud: z.array(Sha256), failure: CloudFailure.nullable(),
  /** `keptUntil`: when it goes. */
  video: z.object({ sha256: Sha256, size: Size, keptUntil: IsoDate }).nullable(),
  /** The person said it is broken: a person of ours looks first, it was paid back, or it wasn't. */ broken: z.enum(['looking', 'paid_back', 'refused']).nullable(),
});
export type CloudRender = z.infer<typeof CloudRender>;
/** `media`: a file of the project as the person has it. `made`: what the app made of the project. `once`: goes as soon as the render
    ends, for whatever was made from a file that is off the cloud. */
export const CloudFile = z.strictObject({ sha256: Sha256, size: z.number().int().positive().max(CLOUD_LIMITS.bytes), kind: z.enum(['media', 'made']), once: z.boolean().default(false) });
export type CloudFile = z.infer<typeof CloudFile>;

const One = z.object({ renderId: Uuid }), Upload = One.extend({ uploadId: Uuid });
export const CloudRenders = {
  /** POST /price. `cloud_unavailable` 503, its `reason`: off, version (this build isn't rendered) or busy (no more today). `cloud_paused`
      403: too much of the workspace's machine time came to nothing, until we have looked. `too_long` 422. */
  Price: { Req: Req(Empty, Empty, z.strictObject(Figures)), Res: CloudPrice },
  /**
   * POST /, with `start_cloud_render`. `id` is the app's: pressed twice, or asked again after a lost answer, it is one render
   * (and then needs no signature). `maximum` must be the price of now: `price_changed` 409 has the new one. `offCloud`:
   * `off_cloud` 403 names those that a workspace that takes only proxies doesn't let go up even with a yes. Otherwise as Price,
   * and `limit_reached` 409 (`cloudRenders`), `storage_full` 413, `payment_needed` 402 (a render never buys storage),
   * `credits_exhausted`, `extra_usage_paused`, `payment_failed` 402, `extension_blocked` 409 (`extensions`, by id).
   */
  Start: { Req: Req(Empty, Empty, z.strictObject({ id: Uuid, ...Figures, ...Locked, maximum: Credits, offCloud: z.array(Sha256).max(CLOUD_LIMITS.offCloud) })), Res: CloudRender },
  /** GET /: the caller's own in one workspace, newest first, 100. */
  List: { Req: Req(Empty, z.object({ workspaceId: Uuid })), Res: z.object({ items: z.array(CloudRender) }) },
  /** GET /overview, owners: every render of the workspace, and nothing of what it shows. */
  Overview: { Req: Req(Empty, z.object({ workspaceId: Uuid })), Res: z.object({ items: z.array(z.object({
    id: Uuid, by: Someone.nullable(), state: CloudState, askedAt: IsoDate, endedAt: IsoDate.nullable(), width: z.number().int(), height: z.number().int(), frames: z.number().int(), bytes: Size.nullable(), cost: Credits.nullable(), paidBack: z.boolean(),
  })) }) },
  /** GET /:renderId */
  Get: { Req: Req(One), Res: CloudRender },
  /**
   * POST /:renderId/files, as often as it takes. `missing`: what must be sent. `again`: forget what was named before. `off_cloud` 403: files the
   * person has no yes for, by hash, which is all the server knows; the render stays as it is, to be cancelled and asked for anew.
   */
  Files: { Req: Req(One, Empty, z.strictObject({ files: z.array(CloudFile).min(1).max(CLOUD_LIMITS.named), again: z.boolean().default(false) })), Res: z.object({ missing: z.array(Sha256) }) },
  /** POST /:renderId/media: small files that Files named, as `Sync.Media`. */
  Media: { Req: Req(One, z.instanceof(FormData)), Res: Sync.Media.Res },
  /** POST /:renderId/uploads and what is under it: large ones, as `Sync.UploadStart` and the rest. */
  UploadStart: { Req: Req(One, Empty, z.strictObject({ sha: Sha256 })), Res: Sync.UploadStart.Res },
  UploadPart: { Req: Req(Upload.extend({ part: z.coerce.number().int().min(1).max(10_000) })), Res: z.void() },
  UploadFinish: { Req: Req(Upload), Res: Sync.UploadFinish.Res },
  UploadAbort: { Req: Req(Upload), Res: z.void() },
  /** POST /:renderId/ready: all is there. `manifest` is one of the files, `files` how many there are. `files_missing` 422 names some that aren't here. */
  Ready: { Req: Req(One, Empty, z.strictObject({ manifest: Sha256, files: z.number().int().positive().max(CLOUD_LIMITS.files) })), Res: CloudRender },
  /** POST /:renderId/cancel. What was drawn until then is paid for. */
  Cancel: { Req: Req(One), Res: CloudRender },
  /** GET /:renderId/video, with Range. */
  Video: { Req: Req(One), Res: z.instanceof(Uint8Array) },
  /** POST /:renderId/broken: the video can't be played, or isn't what was asked for. It is deleted, and what it cost comes back:
      at once, or after we have looked. */
  Broken: { Req: Req(One), Res: CloudRender },
} as const;
export const CLOUD_MEDIA_BYTES = SYNC_LIMITS.mediaBytes;

/* A machine that draws one render, under `/v2/machine`. No sign-in opens these, and what opens these opens nothing else.

   Its order holds a ticket. Exchange turns that into a pass, once the provider says that this machine is running: for the key the
   machine made, which signs; another key ends the attempt. The pass (`X-Powermove-Pass`) reads this render's files and hands in one video, for as
   long as the machine says that it is alive. `over` 410: the render doesn't need this machine any more, which then stops. */
export const MACHINE_PASS_HEADER = 'X-Powermove-Pass';
/** What the key signs, over its own name too. ECDSA P-256 with SHA-256, r and s. */
export const exchangeMessage = (ticket: string, key: string) => `powermove-machine\n1\n${ticket}\n${key}`;
const Range = z.object({ after: Sha256.optional() });
export const Machine = {
  /** POST /exchange. `not_yet` 409: ask again in a moment. The same key asking again gets the same pass. */
  Exchange: { Req: Req(Empty, Empty, z.strictObject({ ticket: z.string().regex(/^[A-Za-z0-9_-]{43}$/), key: z.string().regex(/^[A-Za-z0-9_-]{87}$/), signature: z.string().regex(/^[A-Za-z0-9_-]{86}$/) })), Res: z.object({
    pass: z.string(), /** Seconds it holds without a word. */ holds: z.number().int().positive(), engine: EngineBuild, manifest: Sha256, files: z.number().int().positive(), bytes: Size,
    /** How long it may draw, and how large its video may be. */ seconds: z.number().int().positive(), room: Size,
  }) },
  /** GET /files: every file of the render, by hash, 5,000 at a time. */
  Files: { Req: Req(Empty, Range), Res: z.object({ files: z.array(z.object({ sha256: Sha256, size: Size })), more: z.boolean() }) },
  /** GET /files/:sha256, with Range. */
  File: { Req: Req(z.object({ sha256: Sha256 })), Res: z.instanceof(Uint8Array) },
  /** POST /alive, every few seconds: the pass holds for longer. Stages only go forward. */
  Alive: { Req: Req(Empty, Empty, z.strictObject({ stage: z.enum(['fetching', 'drawing', 'checking']), drawn: z.number().int().min(0).max(1000).default(0) })), Res: NoContent },
  /** POST /uploads and what is under it: the video, once it is checked. */
  UploadStart: { Req: Req(Empty, Empty, z.strictObject({ sha: Sha256, size: z.number().int().positive() })), Res: Sync.UploadStart.Res },
  UploadPart: { Req: Req(z.object({ uploadId: Uuid, part: z.coerce.number().int().min(1).max(10_000) })), Res: z.void() },
  UploadFinish: { Req: Req(z.object({ uploadId: Uuid })), Res: Sync.UploadFinish.Res },
  /** POST /finish. `uploadId`: its own, finished. */
  Finish: { Req: Req(Empty, Empty, z.strictObject({ uploadId: Uuid })), Res: NoContent },
  /** POST /stop. `walls`: the renderer's place isn't shut off on this machine. `lost`: the machine's own trouble. */
  Stop: { Req: Req(Empty, Empty, z.strictObject({ reason: z.enum([...CloudStop.options, 'walls', 'lost']), composition: ShortId.optional(), layer: ShortId.optional(), asset: ShortId.optional(), frame: z.number().int().min(0).max(1_000_000_000).optional() })), Res: NoContent },
} as const;
