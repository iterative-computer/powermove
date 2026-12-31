import { and, eq, sql } from 'drizzle-orm';
import type { Data } from './db/client';
import { abuseCounters, desktopAuth, notices, objectLeases, objects, personChallenges, personKeys } from './db/schema';
import { hasReference } from './objects/references';
import { dataFor } from './db/client';
import { outer } from './db/list';
import { releaseCards } from './billing/cardholder';
import { sweepHolds } from './billing/ledger';
import { renewStorage } from './billing/storage';
import { runLapses } from './lapse';
import { tellingAfter } from './live';
import { doorOf } from './cloud/door';
import { tick } from './cloud/drive';
import { sweepStorage } from './sweep';
import { reconcileAll } from './billing/webhook';
import { refusal } from './mark';
import { keepNews } from './newsletter';
import { endLateRounds } from './reviews/round';

const SWEEP_MS = 5 * 60_000;
const noLease = (sha: ReturnType<typeof sql>) => sql`not exists (
  select 1 from object_leases l where l.sha = ${sha} and l.expires_at > now()
)`;

export async function claimGcCandidates(data: Data, limit = 500): Promise<string[]> {
  const sha = sql`candidate.sha`;
  const rows = await data.db.update(objects).set({gcState:'claimed'})
    .where(sql`${objects.sha} in (
      select candidate.sha from objects candidate
      where candidate.gc_state = 'live' and candidate.last_seen_at < now() - interval '24 hours'
        and not ${hasReference(sha)} and ${noLease(sha)}
      limit ${limit}
    )`).returning({sha:objects.sha});
  return rows.map(row => row.sha);
}

/**
 * Moves a claimed, unreferenced, unleased object to `deleting`; `true` when it is (or already was) there. Nothing
 * revives a `deleting` row: upload and presence refuse it and publish locks only `live` rows.
 */
export async function markDeleting(data: Data, sha: string): Promise<boolean> {
  return data.tx(async tx => {
    const [row] = await tx.select({gcState:objects.gcState,referenced:sql<boolean>`${hasReference(outer(objects.sha))}`,
      leased:sql<boolean>`not ${noLease(outer(objects.sha))}`})
      .from(objects).where(eq(objects.sha,sha)).for('update').limit(1);
    if (!row) return false;
    if (row.gcState === 'deleting') return true;
    if (row.gcState !== 'claimed') return false;
    if (row.referenced || row.leased) {
      await tx.update(objects).set({gcState:'live',lastSeenAt:new Date()}).where(eq(objects.sha,sha));
      return false;
    }
    await tx.update(objects).set({gcState:'deleting'}).where(eq(objects.sha,sha));
    return true;
  });
}

/**
 * Deletes a `deleting` object's bytes while holding its row lock, then the row. The lock binds the R2 delete to
 * that row: an overlapping sweep that already removed it finds no row and deletes nothing, and a re-upload (a new
 * `live` row) waits for this transaction, so its bytes always land after this delete.
 */
export async function deleteMarked(data: Data, env: CloudflareBindings, sha: string): Promise<void> {
  await data.tx(async tx => {
    const [row] = await tx.select({gcState:objects.gcState}).from(objects).where(eq(objects.sha,sha)).for('update').limit(1);
    if (row?.gcState !== 'deleting') return;
    await env.OBJECTS.delete(`objects/${sha}`);
    await tx.delete(objectLeases).where(and(eq(objectLeases.sha,sha),sql`${objectLeases.expiresAt} <= now()`));
    await tx.delete(objects).where(and(eq(objects.sha,sha),eq(objects.gcState,'deleting')));
  });
}

export async function sweepClaimed(data: Data, env: CloudflareBindings, shas: string[]): Promise<void> {
  for (const sha of shas) if (await markDeleting(data, sha)) await deleteMarked(data, env, sha);
}

export async function runGc(data: Data, env: CloudflareBindings): Promise<void> {
  await sweepHolds(data.db);
  await releaseCards(data, env);
  await reconcileAll(data, env);
  // Before anything stored goes: until now it was kept, and that is paid for.
  await renewStorage(data, env);
  await runLapses(data, env);
  await data.db.delete(objectLeases).where(sql`${objectLeases.expiresAt} < now()`);
  await data.db.delete(desktopAuth).where(sql`${desktopAuth.expiresAt} < now() - interval '1 hour'`);
  await data.db.delete(abuseCounters).where(sql`${abuseCounters.scope} not in ('news_upto', 'news_leave') and ${abuseCounters.windowStart} < now() - case when ${abuseCounters.scope} = 'email_lift_addr' then interval '31 days' else interval '2 days' end`);
  await data.db.delete(personChallenges).where(sql`${personChallenges.expiresAt} < now() - interval '1 hour'`);
  // A Mac that asked and was never answered.
  await data.db.delete(personKeys).where(sql`${personKeys.usableAt} is null and ${personKeys.createdAt} < now() - interval '7 days'`);
  await data.db.delete(notices).where(sql`${notices.createdAt} < now() - interval '90 days'`);
  // Its own driver does it every few seconds; this is for when that is gone.
  await tick(data, env, doorOf(env)).catch((error: unknown) => console.error('cloud: tick', (error as Error)?.name));
  // Before the objects: what workspaces let go of here is nobody's from then on.
  await sweepStorage(data, env);
  // A deleted project can leave thousands behind, so it goes on while there is time: a cron run may take fifteen minutes.
  for (const until = Date.now() + SWEEP_MS; Date.now() < until;) {
    // Resume rows left claimed by an interrupted cron before claiming new work.
    const prior = await data.db.select({sha:objects.sha}).from(objects).where(sql`${objects.gcState} in ('claimed','deleting')`).limit(500);
    const claimed = [...prior.map(row => row.sha), ...await claimGcCandidates(data, 500-prior.length)];
    await sweepClaimed(data,env,claimed);
    if (claimed.length < 500) break;
  }
  await endLateRounds(data);
  await keepNews(data.db, env);
}

export async function gc(_event: ScheduledEvent | null, env: CloudflareBindings): Promise<void> {
  const data = dataFor(env);
  try {
    const problems = await refusal(env, data);
    if (problems.length) throw new Error(`refusing to run: misconfigured ${problems.join(',')}`);
    await tellingAfter(env, () => dataFor(env), () => runGc(data,env));
  } finally { await data.end(); }
}
