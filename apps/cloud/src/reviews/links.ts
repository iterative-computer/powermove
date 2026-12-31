/* Review links as the app sees them: made, sent to, changed and read by the people of a project (wire/reviews.ts). Who may is
   decided in access.ts. */
import { and, eq, inArray, isNull, ne, sql } from 'drizzle-orm';
import type { z } from 'zod';
import { sha256Hex } from '@powermove/registry/git';
import { REVIEW_LIMITS, type Review, type ReviewNote, ReviewRow, type Reviews, type ReviewVideo, type Visitor } from '@powermove/registry/wire';
import { memberOf, projectAccess, requireLinks, reviewAccess, reviewReaders, sendsTo, type Caller, type ReviewAccess } from '../access';
import { base64url } from '../base64url';
import { canLink, workspacePlan } from '../billing/workspace-plan';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { reviewAnswers, reviewDone, reviewFiles, reviewNotes, reviewReplies, reviews, reviewVideos, reviewVisitors, uploads } from '../db/schema';
import { dropUpload } from '../media/uploads';
import { peopleById } from '../people';
import { lock, seal, unlock, unseal } from '../sealed';
import { admit } from '../storage';
import { V2Error } from '../v2-error';
import { dropUnused, endReviews, linksChanged } from './files';
import { isAs, lookAt } from './mp4';
import { passwordHash } from './password';

type Link = typeof reviews.$inferSelect;
type Asked<K extends keyof typeof Reviews> = z.output<(typeof Reviews)[K]['Req']>['body'];
const LOCK = 'review-link';
const limit = (what: 'links' | 'videos', count: number) => { if (count >= REVIEW_LIMITS[what]) throw new V2Error(409, 'limit_reached', undefined, what); };

export const visitorOf = (row: typeof reviewVisitors.$inferSelect): Visitor => ({ id: row.id, name: row.name, face: row.face, colour: row.colour });
const someone = (people: Awaited<ReturnType<typeof peopleById>>, id: string | null) => { const one = id === null ? undefined : people.get(id); return one ? { id: one.id, name: one.name, avatar: one.avatar } : null; };

function stateOf(link: Pick<Link, 'suspendedAt' | 'offAt' | 'endsAt'>, linked: boolean): Review['state'] {
  return link.suspendedAt ? 'suspended' : link.offAt ? 'off' : link.endsAt && link.endsAt <= new Date() ? 'ended' : linked ? 'on' : 'lapsed';
}
/** A video's bytes are gone when someone removed them, or a lapse took them. */
export const videoState = (video: { state: ReviewVideo['state']; file: { takenAt: Date | null } | null }): ReviewVideo['state'] => video.state === 'ready' && (!video.file || video.file.takenAt) ? 'removed' : video.state;

