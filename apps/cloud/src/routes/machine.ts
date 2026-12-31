/* A machine that draws a render in the cloud: the routes of wire/cloud-renders.ts under `Machine`. No sign-in counts here, and a
   pass counts nowhere else. */
import { Hono, type Context } from 'hono';
import { Machine, MACHINE_PASS_HEADER } from '@powermove/registry/wire';
import { readJsonLimited } from '../body';
import { doorOf } from '../cloud/door';
import { poke } from '../cloud/driver';
import { alive, exchange, filesOf, finish, finishVideo, gaveUp, openFile, passed, putVideo, startVideo, type At } from '../cloud/machine';
import type { Env } from '../env';
import { V2Error } from '../v2-error';
import { giveFile } from './sync';

const body = async <T>(c: Context<Env>, schema: { shape: { body: { parse(value: unknown): T } } }): Promise<T> => schema.shape.body.parse(await readJsonLimited(c, 4096));
const calm = async (c: Context<Env>, key: string) => { if (!(await c.env.RL_SYNC.limit({ key: `machine:${key}` })).success) throw new V2Error(429, 'rate_limited', 60); };
async function at(c: Context<Env>): Promise<At> {
  const found = await passed(c.var.data.db, c.req.header(MACHINE_PASS_HEADER));
  await calm(c, found!.attempt.ticketHash);
  return found!;
}
/** The driver has something to do now: a machine to end, and perhaps another to order. */
const driven = async (c: Context<Env>, work: Promise<void>) => { try { await work; } finally { c.executionCtx.waitUntil(poke(c.env)); } };

export const machineRoutes = new Hono<Env>()
  .post('/exchange', async (c) => {
    await calm(c, c.req.header('cf-connecting-ip') ?? '');
    return c.json(await exchange(c.var.data, c.env, doorOf(c.env), await body(c, Machine.Exchange.Req)));
  })
  .get('/files', async (c) => c.json(await filesOf(c.var.data.db, await at(c), Machine.Files.Req.shape.query.parse(c.req.query()).after)))
  .get('/files/:sha256', async (c) => {
    const { sha256 } = Machine.File.Req.shape.params.parse(c.req.param());
    return giveFile(c, { ...await openFile(c.var.data, c.env, await at(c), sha256), sha256 });
  })
  .post('/alive', async (c) => { await alive(c.var.data, c.env, await at(c), await body(c, Machine.Alive.Req)); return c.body(null, 204); })
  .post('/uploads', async (c) => c.json(await startVideo(c.var.data, c.env, await at(c), await body(c, Machine.UploadStart.Req))))
  .put('/uploads/:uploadId/parts/:part', async (c) => {
    const { uploadId, part } = Machine.UploadPart.Req.shape.params.parse(c.req.param()), length = Number(c.req.header('content-length'));
    if (!c.req.raw.body || !Number.isSafeInteger(length)) throw new V2Error(400, 'bad_request');
    await putVideo(c.var.data, c.env, await at(c), uploadId, part, length, c.req.raw.body);
    return c.body(null, 204);
  })
  .post('/uploads/:uploadId/finish', async (c) => c.json(await finishVideo(c.var.data, c.env, await at(c), Machine.UploadFinish.Req.shape.params.parse(c.req.param()).uploadId)))
  .post('/finish', async (c) => {
    const { uploadId } = await body(c, Machine.Finish.Req);
    // Said again after the answer was lost.
    const found = await passed(c.var.data.db, c.req.header(MACHINE_PASS_HEADER), ({ render, attempt }) => render.videoId === uploadId && render.attempt === attempt.number);
    if (found) await driven(c, finish(c.var.data, c.env, found, uploadId));
    return c.body(null, 204);
  })
  .post('/stop', async (c) => { await driven(c, gaveUp(c.var.data, c.env, await at(c), await body(c, Machine.Stop.Req))); return c.body(null, 204); });
