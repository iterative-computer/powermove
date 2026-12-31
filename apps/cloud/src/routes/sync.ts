/* Push and pull of shared projects: the conversation in the registry's wire/sync.ts. Every handler asks who the caller is
   to the project first (`projectAccess`), and nothing here decides that another way. */
import { Hono, type Context } from 'hono';
import type { ZodType } from 'zod';
import { PERSON_HEADER, Storage, Sync, SYNC_LIMITS } from '@powermove/registry/wire';
import { isSha1Hex, isSha256Hex, type InflateMeter } from '@powermove/registry/git';
import { atProject, callerOf, memberOf, ownerOf, projectAccess, type Caller, type Place } from '../access';
import { extraStorage, funded } from '../billing/storage';
import { storageLimit } from '../billing/workspace-plan';
import { jsonOf, readJsonLimited, readLimited } from '../body';
import type { Env } from '../env';
import { missingMedia, storeMedia, type MediaFile } from '../media/store';
import { abortUpload, finishUpload, putPart, startUpload } from '../media/uploads';
import { missingObjects, readObject, storeObjects, type ReadObject, type Rejection } from '../objects/ingest';
import { parseMultipart } from '../objects/multipart';
import { objectFrames } from '../objects/frames';
import { requirePerson } from '../person';
import { usage } from '../storage';
import { block, clear } from '../sync/blocks';
import { branchAt, createBranch, nameVersion, removeBranch, removedBranches, renameBranch, restoreBranch, takeIn } from '../sync/branches';
import { accept, expose, restart } from '../sync/decide';
import { downloads, listObjects, mediaKey, objectsFor, readLink } from '../sync/fetch';
import { endingOf } from '../lapse';
import { finishProject, oldMedia, removeMedia, restoreMedia } from '../sync/footage';
import { exposureOf } from '../sync/guests';
import { signingMac } from '../sync/macs';
import { push } from '../sync/push';
import { extensionHistory, libraryOf, projectHistory, refState, whoHas, type Branch } from '../sync/refs';
import { V2Error } from '../v2-error';

/** The largest JSON body: the most hashes a request may name, and room around them. */
const JSON_BYTES = 2 * 1024 * 1024;
const bad = () => new V2Error(400, 'bad_request');

/** The signed-in person, unless they ask too often. */
export async function syncing(c: Context<Env>): Promise<Caller> {
  const caller = callerOf(c);
  if (!(await c.env.RL_SYNC.limit({ key: caller.userId })).success) throw new V2Error(429, 'rate_limited', 60);
  return caller;
}
/** The signed-in person and what they are to the project, or a refusal. */
export async function enter(c: Context<Env>) {
  const caller = await syncing(c);
  return { caller, userId: caller.userId, access: await projectAccess(c.var.data.db, caller, c.req.param('projectId')!) };
}
const body = async <T>(c: Context<Env>, schema: { shape: { body: ZodType<T> } }): Promise<T> => schema.shape.body.parse(await readJsonLimited(c, JSON_BYTES));

/** As `body`, with the caller's Mac that signed it, if one did. */
export async function signedBody<T>(c: Context<Env>, schema: { shape: { body: ZodType<T> } }): Promise<{ asked: T; mac: string | null }> {
  const text = await readLimited(c, JSON_BYTES);
  return { asked: schema.shape.body.parse(jsonOf(text)), mac: await signingMac(c, text) };
}

/** A push, which says itself what others in the workspace would newly read; the yes that came must be to just that. */
export async function sharing<T>(c: Context<Env>, workspaceId: string, go: (shared: string[]) => Promise<T>): Promise<T> {
  try { return await go([]); } catch (error) {
    if (!(error instanceof V2Error) || error.code !== 'person_required' || c.req.header(PERSON_HEADER) === undefined) throw error;
    const extensions = error.more!.extensions as string[];
    await requirePerson(c, 'share_extension', { workspaceId, extensions });
    return go(extensions);
  }
}

/** The parts of a form, each named by its hash. */
export async function* parts(c: Context<Env>, named: (name: string) => boolean) {
  if (!c.req.raw.body) throw bad();
  for await (const part of parseMultipart(c.req.raw.body, c.req.header('content-type') ?? '', { parts: SYNC_LIMITS.objects, bytes: SYNC_LIMITS.requestBytes })) {
    if (!named(part.name)) throw bad();
    yield part;
  }
}

