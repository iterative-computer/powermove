/* A machine that draws one render, as our server knows it: by a pass, which it gets for the ticket in its order. Everything
   it asks is asked of the one attempt its pass belongs to, and nothing it says decides more than that attempt: it reads
   the files of that render by hash, and hands in one video. It never sees who the render is for.

   Ticket and pass are worked out from a secret of ours, not written down: only their hashes are. So an order can be sent again
   when its answer was lost, and the same machine asking twice gets the same pass. */
import { and, asc, eq, gt, sql } from 'drizzle-orm';
import { exchangeMessage, type Machine } from '@powermove/registry/wire';
import type { z } from 'zod';
import type { Place } from '../access';
import { base64url } from '../base64url';
import type { Data, Db } from '../db/client';
import { cloudAttempts, cloudFiles, cloudRenderFiles, cloudRenders } from '../db/schema';
import { changed } from '../live';
import { finishUpload, putPart, startUpload, type Buckets } from '../media/uploads';
import { signedBy } from '../person';
import { V2Error } from '../v2-error';
import type { Door } from './door';
import { fileFor } from './files';
import { end, fail, lockRender, stop, type Row } from './renders';

/** Seconds a pass holds after the machine's last word, and after which it is taken for lost. */
export const SILENT_S = 180;
const over = () => new V2Error(410, 'over');
const encode = (text: string) => new TextEncoder().encode(text);
const hashOf = async (text: string) => base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', encode(text))));
async function secret(env: CloudflareBindings, text: string): Promise<string> {
  const key = await crypto.subtle.importKey('raw', encode(env.BETTER_AUTH_SECRET), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return base64url(new Uint8Array(await crypto.subtle.sign('HMAC', key, encode(text))));
}
export async function ticketOf(env: CloudflareBindings, renderId: string, attempt: number): Promise<{ ticket: string; hash: string }> {
  const ticket = await secret(env, `cloud-ticket\n${renderId}\n${attempt}`);
  return { ticket, hash: await hashOf(ticket) };
}

type Attempt = typeof cloudAttempts.$inferSelect;
export interface At { render: Row & { by: string }; attempt: Attempt }
const live = (row: { render: Row; attempt: Attempt } | undefined): At => {
  if (!row || row.attempt.endedAt || row.render.endedAt || row.attempt.number !== row.render.attempt || row.render.by === null) throw over();
  return { ...row, render: { ...row.render, by: row.render.by } };
};
const found = async (db: Db, where: ReturnType<typeof eq>) => (await db.select({ render: cloudRenders, attempt: cloudAttempts }).from(cloudAttempts).innerJoin(cloudRenders, eq(cloudRenders.id, cloudAttempts.renderId)).where(where).limit(1))[0];

/** The attempt a pass belongs to, while it holds. `done`: for an answer to one that is over. */
export async function passed(db: Db, pass: string | undefined, done?: (row: { render: Row; attempt: Attempt }) => boolean): Promise<At | null> {
  const row = pass && /^[A-Za-z0-9_-]{43}$/.test(pass) ? await found(db, eq(cloudAttempts.passHash, await hashOf(pass))) : undefined;
  if (!row) throw new V2Error(401, 'unauthorized');
  if (done?.(row)) return null;
  const at = live(row), [holds] = await db.select({ yes: sql<boolean>`${cloudAttempts.seenAt} > clock_timestamp() - make_interval(secs => ${SILENT_S})` }).from(cloudAttempts).where(eq(cloudAttempts.ticketHash, at.attempt.ticketHash));
  // It asks for it anew, with the key it has.
  if (!holds?.yes) throw new V2Error(401, 'unauthorized');
  return at;
}
/** One step of the attempt, locked: whatever ended it meanwhile is seen here. */
const step = <T>(data: Data, { render: { id }, attempt: { number } }: At, work: (tx: Db, at: At) => Promise<T>) => data.tx(async (tx) => {
  await lockRender(tx, id);
  return work(tx, live(await found(tx, and(eq(cloudAttempts.renderId, id), eq(cloudAttempts.number, number))!)));
});

/** A ticket for a pass. It counts once the provider says that this machine runs, and for the first key that comes with it. */
export async function exchange(data: Data, env: CloudflareBindings, door: Door | null, { ticket, key, signature }: z.infer<typeof Machine.Exchange.Req>['body']) {
  if (!await signedBy(key, signature, exchangeMessage(ticket, key)).catch(() => false)) throw new V2Error(401, 'unauthorized');
  const row = await found(data.db, eq(cloudAttempts.ticketHash, await hashOf(ticket)));
  if (!row) throw new V2Error(401, 'unauthorized');
  const at = live(row), { render, attempt } = at;
  if (!attempt.startedAt) {
    // Until we know which machine we got, nobody is it.
    if (!door || !attempt.machineId || await door.look(attempt.machineId) !== 'running') throw new V2Error(409, 'not_yet');
  }
  const pass = await secret(env, `cloud-pass\n${render.id}\n${attempt.number}\n${key}`), passHash = await hashOf(pass);
  const mine = await step(data, at, async (tx, { render, attempt }) => {
    if (attempt.key !== null && attempt.key !== key) { await fail(tx, env, render, 'taken'); return false; }
    await tx.update(cloudAttempts).set({ key, passHash, startedAt: sql`coalesce(${cloudAttempts.startedAt}, clock_timestamp())`, seenAt: sql`clock_timestamp()` }).where(eq(cloudAttempts.ticketHash, attempt.ticketHash));
    return true;
  });
  if (!mine) { console.error('cloud: a second machine had a ticket', render.id); throw over(); }
  const [all] = await data.db.select({ files: sql<number>`count(*)::int`, bytes: sql<string>`coalesce(sum(${cloudRenderFiles.size}), 0)` }).from(cloudRenderFiles).where(eq(cloudRenderFiles.renderId, render.id));
  return { pass, holds: SILENT_S, engine: render.engine, manifest: render.manifest!, files: all!.files, bytes: Number(all!.bytes), seconds: render.seconds, room: render.room };
}

const PAGE = 5000;
export async function filesOf(db: Db, { render }: At, after?: string) {
  const files = await db.select({ sha256: cloudRenderFiles.sha256, size: cloudRenderFiles.size }).from(cloudRenderFiles)
    .where(and(eq(cloudRenderFiles.renderId, render.id), after === undefined ? undefined : gt(cloudRenderFiles.sha256, after))).orderBy(asc(cloudRenderFiles.sha256)).limit(PAGE + 1);
  return { files: files.slice(0, PAGE), more: files.length > PAGE };
}
/** Where one of the render's files is. One that was taken away since ends the render, by name. */
export async function openFile(data: Data, env: CloudflareBindings, at: At, sha256: string): Promise<{ key: string; size: number }> {
  const file = await fileFor(data.db, at.render.id, sha256);
  if (!file) throw new V2Error(404, 'not_found');
  if (file.key !== null) return { key: file.key, size: file.size };
  await step(data, at, (tx, { render }) => stop(tx, env, render, 'files_gone', [sha256]));
  throw over();
}

/** Further than its limit allows? */
export const tooSlow = sql<boolean>`coalesce(${cloudAttempts.drawnAt}, ${cloudAttempts.seenAt}) - ${cloudAttempts.drawingAt} > make_interval(secs => ${cloudRenders.seconds})`;
/** It is alive, and this far. */
export const alive = async (data: Data, env: CloudflareBindings, at: At, { stage, drawn }: z.infer<typeof Machine.Alive.Req>['body']): Promise<void> => {
  const goesOn = await step(data, at, async (tx, { render, attempt }) => {
    const now = sql`clock_timestamp()`, one = eq(cloudAttempts.ticketHash, attempt.ticketHash);
    await tx.update(cloudAttempts).set({ seenAt: now, ...stage !== 'fetching' && { drawingAt: sql`coalesce(${cloudAttempts.drawingAt}, ${now})` }, ...stage === 'checking' && { drawnAt: sql`coalesce(${cloudAttempts.drawnAt}, ${now})` } }).where(one);
    const [late] = await tx.select({ yes: tooSlow }).from(cloudAttempts).innerJoin(cloudRenders, eq(cloudRenders.id, cloudAttempts.renderId)).where(one);
    if (late?.yes) { await fail(tx, env, render, 'too_slow'); return false; }
    const state = stage === 'checking' || render.state === 'checking' ? 'checking' : stage === 'drawing' || render.state === 'drawing' ? 'drawing' : 'starting';
    await tx.update(cloudRenders).set({ state, drawn: Math.max(render.drawn, drawn) }).where(eq(cloudRenders.id, render.id));
    if (state !== render.state) changed({ you: render.by });
    return true;
  });
  if (!goesOn) throw over();
};

const place = ({ render, attempt }: At): Place => ({ projectId: null, workspaceId: render.workspaceId, as: 'member', render: { id: render.id, attempt: attempt.number } });
/** Its one video, whole or on its way. */
const video = async (db: Db, { render, attempt }: At) => (await db.select().from(cloudFiles).where(and(eq(cloudFiles.renderId, render.id), eq(cloudFiles.attempt, attempt.number))).limit(1))[0];
export async function startVideo(data: Data, buckets: Buckets, at: At, { sha, size }: z.infer<typeof Machine.UploadStart.Req>['body']) {
  if (size > at.render.room) throw new V2Error(413, 'too_large');
  const whole = await video(data.db, at);
  if (whole?.sha256 === sha) return { state: 'stored' as const };
  if (whole) throw new V2Error(409, 'changed');
  return startUpload(data, buckets, place(at), at.render.by, { kind: 'render', sha, size });
}
export const putVideo = (data: Data, buckets: Buckets, at: At, id: string, part: number, length: number, body: ReadableStream) => putPart(data, buckets, place(at), at.render.by, id, part, length, body);
export async function finishVideo(data: Data, buckets: Buckets, at: At, id: string) {
  return (await video(data.db, at))?.id === id ? { state: 'stored' as const } : finishUpload(data, buckets, place(at), at.render.by, id);
}

/** Its video is in, checked by the machine: the render is done, and paid for. The server hashed the bytes itself; that they are
    a film at all it sees from how they begin. */
export async function finish(data: Data, env: CloudflareBindings, at: At, uploadId: string): Promise<void> {
  const file = await video(data.db, at);
  if (file?.id !== uploadId) throw new V2Error(409, 'changed');
  const head = await env.MEDIA.get(file.key, { range: { offset: 4, length: 4 } }), film = head !== null && new TextDecoder().decode(await head.arrayBuffer()) === 'ftyp';
  await step(data, at, async (tx, { render }) => {
    if (render.state !== 'checking') throw new V2Error(409, 'changed');
    return film ? end(tx, env, render, { state: 'done', videoId: uploadId }) : fail(tx, env, render, 'broken');
  });
  if (!film) throw over();
}
/** It gave up. What it says of why is a code, and where, in shortened ids: only someone who has the project can tell what they are. */
export async function gaveUp(data: Data, env: CloudflareBindings, at: At, { reason, composition, layer, asset, frame }: z.infer<typeof Machine.Stop.Req>['body']): Promise<void> {
  if (reason === 'walls') console.error('cloud: a machine had no walls', at.render.id, at.attempt.machineId);
  await step(data, at, (tx, { render }) => fail(tx, env, render, reason, { composition: composition ?? null, layer: layer ?? null, asset: asset ?? null, frame: frame !== undefined && frame <= render.frames ? frame : null }));
}
