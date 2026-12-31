import { z } from 'zod';
import { Face, FACES, Someone } from './avatar';
import { IsoDate, Sha1, Sha256, typedName, Uuid } from './common';
import { Empty, NoContent, Req } from './req';
import { Sync } from './sync';

/* Review links: a video sent to a client, who watches it in a browser and writes on it, without an account.

   A link is made for one client and one composition, and keeps its address. Each time a video is sent to it the count goes
   up, V1, V2, V3; the address opens the newest that is there. A note belongs to the video it was written on, at a frame of
   that video, and stays there: nobody says where it would be in an edit that has changed since.

   `Reviews` is the app's side, signed in. `ReviewPage` is the page's: a host of its own, which knows the link's secret and
   nothing of anyone's account. Neither can reach the other's. */

export const REVIEW_LIMITS = {
  /** The longest side of a video, and what it may weigh and last. */
  side: 4096, bytes: 20 * 1024 ** 3, seconds: 4 * 3600,
  links: 500, videos: 200,
  /** Per link, over all its videos; replies count. */
  notes: 5000, noteChars: 4000,
  strokes: 40, points: 400, inkPoints: 4000,
  /** One JPEG: the first frame, a sheet of small ones, or a note's frame. */
  pictureBytes: 4 * 1024 * 1024,
} as const;

const Count = z.number().int().nonnegative();
const Ticks = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);
const Rate = z.strictObject({ num: z.number().int().min(1).max(0xffff_ffff), den: z.number().int().min(1).max(0xffff_ffff) });
const Side = z.number().int().min(16).max(REVIEW_LIMITS.side).multipleOf(2);

/** Lines drawn on the picture, each from point to point; a point is where it is across and down, 0 to 1. One point is a tap. */
const Unit = z.number().min(0).max(1);
export const Ink = z.array(z.array(z.tuple([Unit, Unit])).min(1).max(REVIEW_LIMITS.points)).max(REVIEW_LIMITS.strokes)
  .refine((strokes) => strokes.reduce((sum, { length }) => sum + length, 0) <= REVIEW_LIMITS.inkPoints);
export type Ink = z.infer<typeof Ink>;

/** Whoever wrote or answered on the page: the name they typed, which nobody checked, and a face given to them. The id is
    the link's own for them: the same person at another link is somebody else. */
export const Visitor = z.object({ id: Uuid, name: z.string(), face: z.enum(FACES), colour: Face.shape.colour });
export type Visitor = z.infer<typeof Visitor>;

export const ReviewReply = z.object({ id: Uuid, by: Visitor, text: z.string(), at: IsoDate });
/** `open` until the editor says otherwise. Changed by its writer after that, it is open again. */
export const NoteState = z.enum(['open', 'done', 'dismissed']);
const Note = z.object({
  id: Uuid, videoId: Uuid, by: Visitor,
  /** The frame of the video it was written on, from 0; null is about the whole video. */
  frame: Count.nullable(),
  text: z.string(), ink: Ink, at: IsoDate, editedAt: IsoDate.nullable(),
  replies: z.array(ReviewReply),
});

/** `making`: the app draws or sends it. `ready`: there. `withdrawn`: taken back, its notes with it. `removed`: its bytes are
    gone, by the editor's word or because nobody paid; its notes and their pictures stay. */
export const ReviewVideoState = z.enum(['making', 'ready', 'withdrawn', 'removed']);
/** A sheet of small frames for the timeline, left to right and down, one for every `every` frames from the first. */
export const ReviewStrip = z.strictObject({ every: z.number().int().min(1), columns: z.number().int().min(1).max(100), count: z.number().int().min(1).max(2000), width: z.number().int().min(16).max(480), height: z.number().int().min(16).max(480) });
const Film = z.object({ width: Side, height: Side, frameRate: Rate, frames: z.number().int().min(1), audio: z.boolean() });

// ── The app's side ──────────────────────────────────────────────────────────────────────────────────────────────────

