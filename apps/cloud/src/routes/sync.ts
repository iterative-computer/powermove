/* Push and pull of shared projects: the conversation in the registry's wire/sync.ts. Every handler asks who the caller is
   to the project first (`projectAccess`), and nothing here decides that another way. */
import { and, eq } from 'drizzle-orm';
import { Hono, type Context } from 'hono';
import type { ZodType } from 'zod';
import { Storage, Sync, SYNC_LIMITS } from '@powermove/registry/wire';
import { isSha1Hex, isSha256Hex, type InflateMeter } from '@powermove/registry/git';
import { callerOf, memberOf, ownerOf, projectAccess } from '../access';
import { storageLimit } from '../billing/workspace-plan';
import { readJsonLimited } from '../body';
import type { Env } from '../env';
import { missingMedia, storeMedia, type MediaFile } from '../media/store';
import { abortUpload, finishUpload, putPart, startUpload } from '../media/uploads';
import { missingObjects, readObject, storeObjects, type ReadObject, type Rejection } from '../objects/ingest';
import { parseMultipart } from '../objects/multipart';
import { objectFrames } from '../objects/frames';
import { requirePerson } from '../person';
import { membersOf, record, tell } from '../people';
import { extensionBlocks } from '../db/schema';
import { usage } from '../storage';
import { accept, expose, restart } from '../sync/decide';
import { downloads, listObjects, mediaKey, objectsFor, readLink } from '../sync/fetch';
import { oldMedia, removeMedia, restoreMedia } from '../sync/footage';
import { exposureOf, unread } from '../sync/guests';
import { push } from '../sync/push';
import { extensionHistory, libraryOf, projectHistory, refState } from '../sync/refs';
import { V2Error } from '../v2-error';

/** The largest JSON body: the most hashes a request may name, and room around them. */
const JSON_BYTES = 2 * 1024 * 1024;
const bad = () => new V2Error(400, 'bad_request');

/** The signed-in person and what they are to the project, or a refusal. */
export async function enter(c: Context<Env>) {
  const caller = callerOf(c);
  if (!(await c.env.RL_SYNC.limit({ key: caller.userId })).success) throw new V2Error(429, 'rate_limited', 60);
  return { caller, userId: caller.userId, access: await projectAccess(c.var.data.db, caller, c.req.param('projectId')!) };
}
const body = async <T>(c: Context<Env>, schema: { shape: { body: ZodType<T> } }): Promise<T> => schema.shape.body.parse(await readJsonLimited(c, JSON_BYTES));

/** The parts of a form, each named by its hash. */
async function* parts(c: Context<Env>, named: (name: string) => boolean) {
  if (!c.req.raw.body) throw bad();
  for await (const part of parseMultipart(c.req.raw.body, c.req.header('content-type') ?? '', { parts: SYNC_LIMITS.objects, bytes: SYNC_LIMITS.requestBytes })) {
    if (!named(part.name)) throw bad();
    yield part;
  }
}