async function dtos(db: Db, env: CloudflareBindings, links: (Link & { may: Review['may'] })[]): Promise<Review[]> {
  if (!links.length) return [];
  const ids = links.map(({ id }) => id);
  const [videos, answers, done, notes, plans] = await Promise.all([
    db.select({ video: reviewVideos, file: reviewFiles }).from(reviewVideos).leftJoin(reviewFiles, eq(reviewFiles.id, reviewVideos.fileId)).where(inArray(reviewVideos.reviewId, ids)).orderBy(sql`${reviewVideos.number} desc`),
    db.select({ answer: reviewAnswers, by: reviewVisitors }).from(reviewAnswers).innerJoin(reviewVisitors, eq(reviewVisitors.id, reviewAnswers.visitorId)).where(inArray(reviewAnswers.reviewId, ids)).orderBy(reviewAnswers.at),
    db.select().from(reviewDone).where(inArray(reviewDone.reviewId, ids)),
    db.select({ reviewId: reviewNotes.reviewId, all: sql<number>`count(*)::int`, open: sql<number>`(count(*) filter (where ${reviewNotes.state} = 'open'))::int` }).from(reviewNotes)
      .innerJoin(reviewVideos, and(eq(reviewVideos.reviewId, reviewNotes.reviewId), eq(reviewVideos.id, reviewNotes.videoId), ne(reviewVideos.state, 'withdrawn'))).where(inArray(reviewNotes.reviewId, ids)).groupBy(reviewNotes.reviewId),
    Promise.all([...new Set(links.map((link) => link.workspaceId))].map(async (id) => [id, canLink(await workspacePlan(db, id))] as const)),
  ]);
  const people = await peopleById(db, [...links.map(({ by }) => by), ...videos.map(({ video }) => video.by)], false), linked = new Map(plans);
  return Promise.all(links.map(async (link): Promise<Review> => {
    const secret = link.may === 'send' ? await unlock(env, LOCK, link.secretLocked) : null, count = notes.find(({ reviewId }) => reviewId === link.id);
    return {
      id: link.id, workspaceId: link.workspaceId, documentId: link.documentId, projectId: link.projectId, comp: link.comp, client: link.client, title: link.title, state: stateOf(link, linked.get(link.workspaceId)!),
      url: secret && `${env.REVIEW_ORIGIN}/${secret}`, password: link.password !== null, endsAt: link.endsAt?.toISOString() ?? null, download: link.download, comments: link.comments, by: someone(people, link.by), createdAt: link.createdAt.toISOString(), may: link.may,
      videos: videos.filter(({ video }) => video.reviewId === link.id).map(({ video, file }) => {
        const at = (one: { reviewId: string; videoId: string }) => one.reviewId === link.id && one.videoId === video.id;
        return {
          id: video.id, number: video.number, state: videoState({ state: video.state, file }), commit: video.commit, comp: video.comp, range: { start: video.start, end: video.end },
          width: video.width, height: video.height, frameRate: { num: video.rateNum, den: video.rateDen }, frames: video.frames, audio: video.audio, by: someone(people, video.by), at: video.at.toISOString(), readyAt: video.readyAt?.toISOString() ?? null,
          video: file && !file.takenAt ? { sha256: file.sha256!, size: file.size } : null, strip: video.strip, played: video.played,
          answers: answers.filter(({ answer }) => at(answer)).map(({ answer, by }) => ({ by: visitorOf(by), answer: answer.answer, at: answer.at.toISOString() })), done: done.filter(at).map(({ noteId }) => noteId),
        };
      }),
      notes: { open: count?.open ?? 0, all: count?.all ?? 0 },
    };
  }));
}
export async function reviewDto(db: Db, env: CloudflareBindings, { reviewId, may }: Pick<ReviewAccess, 'reviewId' | 'may'>): Promise<Review> {
  const [link] = await db.select().from(reviews).where(and(eq(reviews.id, reviewId), isNull(reviews.endedAt))).limit(1);
  if (!link) throw new V2Error(404, 'not_found');
  return (await dtos(db, env, [{ ...link, may }]))[0]!;
}
/** What the caller may do at each link they read, of those `where` says (`reviews r`). */
async function readable(db: Db, caller: Caller, where: ReturnType<typeof sql>): Promise<Map<string, Review['may']>> {
  return new Map(rowsOf<{ id: string; may: Review['may'] }>(await db.execute(sql`select r.id, who.may from reviews r cross join lateral ${reviewReaders} who where r.ended_at is null and who.user_id = ${caller.userId} and ${where}`)).map(({ id, may }) => [id, may]));
}
export async function ofProject(db: Db, env: CloudflareBindings, caller: Caller, documentId: string): Promise<Review[]> {
  const mine = await readable(db, caller, sql`r.document_id = ${documentId}`);
  if (!mine.size) return [];
  const links = await db.select().from(reviews).where(inArray(reviews.id, [...mine.keys()])).orderBy(sql`${reviews.createdAt} desc`, reviews.id);
  return dtos(db, env, links.map((link) => ({ ...link, may: mine.get(link.id)! })));
}
export async function ofWorkspace(db: Db, caller: Caller, asked: string): Promise<z.output<typeof ReviewRow>[]> {
  const { workspaceId, role } = await memberOf(db, caller, asked), mine = await readable(db, caller, sql`r.workspace_id = ${workspaceId}::uuid`), linked = canLink(await workspacePlan(db, workspaceId));
  type Row = { id: string; client: string; title: string; by: string | null; projectName: string | null; createdAt: string; sentAt: string | null; suspendedAt: string | null; offAt: string | null; endsAt: string | null; videos: number; bytes: string };
  const found = rowsOf<Row>(await db.execute(sql`select r.id, r.client, r.title, r.by, p.name as "projectName", r.created_at as "createdAt", r.suspended_at as "suspendedAt", r.off_at as "offAt", r.ends_at as "endsAt",
      (select max(v.at) from review_videos v where v.review_id = r.id and v.state <> 'withdrawn') as "sentAt", (select count(*)::int from review_videos v where v.review_id = r.id and v.state <> 'withdrawn') as videos,
      (select coalesce(sum(f.size), 0) from review_files f where f.review_id = r.id) as bytes
    from reviews r left join projects p on p.id = r.project_id where r.workspace_id = ${workspaceId}::uuid and r.ended_at is null and p.deleted_at is null order by r.created_at desc, r.id`));
  const people = await peopleById(db, found.map(({ by }) => by), false), date = (text: string | null) => text === null ? null : new Date(text);
  return found.filter(({ id }) => role === 'owner' || mine.has(id)).map((row) => ({
    id: row.id, client: row.client, title: row.title, projectName: row.projectName, by: someone(people, row.by), createdAt: date(row.createdAt)!.toISOString(), sentAt: date(row.sentAt)?.toISOString() ?? null,
    state: stateOf({ suspendedAt: date(row.suspendedAt), offAt: date(row.offAt), endsAt: date(row.endsAt) }, linked), videos: row.videos, bytes: Number(row.bytes), mine: row.by === caller.userId,
  }));
}