/** Objects up and down, the same for a project and for a Library: `enter` says which, and who asks. */
export const objectRoutes = (enter: (c: Context<Env>) => Promise<{ userId: string; access: Place }>) => new Hono<Env>()
  .post('/missing', async (c) => {
    const { access } = await enter(c), { objects, media } = await body(c, Sync.Missing.Req), { db } = c.var.data;
    return c.json({ objects: await missingObjects(db, access, objects), media: media.length ? await missingMedia(db, atProject(access), media) : [] });
  })
  .post('/objects', async (c) => {
    const { access, userId } = await enter(c), meter: InflateMeter = { bytes: 0 };
    const read: ReadObject[] = [], rejected: { sha: string; code: Rejection }[] = [];
    for await (const { name: sha, bytes } of parts(c, isSha1Hex)) {
      const object = await readObject(sha, bytes, meter);
      if (meter.bytes > SYNC_LIMITS.inflatedBytes) throw new V2Error(413, 'too_large');
      if (typeof object === 'string') rejected.push({ sha, code: object });
      else read.push(object);
    }
    const done = await funded(c.var.data, c.env, () => storeObjects(c.var.data, c.env.OBJECTS, access, userId, read));
    return c.json({ stored: done.stored, rejected: [...rejected, ...done.rejected] });
  })
  .post('/uploads', async (c) => {
    const { access, userId } = await enter(c);
    const asked = await body(c, Sync.UploadStart.Req);
    return c.json(await funded(c.var.data, c.env, () => startUpload(c.var.data, c.env, access, userId, asked)));
  })
  .put('/uploads/:uploadId/parts/:part', async (c) => {
    const { access, userId } = await enter(c), { uploadId, part } = Sync.UploadPart.Req.shape.params.omit({ projectId: true }).parse(c.req.param());
    const length = Number(c.req.header('content-length'));
    if (!c.req.raw.body || !Number.isSafeInteger(length)) throw bad();
    await putPart(c.var.data, c.env, access, userId, uploadId, part, length, c.req.raw.body);
    return c.body(null, 204);
  })
  .post('/uploads/:uploadId/finish', async (c) => {
    const { access, userId } = await enter(c), { uploadId } = Sync.UploadFinish.Req.shape.params.omit({ projectId: true }).parse(c.req.param());
    return c.json(await funded(c.var.data, c.env, () => finishUpload(c.var.data, c.env, access, userId, uploadId)));
  })
  .delete('/uploads/:uploadId', async (c) => {
    const { access, userId } = await enter(c), { uploadId } = Sync.UploadAbort.Req.shape.params.omit({ projectId: true }).parse(c.req.param());
    await abortUpload(c.var.data, c.env, access, userId, uploadId);
    return c.body(null, 204);
  })
  .post('/objects/list', async (c) => {
    const { access } = await enter(c), { want, have } = await body(c, Sync.ObjectList.Req);
    return c.json({ objects: await listObjects(c.var.data.db, access, want, have) });
  })
  .post('/objects/fetch', async (c) => {
    const { access } = await enter(c), { objects } = await body(c, Sync.ObjectFrames.Req);
    return c.body(objectFrames(c.env.OBJECTS, await objectsFor(c.var.data.db, access, objects)), 200, { 'Content-Type': 'application/x-powermove-objects', 'Cache-Control': 'no-store' });
  });

