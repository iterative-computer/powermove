/* Push and pull of shared projects: the conversation in the registry's wire/sync.ts. Every handler asks who the caller is
   to the project first (`projectAccess`), and nothing here decides that another way. */
import { Hono, type Context } from 'hono';
import type { ZodType } from 'zod';
import { Sync, SYNC_LIMITS } from '@powermove/registry/wire';
import { isSha1Hex, isSha256Hex, type InflateMeter } from '@powermove/registry/git';
import { callerOf, projectAccess } from '../access';
import { readJsonLimited } from '../body';
import type { Env } from '../env';
import { missingMedia, storeMedia, type MediaFile } from '../media/store';
import { abortUpload, finishUpload, putPart, startUpload } from '../media/uploads';
import { missingObjects, readObject, storeObjects, type ReadObject, type Rejection } from '../objects/ingest';
import { parseMultipart } from '../objects/multipart';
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
  });