export async function make(data: Data, env: CloudflareBindings, caller: Caller, asked: string, { password, endsAt, projectId, ...link }: Asked<'Make'>): Promise<Review> {
  const secret = base64url(crypto.getRandomValues(new Uint8Array(17))).slice(0, 22), secretHash = await sha256Hex(new TextEncoder().encode(secret));
  const secrets = { secretHash, secretLocked: await lock(env, LOCK, secret), password: password && await passwordHash(password) };
  const access = await data.tx(async (tx) => {
    const { workspaceId } = projectId === null ? await memberOf(tx, caller, asked, { hold: 'change' }) : await projectAccess(tx, caller, projectId, { hold: true });
    if (projectId !== null) { const { as } = await projectAccess(tx, caller, projectId); if (as === 'guest') throw new V2Error(403, 'members_only'); if (workspaceId !== asked) throw new V2Error(409, 'changed'); }
    const [there] = await tx.select().from(reviews).where(eq(reviews.id, link.id)).limit(1);
    // Asked again after a lost answer. Whose else it is isn't said.
    if (there && (there.by !== caller.userId || there.workspaceId !== workspaceId || there.endedAt)) throw new V2Error(409, 'review_exists');
    if (there) return { reviewId: there.id, may: 'send' as const };
    await requireLinks(tx, workspaceId);
    limit('links', await tx.$count(reviews, and(eq(reviews.workspaceId, workspaceId), isNull(reviews.endedAt))));
    const [made] = await tx.insert(reviews).values({ ...link, ...secrets, workspaceId, projectId, endsAt: endsAt === null ? null : new Date(endsAt), by: caller.userId }).onConflictDoNothing().returning({ id: reviews.id });
    if (!made) throw new V2Error(409, 'try_again');
    await linksChanged(tx, sql`r.id = ${made.id}::uuid`);
    return { reviewId: made.id, may: 'send' as const };
  });
  return reviewDto(data.db, env, access);
}

