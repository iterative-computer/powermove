/* What goes on with renders in the cloud when nobody asks: `tick`, run every few seconds while there is any (driver.ts), and
   by the scheduled run. All it knows is in the database, so it may stop anywhere, run twice at once, or not at all for
   days; the next one goes on from what is written down.

   An attempt is written down before the provider is asked for its machine, and asked for again under the same key while its
   answer is unknown. What the provider lists is then compared with what we know, both ways: a machine nobody here waits
   for is ended, and one of ours that is gone is given up. */
import { and, eq, isNull, sql } from 'drizzle-orm';
import type { CloudFailure } from '@powermove/registry/wire';
import type { Data, Db } from '../db/client';
import { rowsOf } from '../db/list';
import { cloudAttempts, cloudRenderFiles, cloudRenders } from '../db/schema';
import { workspacePlan } from '../billing/workspace-plan';
import { dropUpload } from '../media/uploads';
import type { Door } from './door';
import { missingFrom, sweepFiles } from './files';
import { SILENT_S, ticketOf, tooSlow } from './machine';
import { blockedOf, fail, lockRender, paused, spentToday, stop, type Row } from './renders';
import { settingsOf, type Settings } from './settings';

/** Seconds a machine may take until it asks for its pass, and to fetch and hand in besides what its bytes take at this rate. */
const START_S = 900, AROUND_S = 1800, BYTES_A_SECOND = 25e6;
/** Seconds until a provider that was full is asked again, and until an order that isn't in its list never came to it. */
const FULL_S = 60, UNKNOWN_S = 600;
const now = sql`clock_timestamp()`, ago = (seconds: number) => sql`clock_timestamp() - make_interval(secs => ${seconds})`;
export const keyOf = (renderId: string, attempt: number) => `${renderId}:${attempt}`;

type Verdict = Extract<CloudFailure['reason'], 'no_access' | 'expired' | 'too_slow'> | 'lost';
/** The open renders that can't go on, and why, by what is written down of them. `since`: from when on we would have heard. */
async function late(db: Db, since: Date, only?: string): Promise<{ id: string; verdict: Verdict }[]> {
  const heard = sql`greatest(coalesce(${cloudAttempts.seenAt}, ${cloudAttempts.orderedAt} + make_interval(secs => ${START_S - SILENT_S})), ${since.toISOString()}::timestamptz)`;
  const verdict = sql<Verdict | null>`case
    when not exists (select 1 from workspace_members m join workspaces w on w.id = m.workspace_id where w.id = ${cloudRenders.workspaceId} and m.user_id = ${cloudRenders.by} and w.deleted_at is null and w.suspended_at is null) then 'no_access'
    when ${cloudRenders.projectId} is not null and not exists (select 1 from projects p where p.id = ${cloudRenders.projectId} and p.workspace_id = ${cloudRenders.workspaceId} and p.deleted_at is null and p.suspended_at is null) then 'no_access'
    when ${cloudAttempts.number} is null then case when ${cloudRenders.expiresAt} < ${now} then 'expired' end
    when ${tooSlow} then 'too_slow'
    when ${cloudAttempts.endsAt} < ${now} or ${heard} < ${ago(SILENT_S)} then 'lost' end`;
  const rows = await db.select({ id: cloudRenders.id, verdict }).from(cloudRenders)
    .leftJoin(cloudAttempts, and(eq(cloudAttempts.renderId, cloudRenders.id), eq(cloudAttempts.number, cloudRenders.attempt), isNull(cloudAttempts.endedAt)))
    .where(and(isNull(cloudRenders.endedAt), only === undefined ? undefined : eq(cloudRenders.id, only)));
  return rows.flatMap(({ id, verdict }) => verdict ? [{ id, verdict }] : []);
}
/** What else stops a render that waits or is on a machine: a file its project had, an extension, or our build of its engine. */
async function stopped(db: Db, render: Row, settings: Settings | null): Promise<{ reason: CloudFailure['reason']; files?: string[] } | null> {
  if ((await blockedOf(db, render.workspaceId, render.extensions)).length) return { reason: 'extension_blocked' };
  if (render.state === 'preparing' || render.state === 'sending') return null;
  if (render.projectId !== null) {
    const files = await missingFrom(db, render.id);
    if (files.length) return { reason: 'files_gone', files };
  }
  return render.state === 'waiting' && settings?.on && !settings.engines[render.engine] ? { reason: 'version_off' } : null;
}
/** Locks an open render, and does `work` to it. */
const withOpen = (data: Data, id: string, work: (tx: Db, render: Row) => Promise<unknown>) => data.tx(async (tx) => {
  const render = await lockRender(tx, id);
  if (render && !render.endedAt) await work(tx, render);
});
/** One that fails is tried again next time, and keeps none of the others from their turn. */
async function safely<T>(items: readonly T[], work: (item: T) => Promise<unknown>): Promise<void> {
  for (const item of items) try { await work(item); } catch (error) { console.error('cloud', (error as Error)?.name, (error as Error)?.message); }
}

