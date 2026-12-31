/* Large files, in parts that can stop and go on (R2 multipart). When every part is there the server reads the file back
   and hashes it a stretch at a time, across requests, before anything may name it. */
import { and, asc, eq, isNull, sql } from 'drizzle-orm';
import { Sha256 } from '@powermove/registry/sha256';
import { SYNC_LIMITS } from '@powermove/registry/wire';
import { atProject, type Place } from '../access';
import { keepUpload, missingFrom, newKey, stillTakes } from '../cloud/files';
import type { Data, Db } from '../db/client';
import { rowsOf } from '../db/list';
import { cloudFiles, mediaBlobs, reviewFiles, uploadParts, uploads } from '../db/schema';
import { chunksOf, missingObjects, readLarge, storeObjects } from '../objects/ingest';
import { admit } from '../storage';
import { syncError, V2Error } from '../v2-error';
import { reviewLease } from '../reviews/files';
import { refuseBytes } from '../sync/proxies';
import { giveMedia, missingMedia } from './store';

/** Where the parts go (`MEDIA`; a review link's video to `REVIEWS`), and where a large git object ends up. */
export type Buckets = Pick<CloudflareBindings, 'MEDIA' | 'OBJECTS' | 'REVIEWS'>;
const bucketFor = ({ MEDIA, REVIEWS }: Pick<Buckets, 'MEDIA' | 'REVIEWS'>, { kind }: Pick<Upload, 'kind'>) => kind === 'review' ? REVIEWS : MEDIA;
export type Upload = typeof uploads.$inferSelect;
/** The smallest part, doubled until a file fits in the 10,000 R2 takes. */
const PART_BYTES = 16 * 1024 * 1024;
/** What one request hashes: a few seconds of work, and a multiple of 64 for the hash to go on from. */
const STRETCH_BYTES = 512 * 1024 * 1024;
/** Days an upload that stopped may be taken up again. R2 gives up on its parts after seven. */
const UPLOAD_DAYS = 3;
const ends = () => new Date(Date.now() + UPLOAD_DAYS * 86_400_000);

export function partBytesFor(size: number): number {
  let bytes = PART_BYTES;
  while (Math.ceil(size / bytes) > 10_000) bytes *= 2;
  return bytes;
}
const partCount = (upload: Pick<Upload, 'size' | 'partBytes'>) => Math.ceil(upload.size / upload.partBytes);
const partLength = (upload: Upload, part: number) => part < partCount(upload) ? upload.partBytes : upload.size - upload.partBytes * (partCount(upload) - 1);

const mine = ({ projectId, workspaceId, reviewId, render }: Place, userId: string) => and(reviewId ? eq(uploads.reviewId, reviewId) : isNull(uploads.reviewId), eq(uploads.workspaceId, workspaceId), projectId === null ? isNull(uploads.projectId) : eq(uploads.projectId, projectId), eq(uploads.userId, userId),
  render ? and(eq(uploads.renderId, render.id), sql`${uploads.attempt} is not distinct from ${render.attempt}::int`) : isNull(uploads.renderId));
/** Kept for longer by whatever goes on with it, unless it was given up meanwhile: what ended it isn't undone. */
const goesOn = (id: string) => and(eq(uploads.id, id), sql`${uploads.expiresAt} > now()`);
/** The caller's own upload, or a 404: nobody continues someone else's. */
async function uploadOf(db: Db, access: Place, userId: string, id: string): Promise<Upload> {
  const [row] = await db.select().from(uploads).where(and(mine(access, userId), eq(uploads.id, id), sql`${uploads.expiresAt} > now()`)).limit(1);
  if (!row) throw new V2Error(404, 'not_found');
  return row;
}

/** Whether a link has this video already, which then waits for `Ready` for longer. Only its own: that someone's project has
    the same file says nothing here. */
async function atReview(db: Db, reviewId: string, sha256: string): Promise<boolean> {
  return rowsOf(await db.execute(sql`update review_files set leased_until = case when leased_until is null then null else ${reviewLease} end where review_id = ${reviewId}::uuid and kind = 'video' and sha256 = ${sha256} and taken_at is null returning 1`)).length > 0;
}

