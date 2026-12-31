import { z } from 'zod';
import { IsoDate, Sha1, Sha256, Uuid } from './common';
import { Empty, NoContent, Req } from './req';
import { ExtensionCloudId, Stamp } from './sync';

/* Asking someone in the project to render a version of it, under `/v2/projects/:projectId/renders`. A request locks all
   that decides the picture: the version, the extensions running on the asker's screen, and the export's settings. Fonts
   and footage are the version's own. It changes for nobody afterwards; what may change is whether it can still be drawn
   (a file taken out of the cloud, an extension blocked), and the answers below say so.

   The server takes from the asker only what they could have pushed: a version of this project, extension versions it or
   its library holds, nothing blocked, and all of it readable by both of them. Unpushed edits are pushed first.

   Accept, Decline, Fail and Finish are for the person asked, Cancel for the asker: `not_yours` 403 for anyone else.
   Any of them is `changed` 409 when the request is past it; the same one again answers as it did.

   asked -> accepted -> done | failed. While asked: declined, cancelled or expired (7 days). While accepted: cancelled,
   or expired 7 days after the yes. */

/** The largest picture an export makes on a side. */
const Side = z.number().int().min(1).max(16_384);
const Ticks = z.number().int().min(Number.MIN_SAFE_INTEGER).max(Number.MAX_SAFE_INTEGER);
/** The app's own export settings (`ExportSettings` in pm-protocol) for one video file, less what is the business of the
    Mac that renders: where the file goes, its name, what happens after. Anything else in it is refused. */
export const RenderSettings = z.strictObject({
  format: z.discriminatedUnion('kind', [
    z.strictObject({ kind: z.literal('proRes'), profile: z.enum(['proxy', 'lt', 'standard', 'hq', 'p4444', 'p4444Xq']) }),
    z.strictObject({ kind: z.literal('h264') }),
    z.strictObject({ kind: z.literal('hevc'), tenBit: z.boolean(), container: z.enum(['mp4', 'mov']) }),
    z.strictObject({ kind: z.literal('webm'), codec: z.enum(['vp9', 'vp8']) }),
  ]),
  alpha: z.enum(['none', 'straight', 'premultiplied']),
  quality: z.enum(['draft', 'social', 'high', 'max']),
  size: z.strictObject({ width: Side, height: Side }),
  frameRate: z.strictObject({ num: z.number().int().min(1).max(0xffff_ffff), den: z.number().int().min(1).max(0xffff_ffff) }),
  range: z.strictObject({ start: Ticks, end: Ticks }).refine(({ start, end }) => start < end),
  audio: z.boolean(),
  audioIndexPlayhead: Ticks.optional(),
  motionBlur: z.boolean(),
  color: z.discriminatedUnion('kind', [
    z.strictObject({ kind: z.literal('rec709Broadcast') }),
    z.strictObject({ kind: z.literal('rec709QuickTime'), candidate: z.enum(['cicp1_13_1', 'cicp1_2_1Gamma22']) }),
    z.strictObject({ kind: z.literal('rec2100Pq') }),
    z.strictObject({ kind: z.literal('rec2100Hlg') }),
  ]),
  precision: z.enum(['unorm8', 'float16', 'float32']),
  dither: z.boolean(),
  /** The asker chose a draft from proxies. */
  draftFromProxies: z.boolean(),
  delivery: z.strictObject({
    audioCoding: z.enum(['pcm16', 'pcm24', 'pcmFloat', 'aac']).optional(),
    timecode: z.strictObject({
      start: z.string().regex(/^\d\d:\d\d:\d\d[:;]\d{2,3}$/), dropFrame: z.boolean(),
      /** A tape's name, which no Mac may take for a path. */
      reel: z.string().min(1).max(255).regex(/^[^\p{Cc}/\\:]*$/u).nullable(),
    }).optional(),
    hideCaptions: z.boolean().default(false),
    withoutDolbyVision: z.boolean().default(false),
    bitrateKbps: z.number().int().min(1).max(10_000_000).optional(),
  }).default({ hideCaptions: false, withoutDolbyVision: false }),
});
export type RenderSettings = z.infer<typeof RenderSettings>;

const ExtensionName = z.string().regex(/^[a-z0-9][a-z0-9-]{0,63}$/);
/** An extension running on the asker's screen: a version by its tree, or a Store extension by its release. `edited`: the
    asker changed their copy, so the release may not draw what they saw. */