export const syncRoutes = new Hono<Env>().route('/:projectId', objectRoutes(enter))
  .post('/:projectId/media', async (c) => {
    const { access, userId } = await enter(c), files: MediaFile[] = [], large: string[] = [];
    for await (const { name: sha256, bytes } of parts(c, isSha256Hex)) {
      if (bytes.length > SYNC_LIMITS.mediaBytes) large.push(sha256);
      else files.push({ sha256, bytes });
    }
    const { stored, rejected } = await funded(c.var.data, c.env, () => storeMedia(c.var.data, c.env.MEDIA, access, userId, files));
    return c.json({ stored, rejected: [...large.map((sha256) => ({ sha256, code: 'too_large' as const })), ...rejected] });
  })
  // What is under a branch is the same for it. A path without one means Main.
  .get('/:projectId/refs', async (c) => { const { access, userId } = await enter(c); return c.json(await refState(c.var.data.db, access, userId)); })
  .get('/:projectId/branches/removed', async (c) => { const { access, userId } = await enter(c); return c.json({ branches: await removedBranches(c.var.data.db, access, userId) }); })
  .get('/:projectId/branches/:branchId/refs', async (c) => { const { access, userId, branch } = await onBranch(c); return c.json(await refState(c.var.data.db, access, userId, branch)); })
  .get('/:projectId/history', async (c) => c.json(await projectHistory(c.var.data.db, (await enter(c)).access, null, Sync.History.Req.shape.query.parse(c.req.query()).before)))
  .get('/:projectId/branches/:branchId/history', async (c) => { const { access, branch } = await onBranch(c); return c.json(await projectHistory(c.var.data.db, access, branch, Sync.BranchHistory.Req.shape.query.parse(c.req.query()).before)); })
  .post('/:projectId/branches', async (c) => { const { caller, access } = await enter(c); return c.json(await createBranch(c.var.data, caller, access.projectId, await body(c, Sync.MakeBranch.Req))); })
  .patch('/:projectId/branches/:branchId', async (c) => { const { caller, access } = await enter(c); return c.json(await renameBranch(c.var.data, caller, access.projectId, branchOf(c), (await body(c, Sync.RenameBranch.Req)).name)); })
  .delete('/:projectId/branches/:branchId', async (c) => {
    const { caller, access } = await enter(c);
    await removeBranch(c.var.data, caller, access.projectId, branchOf(c), Sync.RemoveBranch.Req.shape.query.parse(c.req.query()).commit);
    return c.body(null, 204);
  })
  .post('/:projectId/branches/:branchId/restore', async (c) => { const { caller, access } = await enter(c); return c.json(await restoreBranch(c.var.data, caller, access.projectId, branchOf(c), (await body(c, Sync.RestoreBranch.Req)).name)); })
  .put('/:projectId/versions/:commit/name', async (c) => {
    const { caller, access } = await enter(c);
    await nameVersion(c.var.data, caller, access.projectId, Sync.Name.Req.shape.params.parse(c.req.param()).commit, (await body(c, Sync.Name.Req)).name);
    return c.body(null, 204);
  })
  .put('/:projectId/versions/:commit/has', async (c) => {
    const { access, userId } = await enter(c), { branch } = await body(c, Sync.Has.Req);
    await takeIn(c.var.data.db, access, userId, Sync.Has.Req.shape.params.parse(c.req.param()).commit, branch);
    return c.body(null, 204);
  })
  .get('/:projectId/people/versions', async (c) => { const { access, userId } = await enter(c); return c.json({ people: await whoHas(c.var.data.db, access, userId) }); })
  .get('/:projectId/extensions/:id/history', async (c) => {
    const { access } = await enter(c), { id } = Sync.ExtensionHistory.Req.shape.params.parse(c.req.param());
    return c.json(await extensionHistory(c.var.data.db, access, id, Sync.ExtensionHistory.Req.shape.query.parse(c.req.query()).before));
  })
  .post('/:projectId/push', (c) => pushTo(c, null))
  .post('/:projectId/branches/:branchId/push', (c) => pushTo(c, branchOf(c)))
  .post('/:projectId/downloads', async (c) => {
    const { access, userId } = await enter(c), { media } = await body(c, Sync.Downloads.Req);
    return c.json({ media: await downloads(c.var.data.db, c.env, access, userId, media) });
  })
  .post('/:projectId/finish', async (c) => c.json(await finishProject(c.var.data, await syncing(c), Sync.Finish.Req.shape.params.parse(c.req.param()).projectId)))
  .get('/:projectId/exposure', async (c) => {
    const { access } = await member(c), { db } = c.var.data;
    return c.json(await exposureOf(db, access.projectId, await libraryOf(db, access.workspaceId)));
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
    const { access: { projectId, workspaceId, as }, caller } = await member(c), { asked, mac } = await signedBody(c, Sync.Restart.Req);
    if (as !== 'owner') throw new V2Error(403, 'owners_only');
    await requirePerson(c, 'start_history_again', { projectId, from: asked.from, to: asked.to, extensions: asked.extensions.map(({ id, from, to }) => `${id} ${from} ${to}`), ...asked.branches.length && { branches: asked.branches.map(({ id, commit }) => `${id} ${commit}`) } });
    return c.json(await restart(c.var.data, caller, projectId, asked, mac));
  });

