import { and, eq, inArray, isNull, or, sql } from 'drizzle-orm';
import type { Data } from './db/client';
import { abuseCounters, desktopAuth, notices, objectLeases, objects, personChallenges, personKeys, projects, workspaceActivity, workspaceInvites, workspaceMembers, workspaces } from './db/schema';
import { hasReleaseReference } from './objects/references';
import { dataFor } from './db/client';
import { sweepHolds } from './billing/ledger';
import { HELD_DAYS } from './people';
import { productionProblems } from './production';

const noLease = (sha: ReturnType<typeof sql>) => sql`not exists (
  select 1 from object_leases l where l.sha = ${sha} and l.expires_at > now()
)`;

export async function claimGcCandidates(data: Data, limit = 500): Promise<string[]> {
  const sha = sql`candidate.sha`;
  const rows = await data.db.update(objects).set({gcState:'claimed'})
    .where(sql`${objects.sha} in (
      select candidate.sha from objects candidate
      where candidate.gc_state = 'live' and candidate.last_seen_at < now() - interval '24 hours'
        and not ${hasReleaseReference(sha)} and ${noLease(sha)}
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
    const [row] = await tx.select({gcState:objects.gcState,referenced:sql<boolean>`${hasReleaseReference(sql`${objects.sha}`)}`,
      leased:sql<boolean>`exists (select 1 from object_leases l where l.sha = ${objects.sha} and l.expires_at > now())`})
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

/** Ends the hold on what was deleted: a project's row goes, and everything kept by it with it. A workspace loses its
    projects and people; its own row stays, because its billing records hang off it. A suspended one stays whole. */
export async function dropDeleted(data: Data): Promise<void> {
  const over = (deletedAt: typeof projects.deletedAt | typeof workspaces.deletedAt) => sql`${deletedAt} < now() - make_interval(days => ${HELD_DAYS})`;
  const gone = data.db.select({ id: workspaces.id }).from(workspaces).where(and(over(workspaces.deletedAt), isNull(workspaces.suspendedAt)));
  await data.db.delete(projects).where(and(isNull(projects.suspendedAt), or(over(projects.deletedAt), inArray(projects.workspaceId, gone))));
  for (const table of [workspaceInvites, workspaceActivity, workspaceMembers]) await data.db.delete(table).where(inArray(table.workspaceId, gone));
}

export async function runGc(data: Data, env: CloudflareBindings): Promise<void> {
  await sweepHolds(data.db);
  await data.db.delete(objectLeases).where(sql`${objectLeases.expiresAt} < now()`);
  await data.db.delete(desktopAuth).where(sql`${desktopAuth.expiresAt} < now() - interval '1 hour'`);
  await data.db.delete(abuseCounters).where(sql`${abuseCounters.windowStart} < now() - interval '2 days'`);
  await data.db.delete(personChallenges).where(sql`${personChallenges.expiresAt} < now() - interval '1 hour'`);
  // A Mac that asked and was never answered.
  await data.db.delete(personKeys).where(sql`${personKeys.usableAt} is null and ${personKeys.createdAt} < now() - interval '7 days'`);
  await data.db.delete(notices).where(sql`${notices.createdAt} < now() - interval '90 days'`);
  await dropDeleted(data);
  // Resume rows left claimed by an interrupted cron before claiming new work.
  const prior = await data.db.select({sha:objects.sha}).from(objects).where(sql`${objects.gcState} in ('claimed','deleting')`).limit(500);
  const claimed = [...prior.map(row => row.sha), ...await claimGcCandidates(data, 500-prior.length)];
  await sweepClaimed(data,env,claimed);
}

export async function gc(_event: ScheduledEvent, env: CloudflareBindings): Promise<void> {
  const problems = productionProblems(env);
  if (problems.length) { console.error('refusing to run: production misconfigured', problems.join(',')); return; }
  const data = dataFor(env);
  try { await runGc(data,env); } finally { await data.end(); }
}
