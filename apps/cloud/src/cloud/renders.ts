/* A render in Powermove Cloud, from the press to its end (wire/cloud-renders.ts says what the app sees of it).

   Its row is the one lock on it: every step takes it first (`lockRender`), looks at the state, and moves on or doesn't. It
   ends in one place (`end`), and in that transaction its machine loses its pass, its money is settled, its room is free
   again and its files begin to go. So whatever comes twice, late or from two sides at once finds it ended. Machines
   themselves are ended afterwards, by the driver (drive.ts): the provider is never asked with a lock held.

   The clock is the database's. No figure of the app or of a machine decides what is paid or how long one may draw. */
import { and, desc, eq, isNull, sql } from 'drizzle-orm';
import { ApiError, type CloudFailure, type CloudRender, type CloudRenders, type CloudPrice } from '@powermove/registry/wire';
import type { z } from 'zod';
import { memberOf, notFound, ownerOf, projectAccess, type Caller } from '../access';
import { creditUnit } from '../aero/pricing';
import { lockStorage } from '../billing/storage';
import { workspacePlan } from '../billing/workspace-plan';
import { user } from '../db/auth-schema';
import type { Data, Db } from '../db/client';
import { rowsOf } from '../db/list';
import { cloudAttempts, cloudFiles, cloudRenderFiles, cloudRenders, moderationLog, uploads, workspaces, type CloudOutcome } from '../db/schema';
import { changed } from '../live';
import { tell } from '../people';
import { admit } from '../storage';
import { blockedTrees } from '../sync/blocks';
import { V2Error } from '../v2-error';
import { missingFrom, nameFiles, offCloud, refuseOffCloud, VIDEO_DAYS } from './files';
import { holdFor, payBack, settle } from './money';
import { failure, offered, priceOf, settingsOf, unavailable, type Priced, type Settings } from './settings';

export type Row = typeof cloudRenders.$inferSelect;
type State = Row['state'];
type Asked = z.infer<typeof CloudRenders.Start.Req>['body'];
/** Days a render waits for its files after the last word of them, and at most; and for a machine. */
const SEND_DAYS = 3, SEND_MOST_DAYS = 7, WAIT_DAYS = 1;
export const waitUntil = sql`clock_timestamp() + ${sql.raw(`interval '${WAIT_DAYS} days'`)}`;
const sendUntil = sql`least(clock_timestamp() + ${sql.raw(`interval '${SEND_DAYS} days'`)}, ${cloudRenders.askedAt} + ${sql.raw(`interval '${SEND_MOST_DAYS} days'`)})`;
const TAKING: State[] = ['preparing', 'sending'];
const ON_A_MACHINE: State[] = ['starting', 'drawing', 'checking'];

/** Locks a render. Its person's account first: closing that takes them in this order too. */
export async function lockRender(tx: Db, id: string): Promise<Row | null> {
  await tx.execute(sql`select 1 from "user" where id = (select by from cloud_renders where id = ${id}::uuid) for key share`);
  const [row] = await tx.select().from(cloudRenders).where(eq(cloudRenders.id, id)).for('update');
  return row ?? null;
}
/** The caller's own render, while they are in its workspace. For anyone else there is none. */
export async function mine(db: Db, caller: Caller, id: string): Promise<Row & { by: string }> {
  const [row] = await db.select().from(cloudRenders).where(and(eq(cloudRenders.id, id), eq(cloudRenders.by, caller.userId))).limit(1);
  if (!row) throw notFound();
  await memberOf(db, caller, row.workspaceId);
  return { ...row, by: caller.userId };
}
/** As `mine`, locked for a step in it. */
async function lockMine(tx: Db, caller: Caller, id: string): Promise<Row & { by: string }> {
  await mine(tx, caller, id);
  const row = await lockRender(tx, id);
  if (row?.by !== caller.userId) throw notFound();
  return { ...row, by: caller.userId };
}