/** Runs a change of a link in one transaction, with everyone who watches or reads it told after. */
export async function changing<T>(data: Data, caller: Caller, reviewId: string, act: (tx: Db, access: ReviewAccess) => Promise<T>): Promise<T> {
  return data.tx(async (tx) => {
    const access = await sendsTo(tx, caller, reviewId, { hold: true }), done = await act(tx, access);
    await linksChanged(tx, sql`r.id = ${reviewId}::uuid`);
    return done;
  });
}
export async function change(data: Data, caller: Caller, reviewId: string, { password, endsAt, on, ...asked }: Asked<'Change'>): Promise<void> {
  const hash = password && await passwordHash(password);
  await changing(data, caller, reviewId, (tx) => tx.update(reviews).set({ ...asked, id: reviewId, ...password !== undefined && { password: hash }, ...endsAt !== undefined && { endsAt: endsAt === null ? null : new Date(endsAt) }, ...on !== undefined && { offAt: on ? null : sql`coalesce(${reviews.offAt}, now())` } }).where(eq(reviews.id, reviewId)));
}
/** Ends it for whoever sends to it, and for any owner of its workspace, who needn't be able to read it. */
export async function end(data: Data, caller: Caller, reviewId: string): Promise<void> {
  const [at] = await data.db.select({ workspaceId: reviews.workspaceId }).from(reviews).where(and(eq(reviews.id, reviewId), isNull(reviews.endedAt))).limit(1);
  if (!at) throw new V2Error(404, 'not_found');
  await data.tx(async (tx) => {
    const { role } = await memberOf(tx, caller, at.workspaceId, { hold: true }).catch((error: unknown) => { if (error instanceof V2Error && error.status === 404) return { role: 'member' as const }; throw error; });
    if (role !== 'owner') await sendsTo(tx, caller, reviewId, { hold: true });
    const [link] = await tx.select({ suspended: reviews.suspendedAt, workspaceId: reviews.workspaceId }).from(reviews).where(eq(reviews.id, reviewId)).for('update');
    // It stays whole for whoever looks into it.
    if (link?.suspended) throw new V2Error(403, 'suspended');
    if (link?.workspaceId !== at.workspaceId) throw new V2Error(409, 'changed');
    await endReviews(tx, sql`r.id = ${reviewId}::uuid`);
  });
}

const theVideo = async (tx: Db, reviewId: string, videoId: string) => {
  const [video] = await tx.select().from(reviewVideos).where(and(eq(reviewVideos.reviewId, reviewId), eq(reviewVideos.id, videoId))).limit(1);
  if (!video) throw new V2Error(404, 'not_found');
  return video;
};
const setVideo = (tx: Db, reviewId: string, videoId: string, set: Partial<typeof reviewVideos.$inferInsert>) => tx.update(reviewVideos).set(set).where(and(eq(reviewVideos.reviewId, reviewId), eq(reviewVideos.id, videoId)));

export async function send(data: Data, caller: Caller, reviewId: string, { frameRate, range, done, ...video }: Asked<'Send'>): Promise<void> {
  if (video.frames * frameRate.den / frameRate.num > REVIEW_LIMITS.seconds) throw new V2Error(413, 'too_large');
  await changing(data, caller, reviewId, async (tx, { workspaceId }) => {
    const [there] = await tx.select({ id: reviewVideos.id }).from(reviewVideos).where(and(eq(reviewVideos.reviewId, reviewId), eq(reviewVideos.id, video.id))).limit(1);
    if (there) return;
    await requireLinks(tx, workspaceId);
    const [{ last, live }] = await tx.select({ last: sql<number>`coalesce(max(${reviewVideos.number}), 0)::int`, live: sql<number>`(count(*) filter (where ${reviewVideos.state} <> 'withdrawn'))::int` }).from(reviewVideos).where(eq(reviewVideos.reviewId, reviewId)) as [{ last: number; live: number }];
    limit('videos', live);
    await tx.insert(reviewVideos).values({ ...video, reviewId, number: last + 1, start: range.start, end: range.end, rateNum: frameRate.num, rateDen: frameRate.den, by: caller.userId });
    const notes = [...new Set(done)];
    if (!notes.length) return;
    const found = await tx.select({ id: reviewNotes.id }).from(reviewNotes).where(and(eq(reviewNotes.reviewId, reviewId), sql`${reviewNotes.id}::text in ${list(notes)}`, eq(reviewNotes.state, 'done')));
    if (found.length !== notes.length) throw new V2Error(409, 'not_done');
    await tx.insert(reviewDone).values(notes.map((noteId) => ({ reviewId, videoId: video.id, noteId })));
  });
}