export async function startUpload(data: Data, buckets: Buckets, access: Place, userId: string, asked: { kind: Upload['kind']; sha: string; size: number }) {
  // A link takes videos for it, and nothing else does.
  if ((asked.kind === 'review') !== (access.reviewId !== undefined)) throw new V2Error(400, 'bad_request');
  const bucket = bucketFor(buckets, asked);
  if (asked.kind === 'object' && asked.size > SYNC_LIMITS.largeObjectBytes + 1024 * 1024) throw new V2Error(413, 'too_large');
  if (asked.kind === 'media') await refuseBytes(data.db, atProject(access).projectId, access.workspaceId, [asked.sha], undefined, access.as === 'guest');
  const { render } = access, missing = render ? render.attempt === null ? await missingFrom(data.db, render.id, [asked.sha]) : [asked.sha] : access.reviewId ? await atReview(data.db, access.reviewId, asked.sha) ? [] : [asked.sha] : asked.kind === 'media' ? await missingMedia(data.db, atProject(access), [asked.sha]) : await missingObjects(data.db, access, [asked.sha]);
  if (!missing.length) return { state: 'stored' as const };
  // An attempt has one video: another takes the place of one that isn't whole.
  const video = render != null && render.attempt !== null, same = video ? mine(access, userId) : and(mine(access, userId), eq(uploads.kind, asked.kind), eq(uploads.sha, asked.sha));
  const [before] = await data.db.select().from(uploads).where(same).limit(1);
  if (before) {
    if (before.expiresAt > new Date() && before.sha === asked.sha && before.size === asked.size) return describe(data.db, before);
    await dropUpload(data, buckets, before);
  }
  // Room for a render's video was made when it was asked for.
  const letIn = async (tx: Db) => { if (!video) await admit(tx, access, userId, { bytes: asked.size, back: 0 }); };
  await data.tx(letIn);
  const key = render ? newKey() : `${asked.kind === 'review' ? 'review' : 'media'}/${crypto.randomUUID()}`, multipart = await bucket.createMultipartUpload(key);
  try {
    const made = await data.tx(async (tx) => {
      await letIn(tx);
      if (render) await stillTakes(tx, render);
      if (video && await tx.$count(cloudFiles, and(eq(cloudFiles.renderId, render.id), eq(cloudFiles.attempt, render.attempt!)))) throw new V2Error(409, 'changed');
      const [row] = await tx.insert(uploads).values({ reviewId: access.reviewId, projectId: access.projectId, workspaceId: access.workspaceId, renderId: render?.id, attempt: render?.attempt, userId, byGuest: access.as === 'guest', ...asked, partBytes: partBytesFor(asked.size), key, multipartId: multipart.uploadId, expiresAt: ends() }).onConflictDoNothing().returning();
      return row;
    });
    if (made) return await describe(data.db, made);
  } catch (error) { await multipart.abort().catch(() => undefined); throw error; }
  // Started twice at once: both go on with the first.
  await multipart.abort().catch(() => undefined);
  const [first] = await data.db.select().from(uploads).where(same).limit(1);
  if (!first || first.sha !== asked.sha || first.expiresAt <= new Date()) throw new V2Error(409, 'try_again');
  return describe(data.db, first);
}

async function describe(db: Db, upload: Upload) {
  if (upload.whole) return { state: 'checking' as const, id: upload.id, checked: upload.checked, size: upload.size };
  const parts = await db.select({ part: uploadParts.part }).from(uploadParts).where(eq(uploadParts.uploadId, upload.id)).orderBy(asc(uploadParts.part));
  return { state: 'open' as const, id: upload.id, partBytes: upload.partBytes, partCount: partCount(upload), parts: parts.map(({ part }) => part), expiresAt: upload.expiresAt.toISOString() };
}

export async function putPart(data: Data, buckets: Buckets, access: Place, userId: string, id: string, part: number, length: number, body: ReadableStream): Promise<void> {
  const upload = await uploadOf(data.db, access, userId, id);
  if (upload.whole || part > partCount(upload) || length !== partLength(upload, part)) throw new V2Error(400, 'bad_request');
  const { etag } = await bucketFor(buckets, upload).resumeMultipartUpload(upload.key, upload.multipartId).uploadPart(part, body);
  await data.db.insert(uploadParts).values({ uploadId: id, part, etag }).onConflictDoUpdate({ target: [uploadParts.uploadId, uploadParts.part], set: { etag } });
  await data.db.update(uploads).set({ expiresAt: ends() }).where(goesOn(id));
}