const Running = { id: ExtensionCloudId, extensionId: ExtensionName, tree: Sha1 };
const RunningFromStore = { id: z.string().regex(/^store:[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/), extensionId: ExtensionName, release: Uuid, edited: z.boolean().default(false) };
export const RunningExtension = z.union([z.strictObject(Running), z.strictObject(RunningFromStore)]);
export type RunningExtension = z.infer<typeof RunningExtension>;

export const RenderState = z.enum(['asked', 'accepted', 'declined', 'cancelled', 'expired', 'done', 'failed']);
export const RenderFailure = z.enum(['files_missing', 'fonts_missing', 'extension_missing', 'extension_failed', 'disk_full', 'stopped', 'failed']);
export type RenderFailure = z.infer<typeof RenderFailure>;
export const RenderRequest = z.object({
  id: Uuid, projectId: Uuid, commit: Sha1, /** The composition's id. */ comp: z.string(), settings: RenderSettings,
  /** Nothing else is loaded to draw it. `guests`: this version carries their changes, which no member had accepted when
      it was asked for, or has not now: read as in `HeldExtension`. */
  extensions: z.array(z.union([z.object({ ...Running, guests: z.array(Stamp), blocked: z.boolean() }), z.object(RunningFromStore)])),
  /** Who asks, and who is asked. As in `Stamp`, null is someone the caller isn't to know. */
  from: Stamp.shape.user, to: Stamp.shape.user,
  state: RenderState, askedAt: IsoDate, expiresAt: IsoDate, answeredAt: IsoDate.nullable(), endedAt: IsoDate.nullable(),
  /** Files that the person who said yes gives from their own drive. */
  drive: z.array(Sha256),
  /** While accepted: how much of it is drawn, in thousandths, as the other Mac last said. */
  drawn: z.number().int().min(0).max(1000).default(0),
  failure: z.object({ reason: RenderFailure, media: z.array(Sha256) }).nullable(),
  /** The finished video: a file of the project from now on, fetched through Downloads. */
  video: z.object({ sha256: Sha256, size: z.number().int().nonnegative(), state: z.enum(['stored', 'removed']) }).nullable(),
});
export type RenderRequest = z.infer<typeof RenderRequest>;
/** A file the version uses that isn't in the cloud. `yours`: the caller is who said it stays on their drive. `name` is
    what the project calls it, so for one of their own show the name it has on this Mac. */
export const RenderFile = z.object({ sha256: Sha256, size: z.number().int().nonnegative(), state: z.enum(['drive', 'removed']), name: z.string(), by: Stamp, yours: z.boolean() });
/** Someone who could be asked. `seen`: when their app was last there, no closer than that; null is longer than a week. */
export const RenderPerson = z.object({ user: Stamp.shape.user.unwrap(), as: Stamp.shape.as, seen: z.enum(['now', 'day', 'week']).nullable() });

const Project = z.object({ projectId: Uuid });
const One = Project.extend({ renderId: Uuid });
export const Renders = {
  /** GET /renders: the newest 200. A guest sees those they asked for or were asked, and finished videos of versions they
      may read. */
  List: { Req: Req(Project), Res: z.object({ items: z.array(RenderRequest) }) },
  /**
   * POST /renders. `id` is the app's, so that asking again after a lost answer finds the same request. `to`: someone in the
   * project other than the caller; a guest may ask those they can see. `not_found` 404: no such version or person here.
   * `render_refused` 409 says which extension versions stand in the way, or that the other person can't read this version.
   * `limit_reached` 409 past 20 open requests of the caller's.
   */
  Ask: { Req: Req(Project, Empty, z.strictObject({
    id: Uuid, commit: Sha1, comp: z.string().min(1).max(200).regex(/^[^\p{Cc}]*$/u), to: z.string().min(1).max(200),
    extensions: z.array(RunningExtension).max(500), settings: RenderSettings,
  })), Res: RenderRequest },
  /** GET /renders/people: who can be asked to render the newest version the caller reads, last seen first, and which of its
      files aren't in the cloud (`commit` null: there is no version yet). Someone has a `drive` file when `by` is them.
      GET /branches/:branchId/renders/people is the same for a branch. */
  People: { Req: Req(Project), Res: z.object({ commit: Sha1.nullable(), people: z.array(RenderPerson), absent: z.array(RenderFile) }) },
  /** GET /renders/:renderId, with the version's files that aren't in the cloud. */
  Get: { Req: Req(One), Res: z.object({ request: RenderRequest, absent: z.array(RenderFile) }) },
  /** POST /renders/:renderId/accept, by the person asked, with `accept_render_request`. `drive`: the files from their own
      drives that will appear, as they were shown; each is one of `absent`. No other file of theirs may be drawn.
      `changed` 409: it is no longer open, or can no longer be drawn as it was asked. */
  Accept: { Req: Req(One, Empty, z.object({ drive: z.array(Sha256).max(5000).default([]) })), Res: RenderRequest },
  /** POST /renders/:renderId/decline, by the person asked, before a yes. */
  Decline: { Req: Req(One), Res: RenderRequest },
  /** POST /renders/:renderId/cancel, by the asker. */
  Cancel: { Req: Req(One), Res: RenderRequest },
  /** POST /renders/:renderId/progress, by the person who said yes, now and then while they draw. 204. */
  Progress: { Req: Req(One, Empty, z.object({ drawn: z.number().int().min(0).max(1000) })), Res: NoContent },
  /** POST /renders/:renderId/fail, by the person who said yes. `media`: the version's files that stood in the way. */
  Fail: { Req: Req(One, Empty, z.object({ reason: RenderFailure, media: z.array(Sha256).max(1000).default([]) })), Res: RenderRequest },
  /** POST /renders/:renderId/finish, by the person who said yes, once the video was sent as any file of the project is
      (Media or Uploads). `objects_missing` 422 if it wasn't. */
  Finish: { Req: Req(One, Empty, z.object({ sha256: Sha256 })), Res: RenderRequest },
} as const;