const isJpeg = (bytes: Uint8Array) => bytes.length > 4 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff && bytes.at(-2) === 0xff && bytes.at(-1) === 0xd9;
/** Keeps a picture for a link: its bytes first, under a key of its own, then `use` in the transaction that names it. */
async function picture(data: Data, bucket: R2Bucket, caller: Caller, reviewId: string, kind: 'poster' | 'strip' | 'still', jpeg: Uint8Array, use: (tx: Db, fileId: string) => Promise<boolean>): Promise<void> {
  if (!isJpeg(jpeg)) throw new V2Error(400, 'bad_request');
  const access = await sendsTo(data.db, caller, reviewId), id = crypto.randomUUID(), key = `review/${id}`;
  // The row first: whatever happens to this request, the scheduled run finds the bytes.
  await data.db.insert(reviewFiles).values({ id, reviewId: null, kind, key, size: jpeg.length, by: caller.userId });
  await bucket.put(key, jpeg);
  await changing(data, caller, reviewId, async (tx) => {
    await admit(tx, access, caller.userId, { bytes: jpeg.length, back: 0 });
    if (!rowsOf(await tx.execute(sql`update review_files set review_id = ${reviewId}::uuid where id = ${id}::uuid returning 1`)).length) throw new V2Error(409, 'try_again');
    if (await use(tx, id)) return;
    await dropUnused(tx, reviewId);
  });
}
export const videoPicture = (data: Data, bucket: R2Bucket, caller: Caller, reviewId: string, videoId: string, which: 'poster' | 'strip', jpeg: Uint8Array) => picture(data, bucket, caller, reviewId, which, jpeg, async (tx, fileId) => {
  const video = await theVideo(tx, reviewId, videoId), before = which === 'poster' ? video.posterId : video.stripId;
  if (video.state !== 'making') throw new V2Error(409, 'not_making');
  await requireLinks(tx, (await tx.select({ id: reviews.workspaceId }).from(reviews).where(eq(reviews.id, reviewId)))[0]!.id);
  await setVideo(tx, reviewId, videoId, which === 'poster' ? { posterId: fileId } : { stripId: fileId });
  return before === null;
});
/** The first one stays: what a note was written on doesn't change. */
export const notePicture = (data: Data, bucket: R2Bucket, caller: Caller, reviewId: string, noteId: string, jpeg: Uint8Array) => picture(data, bucket, caller, reviewId, 'still', jpeg, async (tx, fileId) => {
  const [note] = await tx.select({ stillId: reviewNotes.stillId }).from(reviewNotes).where(and(eq(reviewNotes.reviewId, reviewId), eq(reviewNotes.id, noteId))).limit(1);
  if (!note) throw new V2Error(404, 'not_found');
  if (note.stillId !== null) return false;
  await tx.update(reviewNotes).set({ stillId: fileId }).where(and(eq(reviewNotes.reviewId, reviewId), eq(reviewNotes.id, noteId)));
  return true;
});

export async function ready(data: Data, bucket: R2Bucket, caller: Caller, reviewId: string, videoId: string, { sha256, strip }: Asked<'Ready'>): Promise<void> {
  await sendsTo(data.db, caller, reviewId);
  const video = await theVideo(data.db, reviewId, videoId);
  const [file] = await data.db.select().from(reviewFiles).where(and(eq(reviewFiles.reviewId, reviewId), eq(reviewFiles.kind, 'video'), eq(reviewFiles.sha256, sha256), isNull(reviewFiles.takenAt))).limit(1);
  if (video.state === 'ready' && (video.fileId === null || video.fileId === file?.id)) return;
  if (video.state !== 'making') throw new V2Error(409, 'not_making');
  if (!file || !video.posterId || strip && !video.stripId) throw new V2Error(409, 'not_there');
  if (strip && (strip.count > Math.ceil(video.frames / strip.every) || strip.count * strip.width * strip.height > 100_000_000)) throw new V2Error(400, 'bad_request');
  const look = await lookAt(async (offset, length) => { const part = await bucket.get(file.key, { range: { offset, length } }); if (!part) throw new V2Error(409, 'try_again'); return new Uint8Array(await part.arrayBuffer()); }, file.size);
  if (!look || !isAs(look, video)) throw new V2Error(422, 'bad_video');
  await changing(data, caller, reviewId, async (tx, { workspaceId }) => {
    const now = await theVideo(tx, reviewId, videoId);
    if (now.state === 'ready') return;
    // Withdrawn while the server looked at it.
    if (now.state !== 'making') throw new V2Error(409, 'not_making');
    await requireLinks(tx, workspaceId);
    if (!rowsOf(await tx.execute(sql`update review_files set leased_until = null where id = ${file.id}::uuid and review_id = ${reviewId}::uuid returning 1`)).length) throw new V2Error(409, 'not_there');
    await setVideo(tx, reviewId, videoId, { state: 'ready', readyAt: new Date(), fileId: file.id, strip, ...!strip && { stripId: null } });
    await dropUnused(tx, reviewId);
  });
}