/** Whose the render is to be, or a refusal: only members ask, and a shared project's belongs to its workspace. */
async function payer(db: Db, caller: Caller, { workspaceId, projectId }: Pick<Asked, 'workspaceId' | 'projectId'>, hold?: true): Promise<void> {
  const project = projectId === null ? null : await projectAccess(db, caller, projectId, { hold });
  if (project?.as === 'guest') throw new V2Error(403, 'members_only');
  if (project && project.workspaceId !== workspaceId) throw new V2Error(409, 'other_workspace');
  if (!project) await memberOf(db, caller, workspaceId, { hold });
  if (await workspacePlan(db, workspaceId) !== 'aero') throw new V2Error(402, 'plan_required');
}

/** What machines cost us today (UTC), for all or for one workspace: by our clock until each was gone, and for one that is
    still here all that it may still cost. */
export async function spentToday(db: Db, workspaceId?: string): Promise<number> {
  const [row] = rowsOf<{ nano: string }>(await db.execute(sql`select coalesce(sum(a.rate * extract(epoch from coalesce(a.gone_at, greatest(a.ends_at, now())) - a.ordered_at)), 0) as nano from cloud_attempts a ${workspaceId ? sql`join cloud_renders r on r.id = a.render_id and r.workspace_id = ${workspaceId}::uuid` : sql``}
    where a.ordered_at >= date_trunc('day', now() at time zone 'UTC') at time zone 'UTC' or a.gone_at is null`));
  return Number(row!.nano);
}

/** Of a workspace's, what we wrote down last: that Cloud pauses for it, or that a person of ours has looked. */
const lastLook = async (db: Db, workspaceId: string) => (await db.select({ action: moderationLog.action, at: moderationLog.createdAt }).from(moderationLog)
  .where(and(eq(moderationLog.workspaceId, workspaceId), sql`${moderationLog.action} in ('cloud_paused', 'cloud_looked')`)).orderBy(desc(moderationLog.createdAt)).limit(1))[0];
export const paused = async (db: Db, workspaceId: string) => (await lastLook(db, workspaceId))?.action === 'cloud_paused';
/** An attempt that came to nothing by what was drawn. The first one that is lost is bad luck; a second of the same render isn't. */
const THEIRS = sql`(a.outcome in ('folder', 'cannot_draw', 'missing', 'memory', 'disk', 'shader', 'broken', 'crashed', 'too_slow') or a.outcome = 'lost' and a.number > 1 and a.drawing_at is not null)`;
/** Pauses Cloud for a workspace whose renders took more of our machines for nothing than they may, until we have looked. What
    failed while others failed too is our fault. */
async function pauseIfWasted(tx: Db, workspaceId: string, { seconds, together }: Settings['free']): Promise<void> {
  const last = await lastLook(tx, workspaceId);
  if (last?.action === 'cloud_paused') return;
  const [row] = rowsOf<{ seconds: string }>(await tx.execute(sql`select coalesce(sum(extract(epoch from a.ended_at - a.ordered_at) - a.paid_ms / 1000.0), 0) as seconds from cloud_attempts a join cloud_renders r on r.id = a.render_id
    where r.workspace_id = ${workspaceId}::uuid and a.ended_at > greatest(clock_timestamp() - interval '30 days', ${last?.at.toISOString() ?? null}::timestamptz) and (a.outcome in ('cancelled', 'stopped') or ${THEIRS}
      and (select count(distinct o.workspace_id) from cloud_attempts b join cloud_renders o on o.id = b.render_id where b.ended_at between a.ended_at - interval '1 hour' and a.ended_at + interval '1 hour' and b.outcome not in ('done', 'cancelled', 'stopped')) < ${together})`));
  if (Number(row!.seconds) <= seconds) return;
  await tx.insert(moderationLog).values({ workspaceId, action: 'cloud_paused', reason: `${Math.round(Number(row!.seconds))} s of machines for nothing`, actor: 'cloud' });
  console.error('cloud: paused', workspaceId);
}