const Answer = z.enum(['approved', 'changes']);
export const ReviewAnswer = z.object({ by: Visitor, answer: Answer, at: IsoDate });
export const ReviewVideo = Film.extend({
  id: Uuid, /** 1 for V1. In the order Send was pressed. */ number: z.number().int().min(1), state: ReviewVideoState,
  /** The version of the edit it was made from, by the project's own history, which may be on the sender's Mac only; the
      composition, and the part of it that was sent. */
  commit: Sha1.nullable(), comp: z.string(), range: z.object({ start: Ticks, end: Ticks }),
  by: Someone.nullable(), at: IsoDate, readyAt: IsoDate.nullable(),
  video: z.object({ sha256: Sha256, size: Count }).nullable(), strip: ReviewStrip.nullable(),
  /** Somebody at the link played it. Not who, and not how often. */
  played: z.boolean(), answers: z.array(ReviewAnswer),
  /** Notes on earlier videos that the client is shown as done since this one. */
  done: z.array(Uuid),
});
export type ReviewVideo = z.infer<typeof ReviewVideo>;
/** `off`: turned off, and can be turned on again. `ended`: past its date. `suspended`: by us. `lapsed`: its workspace's plan
    has no links any more; its videos go when that storage does. */
export const ReviewState = z.enum(['on', 'off', 'ended', 'suspended', 'lapsed']);
export const Review = z.object({
  id: Uuid, workspaceId: Uuid,
  /** The project's own id, as in its file. It says which links to show with a project and opens nothing. */
  documentId: z.string(),
  /** The shared project it belongs to: everyone in that reads its notes. Null: only whoever made it does. It goes
      along when they share the project and say so (`Projects.Create`). */
  projectId: Uuid.nullable(),
  comp: z.string(), /** Who it is for, which only this side sees. */ client: z.string(), /** What the page calls the video. */ title: z.string(),
  state: ReviewState,
  /** Null for those who only read it. */
  url: z.string().nullable(),
  password: z.boolean(), endsAt: IsoDate.nullable(), download: z.boolean(), /** New notes are taken. */ comments: z.boolean(),
  by: Someone.nullable(), createdAt: IsoDate,
  /** What the caller may do: `send` new videos, see to notes and change the link, or only `read`. */
  may: z.enum(['send', 'read']),
  videos: z.array(ReviewVideo),
  notes: z.object({ open: Count, all: Count }),
});
export type Review = z.infer<typeof Review>;
export const ReviewNote = Note.extend({
  state: NoteState, seenTo: z.object({ by: Someone.nullable(), at: IsoDate, commit: Sha1.nullable() }).nullable(),
  /** Its frame as a picture is kept (`Still`). */
  still: z.boolean(),
});
export type ReviewNote = z.infer<typeof ReviewNote>;
/** A link as Workspace Settings lists it: an owner sees every one, but of those that aren't theirs or a shared project's, no
    more than this. */
export const ReviewRow = z.object({ id: Uuid, client: z.string(), title: z.string(), projectName: z.string().nullable(), by: Someone.nullable(), createdAt: IsoDate, sentAt: IsoDate.nullable(), state: ReviewState, videos: Count, bytes: Count, mine: z.boolean() });

const Client = typedName(60), Title = typedName(120), Password = z.string().min(4).max(200);
const One = z.object({ reviewId: Uuid }), OneVideo = One.extend({ videoId: Uuid }), OneNote = One.extend({ noteId: Uuid });
const Comp = z.string().min(1).max(200).regex(/^[^\p{Cc}]*$/u);
const JPEG = z.instanceof(Uint8Array);

/* Under /v2, signed in. A link the caller may not read is `not_found` 404, whether or not it exists; one they only read is
   `not_yours` 403 for what changes it. `plan_required` 402: the workspace's plan has no links. Those of a project that isn't
   shared are its maker's alone. Everyone who reads one hears `{"review":"<id>"}` on the live line when it changes. */