/** Takes a video back, or stops it on its way. */
export async function withdraw(data: Data, env: CloudflareBindings, caller: Caller, reviewId: string, videoId: string): Promise<void> {
  const stopped = await changing(data, caller, reviewId, async (tx) => {
    const video = await theVideo(tx, reviewId, videoId);
    if (video.state === 'withdrawn') return [];
    await setVideo(tx, reviewId, videoId, { state: 'withdrawn', fileId: null, posterId: null, stripId: null, strip: null });
    await tx.execute(sql`update review_notes set still_id = null where review_id = ${reviewId}::uuid and video_id = ${videoId}::uuid`);
    if (video.state !== 'making' || await tx.$count(reviewVideos, and(eq(reviewVideos.reviewId, reviewId), eq(reviewVideos.state, 'making')))) { await dropUnused(tx, reviewId); return []; }
    // Nothing else is on its way here: neither what is still coming up nor what is up and waits is anyone's.
    await tx.update(reviewFiles).set({ leasedUntil: null }).where(eq(reviewFiles.reviewId, reviewId));
    await dropUnused(tx, reviewId);
    return tx.select().from(uploads).where(eq(uploads.reviewId, reviewId));
  });
  for (const upload of stopped) await dropUpload(data, env, upload);
}
export async function remove(data: Data, caller: Caller, reviewId: string, videoId: string): Promise<void> {
  await changing(data, caller, reviewId, async (tx) => {
    const video = await theVideo(tx, reviewId, videoId);
    if (video.state === 'removed') return;
    if (video.state !== 'ready') throw new V2Error(409, 'not_ready');
    await setVideo(tx, reviewId, videoId, { state: 'removed', fileId: null, stripId: null, strip: null });
    await dropUnused(tx, reviewId);
  });
}

const FILE_MS = 60 * 60_000;
interface FileLink { review: string; video: string; user: string; expires: number }
export async function fileLink(db: Db, env: CloudflareBindings, caller: Caller, reviewId: string, videoId: string): Promise<{ url: string; expiresAt: string }> {
  await reviewAccess(db, caller, reviewId);
  if (!await fileAt(db, reviewId, videoId)) throw new V2Error(404, 'not_found');
  const expires = Date.now() + FILE_MS;
  return { url: `/v2/reviews/file/${await seal(env, 'review-file', { review: reviewId, video: videoId, user: caller.userId, expires } satisfies FileLink)}`, expiresAt: new Date(expires).toISOString() };
}
async function fileAt(db: Db, reviewId: string, videoId: string): Promise<{ id: string; key: string; size: number } | null> {
  const [file] = await db.select({ id: reviewFiles.id, key: reviewFiles.key, size: reviewFiles.size }).from(reviewVideos).innerJoin(reviewFiles, eq(reviewFiles.id, reviewVideos.fileId))
    .where(and(eq(reviewVideos.reviewId, reviewId), eq(reviewVideos.id, videoId), eq(reviewVideos.state, 'ready'), isNull(reviewFiles.takenAt))).limit(1);
  return file ?? null;
}
/** The file such a link names, while whoever it was made for still reads the review link. */
export async function linkedFile(db: Db, env: CloudflareBindings, token: string) {
  const link = await unseal(env, 'review-file', token) as FileLink | null;
  if (!link || link.expires < Date.now()) return null;
  await reviewAccess(db, { kind: 'person', userId: link.user }, link.review);
  return fileAt(db, link.review, link.video);
}