/** What this render would cost now, or why it isn't rendered. */
async function priced(db: Db, env: CloudflareBindings, { workspaceId, engine, settings, weight }: Pick<Asked, 'workspaceId' | 'engine' | 'settings' | 'weight'>): Promise<Priced & { unit: number; settings: Settings }> {
  const now = offered(env, engine);
  if (await paused(db, workspaceId)) throw new V2Error(403, 'cloud_paused');
  if (await spentToday(db) >= now.limits.dayNano || await spentToday(db, workspaceId) >= now.limits.workspaceDayNano) throw unavailable('busy');
  // How much longer than we thought the workspace's last ones took. One that was stopped for it took at least as long.
  const [before] = rowsOf<{ slower: string | null }>(await db.execute(sql`select max(least(5, l.drew / l.expected)) as slower from (select r.expected, extract(epoch from coalesce(a.drawn_at, a.ended_at) - a.drawing_at) as drew
    from cloud_renders r join cloud_attempts a on a.render_id = r.id and a.number = r.attempt where r.workspace_id = ${workspaceId}::uuid and a.outcome in ('done', 'too_slow') and a.drawing_at is not null order by r.asked_at desc limit 10) l`));
  return { ...priceOf(now, settings, weight.frameMicros, Math.max(1, Number(before?.slower ?? 1))), unit: now.unit, settings: now };
}
const quoted = ({ maximumNano, seconds, room, unit }: Priced & { unit: number }): CloudPrice => ({ maximum: maximumNano / unit, seconds, room });
export async function price(db: Db, env: CloudflareBindings, caller: Caller, asked: Pick<Asked, 'workspaceId' | 'projectId' | 'engine' | 'settings' | 'weight'>): Promise<CloudPrice> {
  await payer(db, caller, asked);
  return quoted(await priced(db, env, asked));
}