export async function finishUpload(data: Data, buckets: Buckets, access: Place, userId: string, id: string) {
  const upload = await uploadOf(data.db, access, userId, id), bucket = bucketFor(buckets, upload);
  if (!upload.whole) {
    const parts = await data.db.select({ partNumber: uploadParts.part, etag: uploadParts.etag }).from(uploadParts).where(eq(uploadParts.uploadId, id)).orderBy(asc(uploadParts.part));
    if (parts.length < partCount(upload)) {
      const sent = new Set(parts.map((part) => part.partNumber));
      throw syncError({ code: 'parts_missing', parts: Array.from({ length: partCount(upload) }, (_, i) => i + 1).filter((part) => !sent.has(part)) });
    }
    // Completed before, by a request that never got to say so, is complete.
    if (!await bucket.head(upload.key)) await bucket.resumeMultipartUpload(upload.key, upload.multipartId).complete(parts);
    await data.db.update(uploads).set({ whole: true, expiresAt: ends() }).where(goesOn(id));
  }
  if (upload.kind === 'object') return finishObject(data, buckets, access, userId, upload);

  const length = Math.min(STRETCH_BYTES, upload.size - upload.checked), hash = new Sha256(upload.hash ?? undefined, upload.checked);
  const stretch = await bucket.get(upload.key, { range: { offset: upload.checked, length } });
  // Gone only when another request for the same upload has just finished it.
  if (!stretch) throw new V2Error(409, 'try_again');
  let read = 0;
  for await (const chunk of chunksOf(stretch.body)) { hash.update(chunk); read += chunk.length; }
  if (read !== length) throw new V2Error(409, 'try_again');
  const checked = upload.checked + length;
  if (checked < upload.size) {
    // Two requests at once hash the same stretch; the first to finish it counts.
    await data.db.update(uploads).set({ checked, hash: hash.state(), expiresAt: ends() }).where(and(goesOn(id), eq(uploads.checked, upload.checked)));
    return { state: 'checking' as const, checked, size: upload.size };
  }
  if (hash.digest() !== upload.sha) { await dropUpload(data, buckets, upload); throw new V2Error(422, 'hash_mismatch'); }
  const finish = data.tx(async (tx) => {
    if (access.render) await stillTakes(tx, access.render);
    // Locked against `dropUpload`: once it was cancelled its bytes are gone, or about to be.
    if (!rowsOf(await tx.execute(sql`select 1 from uploads where id = ${id}::uuid for update`)).length) throw new V2Error(409, 'try_again');
    if (access.render || upload.reviewId) {
      if (access.render) await keepUpload(tx, access.render, { ...upload, userId });
      else if (!await atReview(tx, upload.reviewId!, upload.sha)) await tx.insert(reviewFiles).values({ reviewId: upload.reviewId, kind: 'video', key: upload.key, sha256: upload.sha, size: upload.size, by: userId, leasedUntil: reviewLease });
      await tx.update(uploads).set({ size: 0, expiresAt: new Date(0) }).where(eq(uploads.id, id));
      return;
    }
    // A row whose bytes never came, or are being deleted, takes this file's; one that has its bytes keeps them.
    await tx.insert(mediaBlobs).values({ sha256: upload.sha, key: upload.key, size: upload.size, ready: true })
      .onConflictDoUpdate({ target: mediaBlobs.sha256, set: { key: sql`excluded.key`, ready: true, lastSeenAt: new Date() }, setWhere: sql`not ${mediaBlobs.ready}` });
    // The bytes were let in when the upload began. They count as the file from here on, no longer as the upload.
    await giveMedia(tx, atProject(access), userId, [upload.sha]);
    await tx.update(uploads).set({ size: 0, expiresAt: new Date(0) }).where(eq(uploads.id, id));
  });
  await finish.catch(async (error: unknown) => {
    // It will never be let in, so it doesn't go on counting.
    if (error instanceof V2Error && error.code === 'proxies_only') await dropUpload(data, buckets, upload);
    throw error;
  });
  await dropUpload(data, buckets, upload);
  return { state: 'stored' as const };
}

async function finishObject(data: Data, buckets: Buckets, access: Place, userId: string, upload: Upload) {
  const { MEDIA, OBJECTS } = buckets, sent = await MEDIA.get(upload.key);
  if (!sent) throw new V2Error(409, 'try_again');
  const read = await readLarge(upload.sha, sent.body);
  if (typeof read === 'string') { await dropUpload(data, buckets, upload); throw new V2Error(read === 'too_large' ? 413 : 422, read); }
  const { rejected: [rejected] } = await storeObjects(data, OBJECTS, access, userId, [read], upload);
  if (rejected?.code === 'try_again') throw new V2Error(409, 'try_again');
  await dropUpload(data, buckets, upload);
  if (rejected) throw new V2Error(422, rejected.code);
  return { state: 'stored' as const };
}

export async function abortUpload(data: Data, buckets: Buckets, access: Place, userId: string, id: string): Promise<void> {
  await dropUpload(data, buckets, await uploadOf(data.db, access, userId, id));
}

/** Forgets an upload, and deletes its bytes unless they became a file's. Its row is locked until they are gone, so that it
    can't be finished meanwhile. One that may not have been stopped stays written down, over, for the next clean-up: a finish
    that is on its way could still make a file of it. R2 stops one itself after seven days. `when`: what must still be true of it (`uploads`) by then. */
export async function dropUpload(data: Data, buckets: Pick<Buckets, 'MEDIA' | 'REVIEWS'>, { id, kind, key, multipartId }: Pick<Upload, 'id' | 'kind' | 'key' | 'multipartId'>, when = sql`true`): Promise<void> {
  const bucket = bucketFor(buckets, { kind }), files = kind === 'review' ? reviewFiles : kind === 'render' ? cloudFiles : mediaBlobs;
  await data.tx(async (tx) => {
    const [upload] = rowsOf<{ whole: boolean; old: boolean }>(await tx.execute(sql`select whole, created_at < now() - interval '8 days' as old from uploads where id = ${id}::uuid and ${when} for update`));
    if (!upload) return;
    const [used] = await tx.select({ key: files.key }).from(files).where(eq(files.key, key)).limit(1);
    if (!used) {
      // 10024: there is no such upload any more.
      const stopped = await bucket.resumeMultipartUpload(key, multipartId).abort().then(() => true, (error: unknown) => String((error as Error)?.message).includes('10024'));
      await bucket.delete(key);
      if (!stopped && !upload.whole && !upload.old) { console.error('uploads: not stopped', id); await tx.update(uploads).set({ expiresAt: new Date(0) }).where(eq(uploads.id, id)); return; }
    }
    await tx.delete(uploads).where(eq(uploads.id, id));
  });
}
