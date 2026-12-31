/* Rendering in Powermove Cloud, for people: the routes of wire/cloud-renders.ts. */
import { Hono, type Context } from 'hono';
import { and, eq, gt, sql } from 'drizzle-orm';
import { CLOUD_MEDIA_BYTES, CloudRenders, Sync } from '@powermove/registry/wire';
import { isSha256Hex } from '@powermove/registry/git';
import type { Place } from '../access';
import { poke } from '../cloud/driver';
import { keptAs, storeSmall, stillTakes } from '../cloud/files';
import { broken, cancel, files, listMine, mine, overview, price, read, ready, start } from '../cloud/renders';
import { readJsonLimited } from '../body';
import { cloudFiles } from '../db/schema';
import type { Env } from '../env';
import type { MediaFile } from '../media/store';
import { abortUpload, finishUpload, putPart, startUpload } from '../media/uploads';
import { limited, peopleById } from '../people';
import { requirePerson } from '../person';
import { driveSubject } from '../sync/renders';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';
import { giveFile, parts, syncing } from './sync';

/** What names as many files as one request may. */
const NAMES_BYTES = 2 * 1024 * 1024;
const idOf = (c: Context<Env>) => CloudRenders.Get.Req.shape.params.parse({ renderId: c.req.param('renderId') }).renderId;
const uploadOf = (c: Context<Env>) => CloudRenders.UploadFinish.Req.shape.params.parse(c.req.param()).uploadId;
const inWorkspace = (c: Context<Env>) => CloudRenders.List.Req.shape.query.parse(c.req.query()).workspaceId;
/** The caller's own render, as where they send a file to while it takes any. */
async function sending(c: Context<Env>) {
  const render = await mine(c.var.data.db, await syncing(c), idOf(c)), place: Place = { projectId: null, workspaceId: render.workspaceId, as: 'member', render: { id: render.id, attempt: null } };
  if (render.state !== 'preparing' && render.state !== 'sending') throw new V2Error(409, 'changed');
  return { render, place, userId: render.by };
}
/** One of its person's steps: the render as it is then, and the driver looks at it. */
async function stepped(c: Context<Env>, step: (id: string) => Promise<void>) {
  const caller = await syncing(c), id = idOf(c);
  await step(id);
  c.executionCtx.waitUntil(poke(c.env));
  return c.json(await read(c.var.data.db, c.env, caller, id));
}

export const cloudRenderRoutes = new Hono<Env>()
  .post('/price', async (c) => c.json(await price(c.var.data.db, c.env, await syncing(c), await bodyOf(c, CloudRenders.Price.Req.shape.body))))
  .post('/', async (c) => {
    const caller = await syncing(c), asked = CloudRenders.Start.Req.shape.body.parse(await readJsonLimited(c, NAMES_BYTES));
    return c.json(await start(c.var.data, c.env, caller, asked, async () => {
      await limited(c, 'render_user', caller.userId);
      await requirePerson(c, 'start_cloud_render', { workspaceId: asked.workspaceId, renderId: asked.id, maximum: String(asked.maximum), offCloud: await driveSubject(asked.offCloud) });
    }));
  })
  .get('/', async (c) => c.json({ items: await listMine(c.var.data.db, c.env, await syncing(c), inWorkspace(c)) }))
  .get('/overview', async (c) => {
    const { db } = c.var.data, items = await overview(db, c.env, await syncing(c), inWorkspace(c)), people = await peopleById(db, items.map(({ by }) => by), false);
    return c.json({ items: items.map(({ by, ...item }) => { const one = by === null ? undefined : people.get(by); return { ...item, by: one ? { id: one.id, name: one.name, avatar: one.avatar } : null }; }) });
  })
  .get('/:renderId', async (c) => c.json(await read(c.var.data.db, c.env, await syncing(c), idOf(c))))
  .post('/:renderId/files', async (c) => {
    const caller = await syncing(c), asked = CloudRenders.Files.Req.shape.body.parse(await readJsonLimited(c, NAMES_BYTES));
    return c.json({ missing: await files(c.var.data, caller, idOf(c), asked) });
  })
  .post('/:renderId/media', async (c) => {
    const { render } = await sending(c), sent: MediaFile[] = [], large: string[] = [];
    for await (const { name: sha256, bytes } of parts(c, isSha256Hex)) {
      if (bytes.length > CLOUD_MEDIA_BYTES) large.push(sha256);
      else sent.push({ sha256, bytes });
    }
    const { stored, rejected } = await storeSmall(c.var.data, c.env.MEDIA, render, (tx) => stillTakes(tx, { id: render.id, attempt: null }), sent);
    return c.json({ stored, rejected: [...large.map((sha256) => ({ sha256, code: 'too_large' as const })), ...rejected] });
  })
  .post('/:renderId/uploads', async (c) => {
    const { render, place, userId } = await sending(c), { sha } = await bodyOf(c, CloudRenders.UploadStart.Req.shape.body), file = await keptAs(c.var.data.db, render.id, sha);
    if (!file) throw new V2Error(400, 'bad_request');
    return c.json(await startUpload(c.var.data, c.env, place, userId, { kind: 'render', sha, size: file.size }));
  })
  .put('/:renderId/uploads/:uploadId/parts/:part', async (c) => {
    const { place, userId } = await sending(c), { uploadId, part } = CloudRenders.UploadPart.Req.shape.params.parse(c.req.param()), length = Number(c.req.header('content-length'));
    if (!c.req.raw.body || !Number.isSafeInteger(length)) throw new V2Error(400, 'bad_request');
    await putPart(c.var.data, c.env, place, userId, uploadId, part, length, c.req.raw.body);
    return c.body(null, 204);
  })
  .post('/:renderId/uploads/:uploadId/finish', async (c) => {
    const { place, userId } = await sending(c);
    return c.json(await finishUpload(c.var.data, c.env, place, userId, uploadOf(c)));
  })
  .delete('/:renderId/uploads/:uploadId', async (c) => {
    const { place, userId } = await sending(c);
    await abortUpload(c.var.data, c.env, place, userId, uploadOf(c));
    return c.body(null, 204);
  })
  .post('/:renderId/ready', async (c) => { const caller = await syncing(c), asked = await bodyOf(c, CloudRenders.Ready.Req.shape.body); return stepped(c, (id) => ready(c.var.data, caller, id, asked)); })
  .post('/:renderId/cancel', async (c) => { const caller = await syncing(c); return stepped(c, (id) => cancel(c.var.data, c.env, caller, id)); })
  .post('/:renderId/broken', async (c) => { const caller = await syncing(c); return stepped(c, (id) => broken(c.var.data, c.env, caller, id)); })
  .get('/:renderId/video', async (c) => {
    const { db } = c.var.data, { videoId } = await mine(db, await syncing(c), idOf(c));
    const [file] = videoId ? await db.select({ key: cloudFiles.key, size: cloudFiles.size, sha256: cloudFiles.sha256 }).from(cloudFiles).where(and(eq(cloudFiles.id, videoId), gt(cloudFiles.leasedUntil, sql`now()`))).limit(1) : [];
    if (!file) throw new V2Error(404, 'not_found');
    return giveFile(c, file);
  });
