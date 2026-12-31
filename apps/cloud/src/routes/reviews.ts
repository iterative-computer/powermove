/* Review links for the app (`Reviews` in wire/reviews.ts): under /v2/reviews, and in a workspace. */
import { Hono, type Context } from 'hono';
import type { ZodType } from 'zod';
import { REVIEW_LIMITS, Reviews, Sync } from '@powermove/registry/wire';
import { callerOf, requireLinks, reviewAccess, sendsTo } from '../access';
import { funded } from '../billing/storage';
import { readBytesLimited, readJsonLimited } from '../body';
import type { Env } from '../env';
import { abortUpload, finishUpload, putPart, startUpload } from '../media/uploads';
import { limited } from '../people';
import { ranged } from '../ranged';
import { change, deleteNote, end, fileLink, linkedFile, make, notePicture, notesOf, ofProject, ofWorkspace, ready, remove, reviewDto, see, send, stillOf, videoPicture, withdraw } from '../reviews/links';
import { V2Error } from '../v2-error';
import { syncing } from './sync';

type C = Context<Env>;
const body = async <T>(c: C, schema: { shape: { body: ZodType<T> } }): Promise<T> => schema.shape.body.parse(await readJsonLimited(c, 512 * 1024));
const params = <T>(c: C, schema: { shape: { params: ZodType<T> } }): T => { const found = schema.shape.params.safeParse(c.req.param()); if (!found.success) throw new V2Error(404, 'not_found'); return found.data; };
/** The link as it is now, for whoever has just changed it. */
const now = async (c: C, reviewId: string) => c.json(await reviewDto(c.var.data.db, c.env, { reviewId, may: 'send' }));
async function jpeg(c: C): Promise<Uint8Array> {
  if (c.req.header('content-type') !== 'image/jpeg') throw new V2Error(400, 'bad_request');
  return readBytesLimited(c, REVIEW_LIMITS.pictureBytes);
}
/** Whoever sends a file to a link. */
async function sending(c: C) {
  const { userId, kind } = await syncing(c), access = await sendsTo(c.var.data.db, { userId, kind }, c.req.param('reviewId')!);
  return { userId, access };
}

export const workspaceReviews = new Hono<Env>()
  .get('/:workspaceId/reviews', async (c) => c.json({ items: await ofWorkspace(c.var.data.db, callerOf(c), params(c, Reviews.OfWorkspace.Req).workspaceId) }))
  .post('/:workspaceId/reviews', async (c) => {
    const caller = callerOf(c), { workspaceId } = params(c, Reviews.Make.Req), asked = await body(c, Reviews.Make.Req);
    await limited(c, 'review_make_user', caller.userId);
    return c.json(await make(c.var.data, c.env, caller, workspaceId, asked), 201);
  });