/** Gives the next render in line a machine, on paper: its attempt. Null when none may have one now. */
async function next(data: Data, env: CloudflareBindings, settings: Settings): Promise<string | null> {
  const { limits, machineNano } = settings;
  return data.tx(async (tx) => {
    // One at a time, so that no two are let past a limit together.
    await tx.execute(sql`select pg_advisory_xact_lock(hashtext('cloud-line'))`);
    const here = new Map(rowsOf<{ id: string; machines: number }>(await tx.execute(sql`select r.workspace_id as id, count(*)::int as machines from cloud_attempts a join cloud_renders r on r.id = a.render_id where a.gone_at is null group by 1`)).map(({ id, machines }) => [id, machines]));
    if ([...here.values()].reduce((sum, machines) => sum + machines, 0) >= limits.machines) return null;
    // As many of each workspace as it may have: a long line of one's is no longer than that for the others.
    const line = rowsOf<{ id: string; workspace_id: string }>(await tx.execute(sql`select id, workspace_id from (select id, workspace_id, ready_at, row_number() over (partition by workspace_id order by ready_at, id) as nth from cloud_renders
      where state = 'waiting' and expires_at > ${now} and (not_before is null or not_before < ${now})) l where nth <= ${limits.workspace} order by ready_at, id`));
    let left: number | undefined;
    for (const { id, workspace_id } of line) {
      if ((here.get(workspace_id) ?? 0) >= limits.workspace || await workspacePlan(tx, workspace_id) !== 'aero' || await paused(tx, workspace_id)) continue;
      const render = await lockRender(tx, id);
      if (render?.state !== 'waiting' || !settings.engines[render.engine]) continue;
      const [{ bytes }] = await tx.select({ bytes: sql<string>`coalesce(sum(${cloudRenderFiles.size}), 0)` }).from(cloudRenderFiles).where(eq(cloudRenderFiles.renderId, id)) as [{ bytes: string }];
      const seconds = Math.ceil(render.seconds + AROUND_S + (Number(bytes) + render.room) / BYTES_A_SECOND), most = seconds * machineNano;
      left ??= limits.dayNano - await spentToday(tx);
      if (most > left) { console.error('cloud: the day is spent'); return null; }
      if (most > limits.workspaceDayNano - await spentToday(tx, workspace_id)) continue;
      const number = render.attempt + 1;
      await tx.insert(cloudAttempts).values({ renderId: id, number, orderedAt: now, endsAt: sql`${now} + make_interval(secs => ${seconds})`, rate: machineNano, ticketHash: (await ticketOf(env, id, number)).hash });
      await tx.update(cloudRenders).set({ state: 'starting', attempt: number, notBefore: null }).where(eq(cloudRenders.id, id));
      return id;
    }
    return null;
  });
}
/** Asks the provider for the machines of attempts it hasn't named one for. */
async function order(data: Data, env: CloudflareBindings, door: Door, settings: Settings): Promise<void> {
  const wanted = await data.db.select({ render: cloudRenders, attempt: cloudAttempts, left: sql<number>`extract(epoch from ${cloudAttempts.endsAt} - ${now})::float8` }).from(cloudAttempts).innerJoin(cloudRenders, eq(cloudRenders.id, cloudAttempts.renderId))
    .where(and(isNull(cloudAttempts.machineId), isNull(cloudAttempts.endedAt)));
  await safely(wanted, async ({ render: { id, engine }, attempt: { number }, left }) => {
    const image = settings.engines[engine];
    if (!image || left <= 0) return;
    const maxMinutes = Math.ceil(left / 60) + 1, { ticket } = await ticketOf(env, id, number), this_ = and(eq(cloudAttempts.renderId, id), eq(cloudAttempts.number, number), isNull(cloudAttempts.machineId));
    const made = await door.start({ key: keyOf(id, number), image, order: { ticket, origin: env.APP_ORIGIN }, maxMinutes, deleteAfterSeconds: (maxMinutes + 10) * 60 });
    if (made !== 'full') { await data.db.update(cloudAttempts).set({ machineId: made.id }).where(this_); return; }
    // No machine came of it, so it was no try.
    await data.tx(async (tx) => {
      const render = await lockRender(tx, id), [gone] = await tx.delete(cloudAttempts).where(this_).returning({ endedAt: cloudAttempts.endedAt });
      if (gone && !gone.endedAt && render) await tx.update(cloudRenders).set({ state: 'waiting', notBefore: sql`${now} + make_interval(secs => ${FULL_S})` }).where(eq(cloudRenders.id, id));
    });
  });
}