export const syncRoutes = new Hono<Env>()
  .post('/:projectId/missing', async (c) => {
    const { access } = await enter(c), { objects, media } = await body(c, Sync.Missing.Req), { db } = c.var.data;
    return c.json({ objects: await missingObjects(db, access, objects), media: await missingMedia(db, access, media) });
  })
  .post('/:projectId/objects', async (c) => {
    const { access, userId } = await enter(c), meter: InflateMeter = { bytes: 0 };
    const read: ReadObject[] = [], rejected: { sha: string; code: Rejection }[] = [];
    for await (const { name: sha, bytes } of parts(c, isSha1Hex)) {
      const object = await readObject(sha, bytes, meter);
      if (meter.bytes > SYNC_LIMITS.inflatedBytes) throw new V2Error(413, 'too_large');
      if (typeof object === 'string') rejected.push({ sha, code: object });
      else read.push(object);
    }
    const done = await storeObjects(c.var.data, c.env.OBJECTS, access, userId, read);
    return c.json({ stored: done.stored, rejected: [...rejected, ...done.rejected] });
  })
  .post('/:projectId/media', async (c) => {
    const { access, userId } = await enter(c), files: MediaFile[] = [], large: string[] = [];
    for await (const { name: sha256, bytes } of parts(c, isSha256Hex)) {
      if (bytes.length > SYNC_LIMITS.mediaBytes) large.push(sha256);
      else files.push({ sha256, bytes });
    }
    const { stored, rejected } = await storeMedia(c.var.data, c.env.MEDIA, access, userId, files);
    return c.json({ stored, rejected: [...large.map((sha256) => ({ sha256, code: 'too_large' as const })), ...rejected] });
  })
  .post('/:projectId/uploads', async (c) => {
    const { access, userId } = await enter(c);
    return c.json(await startUpload(c.var.data, c.env, access, userId, await body(c, Sync.UploadStart.Req)));
  })
  .put('/:projectId/uploads/:uploadId/parts/:part', async (c) => {
    const { access, userId } = await enter(c), { uploadId, part } = Sync.UploadPart.Req.shape.params.parse(c.req.param());
    const length = Number(c.req.header('content-length'));
    if (!c.req.raw.body || !Number.isSafeInteger(length)) throw bad();
    await putPart(c.var.data, c.env, access, userId, uploadId, part, length, c.req.raw.body);
    return c.body(null, 204);
  })
  .post('/:projectId/uploads/:uploadId/finish', async (c) => {
    const { access, userId } = await enter(c), { uploadId } = Sync.UploadFinish.Req.shape.params.parse(c.req.param());
    return c.json(await finishUpload(c.var.data, c.env, access, userId, uploadId));
  })
  .delete('/:projectId/uploads/:uploadId', async (c) => {
    const { access, userId } = await enter(c), { uploadId } = Sync.UploadAbort.Req.shape.params.parse(c.req.param());
    await abortUpload(c.var.data, c.env, access, userId, uploadId);
    return c.body(null, 204);
  })
  .get('/:projectId/refs', async (c) => c.json(await refState(c.var.data.db, (await enter(c)).access)))
  .get('/:projectId/history', async (c) => c.json(await projectHistory(c.var.data.db, (await enter(c)).access, Sync.History.Req.shape.query.parse(c.req.query()).before)))
  .get('/:projectId/extensions/:id/history', async (c) => {
    const { access } = await enter(c), { id } = Sync.ExtensionHistory.Req.shape.params.parse(c.req.param());
    return c.json(await extensionHistory(c.var.data.db, access, id, Sync.ExtensionHistory.Req.shape.query.parse(c.req.query()).before));
  })
  .post('/:projectId/push', async (c) => {
    const { caller, access } = await enter(c);
    return c.json(await push(c.var.data, caller, access.projectId, await body(c, Sync.Push.Req)));
  })
  .post('/:projectId/objects/list', async (c) => {
    const { access } = await enter(c), { want, have } = await body(c, Sync.ObjectList.Req);
    return c.json({ objects: await listObjects(c.var.data.db, access, want, have) });
  })
  .post('/:projectId/objects/fetch', async (c) => {
    const { access } = await enter(c), { objects } = await body(c, Sync.ObjectFrames.Req);
    return c.body(objectFrames(c.env.OBJECTS, await objectsFor(c.var.data.db, access, objects)), 200, { 'Content-Type': 'application/x-powermove-objects', 'Cache-Control': 'no-store' });
  })
  .post('/:projectId/downloads', async (c) => {
    const { access, userId } = await enter(c), { media } = await body(c, Sync.Downloads.Req);
    return c.json({ media: await downloads(c.var.data.db, c.env, access, userId, media) });
  })
  .get('/:projectId/exposure', async (c) => {
    const { access } = await member(c), { db } = c.var.data;
    return c.json(await exposureOf(db, access.projectId, await unread(db, access.projectId, await libraryOf(db, access.workspaceId))));
  })
  .post('/:projectId/exposure', async (c) => {
    const { access: { projectId }, caller } = await member(c), asked = await body(c, Sync.Expose.Req);
    await requirePerson(c, 'widen_guest_reading', { projectId, guests: asked.guests, extensions: asked.extensions.map(({ id, tree }) => `${id} ${tree}`) });
    return c.json(await expose(c.var.data, caller, projectId, asked));
  })
  .post('/:projectId/accept', async (c) => {
    const { access: { projectId }, caller } = await member(c), asked = await body(c, Sync.Accept.Req);
    await requirePerson(c, 'accept_guest_change', { projectId, ...asked });
    return c.json(await accept(c.var.data, caller, projectId, asked));
  })
  .post('/:projectId/restart', async (c) => {
    const { access: { projectId, as }, caller } = await member(c), asked = await body(c, Sync.Restart.Req);
    if (as !== 'owner') throw new V2Error(403, 'owners_only');
    await requirePerson(c, 'start_history_again', { projectId, to: asked.to, extensions: asked.extensions.map(({ id, to }) => `${id} ${to}`) });
    return c.json(await restart(c.var.data, caller, projectId, asked));
  });

