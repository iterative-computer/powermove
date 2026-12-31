/* A review link as its visitors have it (`ReviewPage` in wire/reviews.ts). Each function is given the link the visitor was let
   into (`visitorAt` in access.ts) and looks at nothing outside it: every id a page sends is looked for at that link alone. */
import { and, eq, inArray, ne, sql } from 'drizzle-orm';
import type { z } from 'zod';
import { sha256Hex } from '@powermove/registry/git';
import { FACE_COLOURS, FACES, REVIEW_LIMITS, shownText, type Page, type PageNote, type ReviewPage, type Visitor } from '@powermove/registry/wire';
import { gone, openLink, type OpenLink } from '../access';
import { base64url } from '../base64url';
import type { Data, Db } from '../db/client';
import { outer, rowsOf } from '../db/list';
import { reviewAnswers, reviewDone, reviewFiles, reviewNotes, reviewReplies, reviewReports, reviews, reviewVideos, reviewVisitors } from '../db/schema';
import { changed } from '../live';
import { V2Error } from '../v2-error';
import { dropUnused, linksChanged } from './files';
import { repliesOf, videoState, visitorOf } from './links';
import { endRound, stir } from './round';

type Asked<K extends keyof typeof ReviewPage> = z.output<(typeof ReviewPage)[K]['Req']>['body'];
/** Whoever is at the page, and how its addresses are written: with the secret, which the server doesn't keep, and the pass. */
export interface At { link: OpenLink; secret: string; visitor: typeof reviewVisitors.$inferSelect | null }
export interface Here extends At { visitor: typeof reviewVisitors.$inferSelect }

const tokenHash = (token: string) => sha256Hex(new TextEncoder().encode(token));
export async function visitorBy(db: Db, link: OpenLink, token: string | undefined): Promise<At['visitor']> {
  if (!token || token.length > 100) return null;
  return (await db.select().from(reviewVisitors).where(and(eq(reviewVisitors.reviewId, link.id), eq(reviewVisitors.tokenHash, await tokenHash(token)))).limit(1))[0] ?? null;
}
export function known(at: At): Here {
  if (!at.visitor) throw new V2Error(401, 'unknown_visitor');
  return at as Here;
}

const address = ({ link, secret }: At, fileId: string) => `/api/${secret}/file/${fileId}${link.pass === null ? '' : `?pass=${link.pass}`}`;
const shown = inArray(reviewVideos.state, ['ready', 'removed']);
/** What all that is written at one link may weigh. The page and the app each read all of it at once. */
export const WRITTEN_BYTES = 8 * 1024 * 1024;
const weight = (text: string) => new TextEncoder().encode(text).length;
/** For a note that isn't there: `gone` is the whole link, and shuts the page. */
const noNote = () => new V2Error(404, 'not_found');