/** The press. `yes` asks for the person's own signature, once everything that can be refused without it was. */
export async function start(data: Data, env: CloudflareBindings, caller: Caller, asked: Asked, yes: () => Promise<unknown>): Promise<CloudRender> {
  const { db } = data, { id, workspaceId, projectId } = asked, { userId } = caller;
  const before = async (tx: Db) => {
    const [row] = await tx.select().from(cloudRenders).where(eq(cloudRenders.id, id)).limit(1);
    if (row && (row.by !== userId || row.workspaceId !== workspaceId)) throw notFound();
    return row !== undefined;
  };
  if (await before(db)) return read(db, env, caller, id);
  await payer(db, caller, asked);
  const now = await priced(db, env, asked), { unit, settings: { limits, version, drawnNano } } = now;
  if (now.maximumNano !== asked.maximum * unit) throw new V2Error(409, 'price_changed', undefined, undefined, { price: quoted(now) });
  if (asked.offCloud.length) {
    const [at] = await db.select().from(workspaces).where(eq(workspaces.id, workspaceId)).limit(1);
    if (at!.proxiesOnly && !at!.cloudOriginals) throw offCloud(asked.offCloud);
  }
  await refuseBlocked(db, workspaceId, asked.extensions);
  await yes();
  await data.tx(async (tx) => {
    await payer(tx, caller, asked, true);
    await lockStorage(tx, workspaceId);
    // Pressed twice at once: the second finds the first, before it is asked for room or money of its own.
    if (await before(tx)) return;
    await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`cloud-person:${userId}`}))`);
    if (await tx.$count(cloudRenders, and(eq(cloudRenders.by, userId), isNull(cloudRenders.endedAt))) >= limits.person) throw new V2Error(409, 'limit_reached', undefined, 'cloudRenders');
    await admit(tx, { projectId: null, workspaceId, as: 'member', render: { id, attempt: null } }, userId, { bytes: now.room, back: 0 });
    const { comp, commit, documentId, engine, extensions, settings } = asked;
    await tx.insert(cloudRenders).values({ id, workspaceId, projectId, by: userId, documentId, commit, comp, engine, settings, extensions, offCloud: [...new Set(asked.offCloud)], maximumNano: now.maximumNano, rate: drawnNano, seconds: now.seconds, expected: now.expected, frames: now.frames, room: now.room, expiresAt: sql`clock_timestamp() + ${sql.raw(`interval '${SEND_DAYS} days'`)}` });
    await holdFor(tx, { id, workspaceId, by: userId, maximumNano: now.maximumNano, engine }, unit, version);
  });
  return read(db, env, caller, id);
}
/** Those of a render's extensions that its workspace blocks. */
export async function blockedOf(db: Db, workspaceId: string, extensions: Row['extensions']): Promise<string[]> {
  if (!extensions.some((one) => 'tree' in one)) return [];
  const blocked = await blockedTrees(db, workspaceId);
  return extensions.flatMap((one) => 'tree' in one && blocked.has(one.tree) ? [one.id] : []);
}
async function refuseBlocked(db: Db, workspaceId: string, extensions: Row['extensions']): Promise<void> {
  const blocked = await blockedOf(db, workspaceId, extensions);
  if (blocked.length) throw new V2Error(409, 'extension_blocked', undefined, undefined, { extensions: blocked });
}

/** One step of the render's person, or `changed` when it is past it. */
const step = <T>(data: Data, caller: Caller, id: string, work: (tx: Db, render: Row & { by: string }) => Promise<T>) => data.tx(async (tx) => work(tx, await lockMine(tx, caller, id)));
export const files = (data: Data, caller: Caller, id: string, { files, again }: z.infer<typeof CloudRenders.Files.Req>['body']): Promise<string[]> => step(data, caller, id, async (tx, render) => {
  if (!TAKING.includes(render.state)) throw new V2Error(409, 'changed');
  const missing = await nameFiles(tx, render, files, again);
  await tx.update(cloudRenders).set({ state: 'sending', expiresAt: sendUntil }).where(eq(cloudRenders.id, id));
  return missing;
});
export const ready = (data: Data, caller: Caller, id: string, { manifest, files }: z.infer<typeof CloudRenders.Ready.Req>['body']): Promise<void> => step(data, caller, id, async (tx, render) => {
  if (render.manifest === manifest && !TAKING.includes(render.state)) return;
  if (render.state !== 'sending') throw new V2Error(409, 'changed');
  const [named] = await tx.select({ files: sql<number>`count(*)::int`, manifest: sql<boolean>`coalesce(bool_or(${cloudRenderFiles.sha256} = ${manifest}), false)` }).from(cloudRenderFiles).where(eq(cloudRenderFiles.renderId, id));
  if (named!.files !== files || !named!.manifest) throw new V2Error(400, 'bad_request');
  await refuseOffCloud(tx, id);
  const missing = await missingFrom(tx, id);
  if (missing.length) throw new V2Error(422, 'files_missing', undefined, undefined, { files: missing });
  await tx.update(cloudRenders).set({ state: 'waiting', manifest, readyAt: sql`clock_timestamp()`, expiresAt: waitUntil }).where(eq(cloudRenders.id, id));
});
export const cancel = (data: Data, env: CloudflareBindings, caller: Caller, id: string): Promise<void> => step(data, caller, id, async (tx, render) => {
  if (render.state === 'cancelled') return;
  if (render.endedAt) throw new V2Error(409, 'changed');
  await end(tx, env, render, { state: 'cancelled' });
});
/** Their word that the video is no good: it is deleted, and what it cost comes back. After a few of those, we look first. */
export const broken = (data: Data, env: CloudflareBindings, caller: Caller, id: string): Promise<void> => step(data, caller, id, async (tx, render) => {
  if (render.broken) return;
  if (render.state !== 'done' || !render.videoId) throw new V2Error(409, 'changed');
  const { workspaceId } = render, settings = settingsOf(env);
  // One at a time in the workspace, so that several at once are counted.
  await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`cloud-payback:${workspaceId}`}))`);
  const looked = await lastLook(tx, workspaceId);
  const given = await tx.$count(cloudRenders, and(eq(cloudRenders.workspaceId, workspaceId), eq(cloudRenders.broken, 'paid_back'), sql`${cloudRenders.brokenAt} > greatest(clock_timestamp() - interval '30 days', ${looked?.action === 'cloud_looked' ? looked.at.toISOString() : null}::timestamptz)`));
  if (settings && given < settings.free.paybacks) await giveBack(tx, env, render);
  else await tx.update(cloudRenders).set({ broken: 'looking', brokenAt: sql`clock_timestamp()` }).where(eq(cloudRenders.id, id));
});
/** Pays a finished render back, and deletes its video. */
async function giveBack(tx: Db, env: CloudflareBindings, { id, workspaceId }: Row): Promise<void> {
  await payBack(tx, id, workspaceId, creditUnit(env));
  await tx.update(cloudFiles).set({ leasedUntil: sql`now()` }).where(and(eq(cloudFiles.renderId, id), sql`${cloudFiles.attempt} is not null`));
  await tx.update(cloudRenders).set({ broken: 'paid_back', brokenAt: sql`clock_timestamp()`, videoId: null }).where(eq(cloudRenders.id, id));
}
/** What waits for one of us: the workspaces Cloud pauses for, and the claims. */
export async function waitingForUs(data: Data, env: CloudflareBindings) {
  const { db } = data, unit = creditUnit(env);
  const paused = rowsOf<{ id: string; name: string; at: string; reason: string }>(await db.execute(sql`select w.id, w.name, l.created_at as at, l.reason from (select distinct on (workspace_id) * from moderation_log where action in ('cloud_paused', 'cloud_looked') and workspace_id is not null order by workspace_id, created_at desc) l
    join workspaces w on w.id = l.workspace_id where l.action = 'cloud_paused' order by l.created_at limit 100`));
  const claims = await db.select({ id: cloudRenders.id, workspace: { id: workspaces.id, name: workspaces.name }, by: { id: user.id, email: user.email, name: user.name }, at: cloudRenders.brokenAt, nano: cloudRenders.costNano }).from(cloudRenders)
    .innerJoin(workspaces, eq(workspaces.id, cloudRenders.workspaceId)).leftJoin(user, eq(user.id, cloudRenders.by)).where(eq(cloudRenders.broken, 'looking')).orderBy(cloudRenders.brokenAt).limit(100);
  return {
    paused: paused.map(({ id, name, at, reason }) => ({ workspace: { id, name }, at: new Date(at).toISOString(), reason })),
    claims: claims.map(({ nano, at, ...claim }) => ({ ...claim, at: at!.toISOString(), cost: unit ? (nano ?? 0) / unit : 0 })),
  };
}
/** What one of us decided about a claim. */
export const decide = (data: Data, env: CloudflareBindings, admin: string, id: string, pay: boolean, reason: string): Promise<void> => data.tx(async (tx) => {
  const render = await lockRender(tx, id);
  if (!render) throw new ApiError({ error: 'not_found' });
  if (render.broken === (pay ? 'paid_back' : 'refused')) return;
  if (render.broken !== 'looking') throw new ApiError({ error: 'bad_request', detail: 'This render waits for no answer.' });
  if (pay) await giveBack(tx, env, render);
  else await tx.update(cloudRenders).set({ broken: 'refused' }).where(eq(cloudRenders.id, id));
  await tx.insert(moderationLog).values({ workspaceId: render.workspaceId, action: pay ? 'cloud_paid_back' : 'cloud_refused', reason, actor: admin });
  if (render.by) changed({ you: render.by });
});