export const reviewRoutes = new Hono<Env>()
  .get('/', async (c) => {
    const { documentId } = Reviews.OfProject.Req.shape.query.parse(c.req.query());
    return c.json({ items: await ofProject(c.var.data.db, c.env, callerOf(c), documentId) });
  })
  // A video for the app's own viewer, by a link from `File`. The link says who asked: they must still read the review link.
  .get('/file/:link', async (c) => {
    const file = await linkedFile(c.var.data.db, c.env, c.req.param('link'));
    if (!file) throw new V2Error(404, 'not_found');
    return ranged(c.req.raw, c.env.REVIEWS, { ...file, type: 'video/mp4', etag: `"${file.id}"` });
  })
  .get('/:reviewId', async (c) => c.json(await reviewDto(c.var.data.db, c.env, await reviewAccess(c.var.data.db, callerOf(c), params(c, Reviews.Get.Req).reviewId))))
  .patch('/:reviewId', async (c) => {
    const { reviewId } = params(c, Reviews.Change.Req);
    await change(c.var.data, callerOf(c), reviewId, await body(c, Reviews.Change.Req));
    return now(c, reviewId);
  })
  .delete('/:reviewId', async (c) => { await end(c.var.data, callerOf(c), params(c, Reviews.End.Req).reviewId); return c.body(null, 204); })
  .post('/:reviewId/videos', async (c) => {
    const caller = callerOf(c), { reviewId } = params(c, Reviews.Send.Req), asked = await body(c, Reviews.Send.Req);
    await limited(c, 'review_send_user', caller.userId);
    await send(c.var.data, caller, reviewId, asked);
    return now(c, reviewId);
  })
  .put('/:reviewId/videos/:videoId/:picture{poster|strip}', async (c) => {
    const caller = await syncing(c), { reviewId, videoId, picture } = params(c, Reviews.Picture.Req), bytes = await jpeg(c);
    await funded(c.var.data, c.env, () => videoPicture(c.var.data, c.env.REVIEWS, caller, reviewId, videoId, picture, bytes));
    return c.body(null, 204);
  })
  .post('/:reviewId/uploads', async (c) => {
    const { access, userId } = await sending(c), asked = await body(c, Reviews.UploadStart.Req);
    await requireLinks(c.var.data.db, access.workspaceId);
    return c.json(await funded(c.var.data, c.env, () => startUpload(c.var.data, c.env, access, userId, asked)));
  })
  .put('/:reviewId/uploads/:uploadId/parts/:part', async (c) => {
    const { access, userId } = await sending(c), { uploadId, part } = Sync.UploadPart.Req.shape.params.omit({ projectId: true }).parse(c.req.param()), length = Number(c.req.header('content-length'));
    if (!c.req.raw.body || !Number.isSafeInteger(length)) throw new V2Error(400, 'bad_request');
    await putPart(c.var.data, c.env, access, userId, uploadId, part, length, c.req.raw.body);
    return c.body(null, 204);
  })
  .post('/:reviewId/uploads/:uploadId/finish', async (c) => {
    const { access, userId } = await sending(c), { uploadId } = Sync.UploadFinish.Req.shape.params.omit({ projectId: true }).parse(c.req.param());
    return c.json(await finishUpload(c.var.data, c.env, access, userId, uploadId));
  })
  .delete('/:reviewId/uploads/:uploadId', async (c) => {
    const { access, userId } = await sending(c), { uploadId } = Sync.UploadAbort.Req.shape.params.omit({ projectId: true }).parse(c.req.param());
    await abortUpload(c.var.data, c.env, access, userId, uploadId);
    return c.body(null, 204);
  })
  .post('/:reviewId/videos/:videoId/ready', async (c) => {
    const caller = await syncing(c), { reviewId, videoId } = params(c, Reviews.Ready.Req);
    await ready(c.var.data, c.env.REVIEWS, caller, reviewId, videoId, await body(c, Reviews.Ready.Req));
    return now(c, reviewId);
  })
  .post('/:reviewId/videos/:videoId/withdraw', async (c) => { const { reviewId, videoId } = params(c, Reviews.Withdraw.Req); await withdraw(c.var.data, c.env, callerOf(c), reviewId, videoId); return now(c, reviewId); })
  .post('/:reviewId/videos/:videoId/remove', async (c) => { const { reviewId, videoId } = params(c, Reviews.Remove.Req); await remove(c.var.data, callerOf(c), reviewId, videoId); return now(c, reviewId); })
  .get('/:reviewId/videos/:videoId/file', async (c) => { const { reviewId, videoId } = params(c, Reviews.File.Req); return c.json(await fileLink(c.var.data.db, c.env, callerOf(c), reviewId, videoId)); })
  .get('/:reviewId/notes', async (c) => { const { db } = c.var.data, { reviewId } = await reviewAccess(db, callerOf(c), params(c, Reviews.Notes.Req).reviewId); return c.json({ items: await notesOf(db, reviewId) }); })
  .post('/:reviewId/notes/:noteId/state', async (c) => { const { reviewId, noteId } = params(c, Reviews.See.Req); return c.json(await see(c.var.data, callerOf(c), reviewId, noteId, await body(c, Reviews.See.Req))); })
  .delete('/:reviewId/notes/:noteId', async (c) => { const { reviewId, noteId } = params(c, Reviews.DeleteNote.Req); await deleteNote(c.var.data, callerOf(c), reviewId, noteId); return c.body(null, 204); })
  .get('/:reviewId/notes/:noteId/still', async (c) => {
    const { reviewId, noteId } = params(c, Reviews.Still.Req), still = await stillOf(c.var.data.db, c.env.REVIEWS, callerOf(c), reviewId, noteId);
    return c.body(still.body, 200, { 'Content-Type': 'image/jpeg', 'Content-Length': String(still.size), 'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'private, no-store' });
  })
  .put('/:reviewId/notes/:noteId/still', async (c) => {
    const caller = await syncing(c), { reviewId, noteId } = params(c, Reviews.Still.Req), bytes = await jpeg(c);
    await funded(c.var.data, c.env, () => notePicture(c.var.data, c.env.REVIEWS, caller, reviewId, noteId, bytes));
    return c.body(null, 204);
  });