export async function page(db: Db, at: At): Promise<Page> {
  const { link, visitor } = at;
  const [videos, answers, notes] = await Promise.all([
    db.select({ video: reviewVideos, file: reviewFiles }).from(reviewVideos).leftJoin(reviewFiles, eq(reviewFiles.id, reviewVideos.fileId)).where(and(eq(reviewVideos.reviewId, link.id), ne(reviewVideos.state, 'withdrawn'))).orderBy(sql`${reviewVideos.number} desc`),
    db.select({ answer: reviewAnswers, by: reviewVisitors }).from(reviewAnswers).innerJoin(reviewVisitors, eq(reviewVisitors.id, reviewAnswers.visitorId)).where(eq(reviewAnswers.reviewId, link.id)).orderBy(reviewAnswers.at),
    notesAt(db, at),
  ]);
  const there = videos.filter(({ video }) => video.state !== 'making');
  return {
    title: link.title, by: link.by, comments: link.comments, download: link.download, me: visitor && visitorOf(visitor), notes,
    coming: videos.some(({ video }) => video.state === 'making' && video.number > (there[0]?.video.number ?? 0)),
    videos: there.map(({ video, file }) => {
      const src = videoState({ state: video.state, file }) === 'ready' ? address(at, file!.id) : null;
      return {
        id: video.id, number: video.number, at: video.at.toISOString(), width: video.width, height: video.height, frameRate: { num: video.rateNum, den: video.rateDen }, frames: video.frames, audio: video.audio,
        src, poster: video.posterId && address(at, video.posterId), strip: src && video.strip && video.stripId ? { ...video.strip, src: address(at, video.stripId) } : null,
        answers: answers.filter(({ answer }) => answer.videoId === video.id).map(({ answer, by }) => ({ by: visitorOf(by), answer: answer.answer, at: answer.at.toISOString(), mine: by.id === visitor?.id })),
      };
    }),
  };
}
/** Notes on what is there. One is done for its writer from the video on that was sent as the answer to it. */
async function notesAt(db: Db, at: At, only?: string): Promise<PageNote[]> {
  const { link, visitor } = at, told = sql<boolean>`exists (select 1 from ${reviewDone} d join ${reviewVideos} v on v.review_id = d.review_id and v.id = d.video_id and v.state in ('ready', 'removed') where d.review_id = ${outer(reviewNotes.reviewId)} and d.note_id = ${outer(reviewNotes.id)})`;
  const [notes, replies] = await Promise.all([
    db.select({ note: reviewNotes, by: reviewVisitors, told }).from(reviewNotes).innerJoin(reviewVisitors, eq(reviewVisitors.id, reviewNotes.visitorId)).innerJoin(reviewVideos, and(eq(reviewVideos.reviewId, reviewNotes.reviewId), eq(reviewVideos.id, reviewNotes.videoId), shown))
      .where(and(eq(reviewNotes.reviewId, link.id), only ? eq(reviewNotes.id, only) : undefined)).orderBy(reviewNotes.at, reviewNotes.id),
    repliesOf(db, link.id, only),
  ]);
  return notes.map(({ note, by, told }) => ({
    id: note.id, videoId: note.videoId, by: visitorOf(by), frame: note.frame, text: note.text, ink: note.ink, at: note.at.toISOString(), editedAt: note.editedAt?.toISOString() ?? null, mine: by.id === visitor?.id,
    done: told && note.state === 'done', still: note.stillId && address(at, note.stillId), replies: (replies.get(note.id) ?? []).map(({ visitorId, ...reply }) => ({ ...reply, mine: visitorId === visitor?.id })),
  }));
}
async function noteAt(db: Db, at: At, noteId: string): Promise<PageNote> {
  const [note] = await notesAt(db, at, noteId);
  if (!note) throw noNote();
  return note;
}

/** A name for whoever has none here yet, with a token for their browser to keep; or a new name. */
export async function enter(data: Data, { link, visitor }: At, token: string | undefined, name: string): Promise<{ token: string; me: Visitor }> {
  if (visitor) {
    const [me] = await data.db.update(reviewVisitors).set({ name }).where(eq(reviewVisitors.id, visitor.id)).returning();
    if (!me) throw new V2Error(401, 'unknown_visitor');
    if (visitor.name !== name) await linksChanged(data.db, sql`r.id = ${link.id}::uuid`);
    return { token: token!, me: visitorOf(me) };
  }
  const made = base64url(crypto.getRandomValues(new Uint8Array(24))), [face, colour] = [FACES, FACE_COLOURS].map((all) => all[Math.floor(Math.random() * all.length)]!) as [Visitor['face'], Visitor['colour']];
  const [me] = await data.db.insert(reviewVisitors).values({ reviewId: link.id, tokenHash: await tokenHash(made), name, face, colour }).returning();
  return { token: made, me: visitorOf(me!) };
}