export async function notesOf(db: Db, reviewId: string, only?: string): Promise<ReviewNote[]> {
  const [notes, replies] = await Promise.all([
    db.select({ note: reviewNotes, by: reviewVisitors }).from(reviewNotes).innerJoin(reviewVisitors, eq(reviewVisitors.id, reviewNotes.visitorId))
      .innerJoin(reviewVideos, and(eq(reviewVideos.reviewId, reviewNotes.reviewId), eq(reviewVideos.id, reviewNotes.videoId), ne(reviewVideos.state, 'withdrawn')))
      .where(and(eq(reviewNotes.reviewId, reviewId), only ? eq(reviewNotes.id, only) : undefined)).orderBy(reviewNotes.at, reviewNotes.id),
    repliesOf(db, reviewId, only),
  ]);
  const people = await peopleById(db, notes.map(({ note }) => note.seenBy), false);
  return notes.map(({ note, by }) => ({
    id: note.id, videoId: note.videoId, by: visitorOf(by), frame: note.frame, text: note.text, ink: note.ink, at: note.at.toISOString(), editedAt: note.editedAt?.toISOString() ?? null, replies: (replies.get(note.id) ?? []).map(({ visitorId: _, ...reply }) => reply),
    state: note.state, seenTo: note.seenAt && { by: someone(people, note.seenBy), at: note.seenAt.toISOString(), commit: note.seenCommit }, still: note.stillId !== null,
  }));
}
export async function repliesOf(db: Db, reviewId: string, only?: string) {
  const found = new Map<string, { id: string; by: Visitor; text: string; at: string; visitorId: string }[]>();
  for (const { reply, by } of await db.select({ reply: reviewReplies, by: reviewVisitors }).from(reviewReplies).innerJoin(reviewVisitors, eq(reviewVisitors.id, reviewReplies.visitorId)).where(and(eq(reviewReplies.reviewId, reviewId), only ? eq(reviewReplies.noteId, only) : undefined)).orderBy(reviewReplies.at, reviewReplies.id))
    found.set(reply.noteId, [...found.get(reply.noteId) ?? [], { id: reply.id, by: visitorOf(by), text: reply.text, at: reply.at.toISOString(), visitorId: by.id }]);
  return found;
}
export async function see(data: Data, caller: Caller, reviewId: string, noteId: string, { state, commit }: Asked<'See'>): Promise<ReviewNote> {
  await changing(data, caller, reviewId, async (tx) => {
    const seen = state === 'open' ? { seenBy: null, seenAt: null, seenCommit: null } : { seenBy: caller.userId, seenAt: new Date(), seenCommit: commit };
    if (!(await tx.update(reviewNotes).set({ state, ...seen }).where(and(eq(reviewNotes.reviewId, reviewId), eq(reviewNotes.id, noteId))).returning({ id: reviewNotes.id })).length) throw new V2Error(404, 'not_found');
  });
  const [note] = await notesOf(data.db, reviewId, noteId);
  if (!note) throw new V2Error(404, 'not_found');
  return note;
}
export async function deleteNote(data: Data, caller: Caller, reviewId: string, noteId: string): Promise<void> {
  await changing(data, caller, reviewId, async (tx) => {
    if (!(await tx.delete(reviewNotes).where(and(eq(reviewNotes.reviewId, reviewId), eq(reviewNotes.id, noteId))).returning({ id: reviewNotes.id })).length) throw new V2Error(404, 'not_found');
    await dropUnused(tx, reviewId);
  });
}
export async function stillOf(db: Db, bucket: R2Bucket, caller: Caller, reviewId: string, noteId: string): Promise<R2ObjectBody> {
  await reviewAccess(db, caller, reviewId);
  const [file] = await db.select({ key: reviewFiles.key }).from(reviewNotes).innerJoin(reviewFiles, eq(reviewFiles.id, reviewNotes.stillId)).where(and(eq(reviewNotes.reviewId, reviewId), eq(reviewNotes.id, noteId))).limit(1), still = file && await bucket.get(file.key);
  if (!still) throw new V2Error(404, 'not_found');
  return still;
}