/** What one more try on a new machine may help: trouble of the machine, or of ours. */
const AGAIN: CloudOutcome[] = ['lost', 'taken', 'walls', 'broken', 'crashed'];
/** Ends the newest attempt, if it goes on, and answers with how long it drew for (ms). */
async function endAttempt(tx: Db, render: Row, outcome: CloudOutcome): Promise<number> {
  // A cancelled one drew until its last sign of life; one whose video is in, until it began to check that.
  const [attempt] = rowsOf<{ drew: string | null }>(await tx.execute(sql`update cloud_attempts set ended_at = clock_timestamp(), outcome = ${outcome}
    where render_id = ${render.id}::uuid and number = ${render.attempt} and ended_at is null returning greatest(0, extract(epoch from coalesce(drawn_at, ${outcome === 'cancelled' ? sql`seen_at` : sql`clock_timestamp()`}) - drawing_at) * 1000) as drew`));
  // Its half a video goes, or a whole one that nobody took.
  await tx.update(uploads).set({ expiresAt: new Date(0) }).where(and(eq(uploads.renderId, render.id), sql`${uploads.attempt} is not null`));
  return Math.round(Number(attempt?.drew ?? 0));
}
/** The attempt came to nothing: another, or the end. */
export async function fail(tx: Db, env: CloudflareBindings, render: Row, outcome: Exclude<CloudOutcome, 'done' | 'cancelled' | 'stopped'>, detail: Partial<CloudFailure> = {}): Promise<void> {
  if (AGAIN.includes(outcome) && await tx.$count(cloudAttempts, eq(cloudAttempts.renderId, render.id)) < 2) {
    await endAttempt(tx, render, outcome);
    await tx.update(cloudFiles).set({ leasedUntil: sql`now()` }).where(and(eq(cloudFiles.renderId, render.id), sql`${cloudFiles.attempt} is not null`));
    await tx.update(cloudRenders).set({ state: 'waiting', drawn: 0, expiresAt: waitUntil }).where(eq(cloudRenders.id, render.id));
    if (render.by) changed({ you: render.by });
    const settings = settingsOf(env);
    if (settings) await pauseIfWasted(tx, render.workspaceId, settings.free);
    return;
  }
  await end(tx, env, render, { state: 'failed', outcome, failure: failure(outcome === 'lost' || outcome === 'taken' || outcome === 'walls' ? 'ours' : outcome, detail) });
}
type End = { state: 'done'; videoId: string } | { state: 'cancelled' } | { state: 'failed'; failure: CloudFailure; /** Of the attempt that goes on. */ outcome: CloudOutcome };
/** The end of a render that is locked, and open. Only a video that is in, or its person's own cancel, costs anything. */
export async function end(tx: Db, env: CloudflareBindings, render: Row, to: End): Promise<void> {
  const { id, workspaceId, by } = render, video = to.state === 'done' ? to.videoId : null;
  const drawnMs = await endAttempt(tx, render, to.state === 'failed' ? to.outcome : to.state), pays = to.state !== 'failed';
  const costNano = pays ? Math.min(render.maximumNano, Math.ceil(drawnMs * render.rate / 1000)) : 0;
  await tx.update(cloudAttempts).set({ paidMs: pays ? drawnMs : 0 }).where(and(eq(cloudAttempts.renderId, id), eq(cloudAttempts.number, render.attempt)));
  await tx.update(cloudRenders).set({ state: to.state, endedAt: sql`clock_timestamp()`, drawnMs: pays ? drawnMs : 0, costNano, failure: to.state === 'failed' ? to.failure : null, videoId: video, ...video && { drawn: 1000 } }).where(eq(cloudRenders.id, id));
  await settle(tx, id, workspaceId, costNano, creditUnit(env));
  await tx.update(uploads).set({ expiresAt: new Date(0) }).where(eq(uploads.renderId, id));
  // What was sent for this one alone goes at once, and so does a video that isn't its own.
  await tx.update(cloudFiles).set({ leasedUntil: sql`case when ${cloudFiles.id} is not distinct from ${video}::uuid then now() + ${sql.raw(`interval '${VIDEO_DAYS} days'`)} else now() end` }).where(eq(cloudFiles.renderId, id));
  const settings = settingsOf(env);
  if (settings && render.attempt) await pauseIfWasted(tx, workspaceId, settings.free);
  if (!by) return;
  changed({ you: by });
  if (to.state !== 'cancelled') await tell(tx, [by], to.state === 'done' ? 'cloud_render_done' : 'cloud_render_failed', { cloudRender: { id } });
}
/** As `end`, for one that can't go on, whatever a machine makes of it. */
export const stop = (tx: Db, env: CloudflareBindings, render: Row, reason: CloudFailure['reason'], files: string[] = []) => end(tx, env, render, { state: 'failed', outcome: 'stopped', failure: failure(reason, { files: files.slice(0, 100) }) });