/** Runs what a visitor writes in one transaction, with the link held: neither turned off nor its videos taken back meanwhile. */
async function writing<T>(data: Data, env: CloudflareBindings, { link }: At, act: (tx: Db) => Promise<T>): Promise<T> {
  return data.tx(async (tx) => {
    await tx.execute(sql`select 1 from reviews where id = ${link.id}::uuid for update`);
    if (!await openLink(tx, env, link.hash)) throw gone();
    const done = await act(tx);
    await linksChanged(tx, sql`r.id = ${link.id}::uuid`);
    return done;
  });
}
/** A video that is on the page; `closed` for one that was taken back while someone wrote. */
async function videoHere(tx: Db, link: OpenLink, videoId: string) {
  const [video] = await tx.select().from(reviewVideos).where(and(eq(reviewVideos.reviewId, link.id), eq(reviewVideos.id, videoId), shown)).limit(1);
  if (!video) throw new V2Error(403, 'closed');
  return video;
}
async function room(tx: Db, link: OpenLink, bytes: number) {
  const [now] = await tx.select({ comments: reviews.comments }).from(reviews).where(eq(reviews.id, link.id)).limit(1);
  if (!now?.comments) throw new V2Error(403, 'closed');
  if ((await fits(tx, link, bytes)).count >= REVIEW_LIMITS.notes) throw new V2Error(409, 'full');
}
/** Refuses so many bytes more than a link may have, and says how much is written there. */
async function fits(tx: Db, link: OpenLink, bytes: number): Promise<{ count: number }> {
  const [there] = rowsOf<{ count: number; bytes: string }>(await tx.execute(sql`select count(*)::int as count, coalesce(sum(bytes), 0) as bytes from (
    select octet_length(text) + octet_length(ink::text) as bytes from review_notes where review_id = ${link.id}::uuid union all select octet_length(text) from review_replies where review_id = ${link.id}::uuid) written`));
  if (Number(there!.bytes) + bytes > WRITTEN_BYTES) throw new V2Error(409, 'full');
  return there!;
}
function words(text: string): string {
  const said = shownText(text);
  if (!said) throw new V2Error(400, 'bad_request');
  return said;
}
const own = (here: Here, noteId: string) => and(eq(reviewNotes.reviewId, here.link.id), eq(reviewNotes.id, noteId), eq(reviewNotes.visitorId, here.visitor.id));