export const Reviews = {
  /** GET /reviews?documentId=: the links of a project that the caller reads, newest first. */
  OfProject: { Req: Req(Empty, z.object({ documentId: z.string().min(1).max(200) })), Res: z.object({ items: z.array(Review) }) },
  /** GET /workspaces/:workspaceId/reviews: every link, for its settings. A member gets those they read. */
  OfWorkspace: { Req: Req(z.object({ workspaceId: Uuid })), Res: z.object({ items: z.array(ReviewRow) }) },
  /** POST /workspaces/:workspaceId/reviews. `id` is the app's, so that asking again after a lost answer makes no second.
      `projectId`: the shared project, if it is one. The address works at once and says that a video is on its way. */
  Make: { Req: Req(z.object({ workspaceId: Uuid }), Empty, z.strictObject({
    id: Uuid, documentId: z.string().min(1).max(200), projectId: Uuid.nullable().default(null), comp: Comp, client: Client, title: Title,
    password: Password.nullable().default(null), endsAt: IsoDate.nullable().default(null), download: z.boolean().default(false),
  })), Res: Review },
  Get: { Req: Req(One), Res: Review },
  /** PATCH /reviews/:reviewId. A new password asks everyone again. */
  Change: { Req: Req(One, Empty, z.strictObject({ client: Client, title: Title, password: Password.nullable(), endsAt: IsoDate.nullable(), download: z.boolean(), comments: z.boolean(), on: z.boolean() }).partial()), Res: Review },
  /** DELETE /reviews/:reviewId: the address is gone for good, with its notes. A workspace's owner may end any. */
  End: { Req: Req(One), Res: NoContent },

  /** POST /reviews/:reviewId/videos, when Send is pressed: it has its number from here on. `id` is the app's. `done`: notes of
      this link that the client is shown as done with it; each has to be `done`. */
  Send: { Req: Req(One, Empty, Film.strict().extend({ id: Uuid, commit: Sha1.nullable(), comp: Comp, range: z.strictObject({ start: Ticks, end: Ticks }), done: z.array(Uuid).max(REVIEW_LIMITS.notes) })), Res: Review },
  /** PUT /reviews/:reviewId/videos/:videoId/{poster,strip}: a JPEG, before Ready. GET: the JPEG, for a Mac that
   *  doesn't have the video yet. */
  Picture: { Req: Req(OneVideo.extend({ picture: z.enum(['poster', 'strip']) }), Empty, JPEG), Res: NoContent },
  /** POST /reviews/:reviewId/uploads. The file itself goes up in parts, as any large one does: `Sync.UploadPart`, `UploadFinish` and
      `UploadAbort` under this path. No project takes one of kind `review`, and a link takes no other. */
  UploadStart: { Req: Req(One, Empty, z.strictObject({ kind: z.literal('review'), sha: Sha256, size: z.number().int().positive().max(REVIEW_LIMITS.bytes) })), Res: Sync.UploadStart.Res },
  /** POST /reviews/:reviewId/videos/:videoId/ready, once the file and the poster are up. The server looks at the file: H.264 in
      an MP4 with its index first, of the size and length `Send` said, or `bad_video` 422. The page shows it unless a later
      one is there. Again: answers the same. */
  Ready: { Req: Req(OneVideo, Empty, z.strictObject({ sha256: Sha256, strip: ReviewStrip.nullable() })), Res: Review },
  /** POST …/:videoId/withdraw: taken back, or never sent. The page shows the one before it, and nothing of this one or its notes. */
  Withdraw: { Req: Req(OneVideo), Res: Review },
  /** POST …/:videoId/remove: frees its storage. Its notes stay. */
  Remove: { Req: Req(OneVideo), Res: Review },
  /** GET …/:videoId/file: the video, for the app's own viewer. Answers with a link that is good for a while and takes ranges. */
  File: { Req: Req(OneVideo), Res: z.object({ url: z.string(), expiresAt: IsoDate }) },

  /** GET /reviews/:reviewId/notes, of every video that wasn't withdrawn, by when they were written. */
  Notes: { Req: Req(One), Res: z.object({ items: z.array(ReviewNote) }) },
  /** POST …/notes/:noteId/state. `commit`: the version of the edit it was seen to in. */
  See: { Req: Req(OneNote, Empty, z.strictObject({ state: NoteState, commit: Sha1.nullable().default(null) })), Res: ReviewNote },
  DeleteNote: { Req: Req(OneNote), Res: NoContent },
  /** GET and PUT …/notes/:noteId/still: its frame as a JPEG. The app makes it from the video; the first one stays. */
  Still: { Req: Req(OneNote, Empty, JPEG), Res: NoContent },
} as const;

/** What a notice of kind `review_round` says (`Detail.review`): a client wrote, and has stopped for now. `answer`: what they
    pressed, if they did. One for a round, not one for each note. */
export const ReviewRound = z.object({ id: Uuid, documentId: z.string(), client: z.string(), title: z.string(), videoId: Uuid, number: z.number().int(), notes: Count, answer: Answer.nullable() });

// ── The page's side ─────────────────────────────────────────────────────────────────────────────────────────────────