const branchOf = (c: Context<Env>) => Sync.BranchRefs.Req.shape.params.parse(c.req.param()).branchId;
/** As `enter`, at a branch that is there. */
export async function onBranch(c: Context<Env>) {
  const { access, userId } = await enter(c);
  return { access, userId, branch: (await branchAt(c.var.data.db, access, branchOf(c))).id };
}
async function pushTo(c: Context<Env>, branch: Branch) {
  const { caller, access: { projectId, workspaceId } } = await enter(c), { asked, mac } = await signedBody(c, Sync.Push.Req);
  return c.json(await sharing(c, workspaceId, (shared) => push(c.var.data, caller, projectId, branch, asked, { mac, shared })));
}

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
  return giveFile(c, { ...file, sha256: link.sha256 });
});
/** A file's bytes, or the range that was asked for. */
export async function giveFile(c: Context<Env>, file: { key: string; size: number; sha256: string }): Promise<Response> {
  const headers: Record<string, string> = { 'Content-Type': 'application/octet-stream', 'X-Content-Type-Options': 'nosniff', 'Content-Disposition': 'attachment', 'Cache-Control': 'private, no-store', 'Accept-Ranges': 'bytes', ETag: `"${file.sha256}"` };
  const asked = /^bytes=(\d+)-(\d*)$/.exec(c.req.header('range') ?? ''), offset = Number(asked?.[1] ?? 0), end = Math.min(asked?.[2] ? Number(asked[2]) : file.size - 1, file.size - 1);
  if (asked && (offset >= file.size || end < offset)) return c.body(null, 416, { 'Content-Range': `bytes */${file.size}` });
  const object = await c.env.MEDIA.get(file.key, asked ? { range: { offset, length: end - offset + 1 } } : undefined);
  if (!object) throw new V2Error(404, 'not_found');
  if (asked) headers['Content-Range'] = `bytes ${offset}-${end}/${file.size}`;
  return c.body(object.body, asked ? 206 : 200, { ...headers, 'Content-Length': String(end - offset + 1) });
}

const workspaceOf = (c: Context<Env>) => Storage.Get.Req.shape.params.parse(c.req.param()).workspaceId;
/** What a workspace holds, and which extension versions it blocks. */
export const storageRoutes = new Hono<Env>()
  .get('/:workspaceId/storage', async (c) => {
    const { db } = c.var.data, caller = callerOf(c), { workspaceId, role } = await memberOf(db, caller, workspaceOf(c)), now = await usage(db, workspaceId);
    return c.json({ ...now, limit: await storageLimit(db, workspaceId), extra: role === 'owner' ? await extraStorage(db, c.env, workspaceId, caller.userId, now.used) : null, ending: c.env.STORAGE_REMOVAL === '1' ? await endingOf(db, workspaceId) : null });
  })
  .get('/:workspaceId/storage/old', async (c) => {
    const { db } = c.var.data, { workspaceId } = await ownerOf(db, callerOf(c), workspaceOf(c));
    return c.json({ media: await oldMedia(db, workspaceId) });
  })
  .post('/:workspaceId/storage/remove', async (c) => c.json(await removeMedia(c.var.data, callerOf(c), workspaceOf(c), (await body(c, Storage.Remove.Req)).media)))
  .post('/:workspaceId/storage/restore', async (c) => {
    const { media } = await body(c, Storage.Restore.Req);
    return c.json(await funded(c.var.data, c.env, () => restoreMedia(c.var.data, callerOf(c), workspaceOf(c), media)));
  })
  .put('/:workspaceId/blocked/:id/:tree', async (c) => {
    const { workspaceId, ...version } = Storage.Block.Req.shape.params.parse(c.req.param());
    await block(c.var.data, callerOf(c), workspaceId, version);
    return c.body(null, 204);
  })
  .delete('/:workspaceId/blocked/:id/:tree', async (c) => {
    const caller = callerOf(c), { workspaceId, id, tree } = Storage.Block.Req.shape.params.parse(c.req.param());
    await ownerOf(c.var.data.db, caller, workspaceId);
    await requirePerson(c, 'unblock_extension', { workspaceId, id, tree });
    await clear(c.var.data, caller, workspaceId, { id, tree });
    return c.body(null, 204);
  });