export async function write(data: Data, env: CloudflareBindings, here: Here, { id, videoId, frame, text, ink }: Asked<'Write'>): Promise<PageNote> {
  // To a ten-thousandth of the picture. The database would write a number like 1e-300 out, digit for digit.
  const { link, visitor } = here, said = words(text), drawn = ink.map((stroke) => stroke.map(([x, y]): [number, number] => [Math.round(x * 1e4) / 1e4, Math.round(y * 1e4) / 1e4]));
  await writing(data, env, here, async (tx) => {
    const [there] = await tx.select({ by: reviewNotes.visitorId }).from(reviewNotes).where(and(eq(reviewNotes.reviewId, link.id), eq(reviewNotes.id, id))).limit(1);
    if (there?.by === visitor.id) return;
    if (there) throw new V2Error(400, 'bad_request');
    const video = await videoHere(tx, link, videoId);
    if (frame !== null && frame >= video.frames) throw new V2Error(400, 'bad_request');
    await room(tx, link, weight(said) + JSON.stringify(drawn).length);
    await tx.insert(reviewNotes).values({ reviewId: link.id, id, videoId, visitorId: visitor.id, frame, text: said, ink: drawn });
    await stir(tx, link.id);
  });
  return noteAt(data.db, here, id);
}
/** Changed, it is open again, and no longer what a video answered. */
export async function edit(data: Data, env: CloudflareBindings, here: Here, noteId: string, text: string): Promise<PageNote> {
  const said = words(text);
  await writing(data, env, here, async (tx) => {
    const [note] = await tx.select().from(reviewNotes).where(own(here, noteId)).limit(1);
    if (!note) throw noNote();
    await videoHere(tx, here.link, note.videoId);
    if (note.text === said) return;
    if (weight(said) > weight(note.text)) await fits(tx, here.link, weight(said) - weight(note.text));
    await tx.update(reviewNotes).set({ text: said, editedAt: new Date(), state: 'open', seenBy: null, seenAt: null, seenCommit: null }).where(own(here, noteId));
    await tx.delete(reviewDone).where(and(eq(reviewDone.reviewId, here.link.id), eq(reviewDone.noteId, noteId)));
    await stir(tx, here.link.id);
  });
  return noteAt(data.db, here, noteId);
}
export async function unwrite(data: Data, env: CloudflareBindings, here: Here, noteId: string): Promise<void> {
  await writing(data, env, here, async (tx) => {
    if (!(await tx.delete(reviewNotes).where(own(here, noteId)).returning({ id: reviewNotes.id })).length) throw gone();
    await dropUnused(tx, here.link.id);
  });
}
export async function reply(data: Data, env: CloudflareBindings, here: Here, noteId: string, { id, text }: Asked<'Reply'>): Promise<PageNote> {
  const { link, visitor } = here, said = words(text);
  await writing(data, env, here, async (tx) => {
    const [there] = await tx.select().from(reviewReplies).where(and(eq(reviewReplies.reviewId, link.id), eq(reviewReplies.id, id))).limit(1);
    if (there?.visitorId === visitor.id && there.noteId === noteId) return;
    if (there) throw new V2Error(400, 'bad_request');
    const [note] = await tx.select({ videoId: reviewNotes.videoId }).from(reviewNotes).where(and(eq(reviewNotes.reviewId, link.id), eq(reviewNotes.id, noteId))).limit(1);
    if (!note) throw noNote();
    await videoHere(tx, link, note.videoId);
    await room(tx, link, weight(said));
    await tx.insert(reviewReplies).values({ reviewId: link.id, id, noteId, visitorId: visitor.id, text: said });
    await stir(tx, link.id);
  });
  return noteAt(data.db, here, noteId);
}
export async function unreply(data: Data, env: CloudflareBindings, here: Here, noteId: string, replyId: string): Promise<PageNote> {
  await writing(data, env, here, async (tx) => {
    if (!(await tx.delete(reviewReplies).where(and(eq(reviewReplies.reviewId, here.link.id), eq(reviewReplies.noteId, noteId), eq(reviewReplies.id, replyId), eq(reviewReplies.visitorId, here.visitor.id))).returning({ id: reviewReplies.id })).length) throw gone();
  });
  return noteAt(data.db, here, noteId);
}
export async function answer(data: Data, env: CloudflareBindings, here: Here, { videoId, answer }: Asked<'Answer'>): Promise<Page> {
  const { link, visitor } = here, its = and(eq(reviewAnswers.reviewId, link.id), eq(reviewAnswers.videoId, videoId), eq(reviewAnswers.visitorId, visitor.id));
  await writing(data, env, here, async (tx) => {
    await videoHere(tx, link, videoId);
    if (answer === null) { await tx.delete(reviewAnswers).where(its); return; }
    const [before] = await tx.select({ answer: reviewAnswers.answer }).from(reviewAnswers).where(its).limit(1);
    if (before?.answer === answer) return;
    await tx.insert(reviewAnswers).values({ reviewId: link.id, videoId, visitorId: visitor.id, answer }).onConflictDoUpdate({ target: [reviewAnswers.reviewId, reviewAnswers.videoId, reviewAnswers.visitorId], set: { answer, at: new Date() } });
    await endRound(tx, sql`r.id = ${link.id}::uuid`, { videoId, answer });
  });
  return page(data.db, here);
}
/** Only that it was, once. */
export async function played(db: Db, link: OpenLink, videoId: string): Promise<void> {
  if (rowsOf(await db.execute(sql`update review_videos set played = true where review_id = ${link.id}::uuid and id = ${videoId}::uuid and state = 'ready' and not played returning 1`)).length) changed({ review: link.id });
}
export async function report(db: Db, link: OpenLink, reason: string): Promise<void> {
  const [at] = await db.select({ workspaceId: reviews.workspaceId }).from(reviews).where(eq(reviews.id, link.id)).limit(1);
  if (at) await db.insert(reviewReports).values({ workspaceId: at.workspaceId, reviewId: link.id, title: link.title, reason: words(reason) });
}