async function member(c: Context<Env>) {
  const entered = await enter(c);
  if (entered.access.as === 'guest') throw new V2Error(403, 'members_only');
  return entered;
}

/** A project's file, by a link from Downloads. The link says who asked: they must still be let into the project. */
export const mediaRoutes = new Hono<Env>().get('/:link', async (c) => {
  const link = await readLink(c.env, c.req.param('link')), { db } = c.var.data;
  if (!link) throw new V2Error(404, 'not_found');
  const file = await mediaKey(db, await projectAccess(db, { kind: 'person', userId: link.user }, link.project), link.sha256);
  if (!file) throw new V2Error(404, 'not_found');
  const headers: Record<string, string> = { 'Content-Type': 'application/octet-stream', 'X-Content-Type-Options': 'nosniff', 'Content-Disposition': 'attachment', 'Cache-Control': 'private, no-store', 'Accept-Ranges': 'bytes', ETag: `"${link.sha256}"` };
  const asked = /^bytes=(\d+)-(\d*)$/.exec(c.req.header('range') ?? ''), offset = Number(asked?.[1] ?? 0), end = Math.min(asked?.[2] ? Number(asked[2]) : file.size - 1, file.size - 1);
  if (asked && (offset >= file.size || end < offset)) return c.body(null, 416, { 'Content-Range': `bytes */${file.size}` });
  const object = await c.env.MEDIA.get(file.key, asked ? { range: { offset, length: end - offset + 1 } } : undefined);
  if (!object) throw new V2Error(404, 'not_found');
  if (asked) headers['Content-Range'] = `bytes ${offset}-${end}/${file.size}`;
  return c.body(object.body, asked ? 206 : 200, { ...headers, 'Content-Length': String(end - offset + 1) });
});

const workspaceOf = (c: Context<Env>) => Storage.Get.Req.shape.params.parse(c.req.param()).workspaceId;
/** What a workspace holds, and which extension versions it blocks. */
export const storageRoutes = new Hono<Env>()
  .get('/:workspaceId/storage', async (c) => {
    const { db } = c.var.data, { workspaceId } = await memberOf(db, callerOf(c), workspaceOf(c));
    return c.json({ ...await usage(db, workspaceId), limit: await storageLimit(db, workspaceId) });
  })
  .get('/:workspaceId/storage/old', async (c) => {
    const { db } = c.var.data, { workspaceId } = await ownerOf(db, callerOf(c), workspaceOf(c));
    return c.json({ media: await oldMedia(db, workspaceId) });
  })
  .post('/:workspaceId/storage/remove', async (c) => c.json(await removeMedia(c.var.data, callerOf(c), workspaceOf(c), (await body(c, Storage.Remove.Req)).media)))
  .post('/:workspaceId/storage/restore', async (c) => c.json(await restoreMedia(c.var.data, callerOf(c), workspaceOf(c), (await body(c, Storage.Restore.Req)).media)))
  .put('/:workspaceId/blocked/:id/:tree', async (c) => {
    const caller = callerOf(c), { workspaceId, id, tree } = Storage.Block.Req.shape.params.parse(c.req.param());
    await c.var.data.tx(async (tx) => {
      await ownerOf(tx, caller, workspaceId, { hold: true });
      const [made] = await tx.insert(extensionBlocks).values({ workspaceId, id, tree, by: caller.userId }).onConflictDoNothing().returning({ id: extensionBlocks.id });
      if (!made) return;
      await tell(tx, await membersOf(tx, workspaceId), 'extension_blocked', { extension: { id, tree } }, caller.userId);
      await record(tx, workspaceId, caller.userId, 'extension_blocked', { extension: { id, tree } });
    });
    return c.body(null, 204);
  })
  .delete('/:workspaceId/blocked/:id/:tree', async (c) => {
    const caller = callerOf(c), { workspaceId, id, tree } = Storage.Block.Req.shape.params.parse(c.req.param());
    await ownerOf(c.var.data.db, caller, workspaceId);
    await requirePerson(c, 'unblock_extension', { workspaceId, id, tree });
    await c.var.data.tx(async (tx) => {
      await ownerOf(tx, caller, workspaceId, { hold: true });
      // Blocked whatever id it comes under, so lifted the same way.
      const lifted = await tx.delete(extensionBlocks).where(and(eq(extensionBlocks.workspaceId, workspaceId), eq(extensionBlocks.tree, tree))).returning({ id: extensionBlocks.id });
      if (lifted.length) await record(tx, workspaceId, caller.userId, 'extension_unblocked', { extension: { id, tree } });
    });
    return c.body(null, 204);
  });