/** Compares the provider's machines with our attempts. */
async function compare(data: Data, env: CloudflareBindings, door: Door): Promise<void> {
  const { db } = data;
  // The list first: whoever orders one meanwhile has written it down by the time we look.
  const listed = await door.list(), ids = new Set(listed.map(({ id }) => id)), byKey = new Map(listed.flatMap(({ id, key }) => key ? [[key, id] as const] : []));
  const here = await db.select({ renderId: cloudAttempts.renderId, number: cloudAttempts.number, machineId: cloudAttempts.machineId, ended: sql<boolean>`${cloudAttempts.endedAt} is not null`, old: sql<boolean>`${cloudAttempts.endedAt} < ${ago(UNKNOWN_S)}` }).from(cloudAttempts).where(isNull(cloudAttempts.goneAt));
  const ours = new Set<string>();
  await safely(here, async ({ renderId, number, machineId, ended, old }) => {
    const one = and(eq(cloudAttempts.renderId, renderId), eq(cloudAttempts.number, number)), id = machineId ?? byKey.get(keyOf(renderId, number));
    const gone = () => db.update(cloudAttempts).set({ goneAt: now }).where(and(one, isNull(cloudAttempts.goneAt)));
    if (id === undefined) { if (old) await gone(); return; }
    ours.add(id);
    if (machineId === null) await db.update(cloudAttempts).set({ machineId: id }).where(and(one, isNull(cloudAttempts.machineId)));
    if (ids.has(id)) { if (ended) await door.end(id); return; }
    // One that isn't listed may only be too new for it.
    if (await door.look(id) !== 'gone') { if (ended) await door.end(id); return; }
    await gone();
    if (!ended) await withOpen(data, renderId, async (tx, render) => { if (render.attempt === number) await fail(tx, env, render, 'lost'); });
  });
  const nobodys = listed.filter(({ id }) => !ours.has(id));
  if (nobodys.length) console.error('cloud: ended machines of no render', nobodys.map(({ id }) => id).join(' '));
  await safely(nobodys, ({ id }) => door.end(id));
}

/** Goes on with every render, and answers with how long the next time may wait (ms), or null when there is nothing to come
    back for. `since`: from when on this has run without a break, since until then nobody could be heard. */
export async function tick(data: Data, env: CloudflareBindings, door: Door | null, since = new Date()): Promise<number | null> {
  const { db } = data, settings = settingsOf(env);
  await safely(await late(db, since), ({ id }) => withOpen(data, id, async (tx, render) => {
    // Asked again under its lock: it may have got on.
    const verdict = (await late(tx, since, id))[0]?.verdict;
    if (verdict === 'too_slow' || verdict === 'lost') await fail(tx, env, render, verdict);
    else if (verdict) await stop(tx, env, render, verdict);
  }));
  await safely(await db.select().from(cloudRenders).where(isNull(cloudRenders.endedAt)), async (render) => {
    if (await stopped(db, render, settings)) await withOpen(data, render.id, async (tx, open) => {
      const why = await stopped(tx, open, settings);
      if (why) await stop(tx, env, open, why.reason, why.files);
    });
  });
  if (door) {
    if (settings) {
      if (settings.on) while (await next(data, env, settings)) { /* the next */ }
      await order(data, env, door, settings);
    }
    await safely([door], (door) => compare(data, env, door));
  }
  const over = rowsOf<{ id: string; key: string; multipart_id: string }>(await db.execute(sql`select id, key, multipart_id from uploads where render_id is not null and expires_at < now() order by expires_at limit 200`));
  await safely(over, ({ id, key, multipart_id }) => dropUpload(data, env.MEDIA, { id, key, multipartId: multipart_id }, sql`expires_at < now()`));
  const more = await sweepFiles(data, env.MEDIA) || over.length === 200;
  const [left] = rowsOf<{ machines: boolean; waiting: boolean; open: boolean }>(await db.execute(sql`select exists (select 1 from cloud_attempts where gone_at is null) as machines, exists (select 1 from cloud_renders where state = 'waiting') as waiting, exists (select 1 from cloud_renders where ended_at is null) or exists (select 1 from cloud_files where by is null and leased_until > now()) as open`));
  return more ? 1000 : left!.machines ? 5000 : left!.waiting ? 15_000 : left!.open ? 600_000 : null;
}