/** A note as the page shows it. `done`: the client is told so, with the newest video, never sooner. */
export const PageNote = Note.extend({ mine: z.boolean(), done: z.boolean(), /** An address, once there is one. */ still: z.string().nullable(), replies: z.array(ReviewReply.extend({ mine: z.boolean() })) });
export type PageNote = z.infer<typeof PageNote>;
export const PageVideo = Film.extend({
  id: Uuid, number: z.number().int().min(1), at: IsoDate,
  /** Addresses on the page's own host, good for as long as the link is. Null once its bytes were removed. */
  src: z.string().nullable(), poster: z.string().nullable(), strip: ReviewStrip.extend({ src: z.string() }).nullable(),
  answers: z.array(ReviewAnswer.extend({ mine: z.boolean() })),
});
export type PageVideo = z.infer<typeof PageVideo>;
export const Page = z.object({
  title: z.string(), /** Who sent it. */ by: z.string(),
  /** Newest first. Empty while the first is on its way. */
  videos: z.array(PageVideo), /** A newer one is being made. */ coming: z.boolean(),
  notes: z.array(PageNote), comments: z.boolean(), download: z.boolean(),
  /** Whoever this browser said it is. */
  me: Visitor.nullable(),
});
export type Page = z.infer<typeof Page>;

/** The link's secret in its address: 22 letters, digits, - and _. */
export const ReviewSecret = z.string().regex(/^[A-Za-z0-9_-]{22}$/);
const AtLink = z.object({ secret: ReviewSecret }), AtNote = AtLink.extend({ noteId: Uuid });
const Words = z.string().trim().min(1).max(REVIEW_LIMITS.noteChars);
export const VISITOR_HEADER = 'X-Visitor', PASS_HEADER = 'X-Pass';

/* The page's own host serves `/:secret` and, under /api/:secret, these. No cookies: what a browser keeps, it keeps itself and
   sends as a header. `X-Visitor` is the token `Enter` gave it; `X-Pass` is what `Open` gave for the password.

   Refusals, as `{"error":{"code"}}`: `gone` 404 for a link that never was, is off, ended or suspended, all alike;
   `password` 401, with nothing else of the link; `wrong_password` 403; `unknown_visitor` 401: enter again; `closed` 403: no
   new notes; `full` 409; `rate_limited` 429 with Retry-After. */
export const ReviewPage = {
  /** GET /api/:secret. */
  Get: { Req: Req(AtLink), Res: Page },
  /** POST /api/:secret/open: the password, for a pass. */
  Open: { Req: Req(AtLink, Empty, z.strictObject({ password: z.string().max(200) })), Res: z.object({ pass: z.string() }) },
  /** POST /api/:secret/enter: a name, once. With a token, that visitor's new name. */
  Enter: { Req: Req(AtLink, Empty, z.strictObject({ name: typedName(60) })), Res: z.object({ token: z.string(), me: Visitor }) },
  /** POST /api/:secret/notes. `id` is the page's, so that sending again after a lost answer writes no second. */
  Write: { Req: Req(AtLink, Empty, z.strictObject({ id: Uuid, videoId: Uuid, frame: Count.nullable(), text: Words, ink: Ink.default([]) })), Res: PageNote },
  /** PATCH and DELETE /api/:secret/notes/:noteId, one's own. */
  Edit: { Req: Req(AtNote, Empty, z.strictObject({ text: Words })), Res: PageNote },
  Delete: { Req: Req(AtNote), Res: NoContent },
  /** POST /api/:secret/notes/:noteId/replies, and DELETE …/replies/:replyId, one's own. */
  Reply: { Req: Req(AtNote, Empty, z.strictObject({ id: Uuid, text: Words })), Res: PageNote },
  DeleteReply: { Req: Req(AtNote.extend({ replyId: Uuid })), Res: PageNote },
  /** PUT /api/:secret/answer, about one video; null takes it back. Ends the round. */
  Answer: { Req: Req(AtLink, Empty, z.strictObject({ videoId: Uuid, answer: Answer.nullable() })), Res: Page },
  /** POST /api/:secret/played, once it really plays. */
  Played: { Req: Req(AtLink, Empty, z.strictObject({ videoId: Uuid })), Res: NoContent },
  /** POST /api/:secret/report. */
  Report: { Req: Req(AtLink, Empty, z.strictObject({ reason: z.string().trim().min(1).max(1000) })), Res: NoContent },
} as const;
/** GET /api/:secret/live, a WebSocket (`?pass=`, where there is a password): `look` again, something is new; or it is `gone`,
    and the player stops. `withdrawn`: this video was taken back. After any other close the page connects again. */
export const PageSays = z.union([z.object({ look: z.literal(true) }), z.object({ gone: z.literal(true) }), z.object({ withdrawn: Uuid })]);