async function dtos(db: Db, env: CloudflareBindings, rows: Row[]): Promise<CloudRender[]> {
  const unit = creditUnit(env);
  if (unit === null) throw unavailable('off');
  const videos = new Map(rows.some(({ videoId }) => videoId) ? (await db.select().from(cloudFiles).where(sql`${cloudFiles.id} in (select video_id from cloud_renders where id in (select jsonb_array_elements_text(${JSON.stringify(rows.map(({ id }) => id))}::jsonb)::uuid)) and ${cloudFiles.leasedUntil} > now()`)).map((file) => [file.id, file]) : []);
  const line = rows.some(({ state }) => state === 'waiting') ? (await db.select({ id: cloudRenders.id }).from(cloudRenders).where(eq(cloudRenders.state, 'waiting')).orderBy(cloudRenders.readyAt, cloudRenders.id)).map(({ id }) => id) : [];
  return rows.map((row) => {
    const { id, workspaceId, projectId, engine, settings, documentId, commit, comp, extensions, state, drawn, offCloud, failure, broken } = row, video = row.videoId && videos.get(row.videoId);
    return {
      id, workspaceId, projectId, engine, settings, documentId, commit, comp, extensions, state, drawn, offCloud, failure, broken, askedAt: row.askedAt.toISOString(), endedAt: row.endedAt?.toISOString() ?? null,
      expiresAt: row.endedAt || ON_A_MACHINE.includes(state) ? null : row.expiresAt.toISOString(), maximum: Math.round(row.maximumNano / unit), cost: row.costNano === null ? null : Math.ceil(row.costNano / unit),
      ahead: state === 'waiting' ? Math.max(0, line.indexOf(id)) : null, video: video ? { sha256: video.sha256, size: video.size, keptUntil: video.leasedUntil.toISOString() } : null,
    };
  });
}
export const read = async (db: Db, env: CloudflareBindings, caller: Caller, id: string): Promise<CloudRender> => (await dtos(db, env, [await mine(db, caller, id)]))[0]!;
export async function listMine(db: Db, env: CloudflareBindings, caller: Caller, workspaceId: string): Promise<CloudRender[]> {
  await memberOf(db, caller, workspaceId);
  return dtos(db, env, await db.select().from(cloudRenders).where(and(eq(cloudRenders.workspaceId, workspaceId), eq(cloudRenders.by, caller.userId))).orderBy(desc(cloudRenders.askedAt), desc(cloudRenders.id)).limit(100));
}
/** For the workspace's owners: that there were renders, who asked, how large they were and what they cost. */
export async function overview(db: Db, env: CloudflareBindings, caller: Caller, workspaceId: string) {
  await ownerOf(db, caller, workspaceId);
  const unit = creditUnit(env);
  if (unit === null) throw unavailable('off');
  const rows = await db.select({ render: cloudRenders, bytes: cloudFiles.size }).from(cloudRenders).leftJoin(cloudFiles, eq(cloudFiles.id, cloudRenders.videoId)).where(eq(cloudRenders.workspaceId, workspaceId)).orderBy(desc(cloudRenders.askedAt), desc(cloudRenders.id)).limit(500);
  return rows.map(({ render, bytes }) => ({ id: render.id, by: render.by, state: render.state, askedAt: render.askedAt.toISOString(), endedAt: render.endedAt?.toISOString() ?? null, width: render.settings.size.width, height: render.settings.size.height, frames: render.frames, bytes, cost: render.costNano === null ? null : Math.ceil(render.costNano / unit), paidBack: render.broken === 'paid_back' }));
}
