/* The other cuts of a project, beside Main: made from a version it has, taken away, and put back for as long as anything
   that was deleted. A branch is only a name for its newest version: its versions are the project's like any, and everything
   they use is shared with the rest. Moving one on is a push like any (push.ts), and so is bringing one into Main. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import { alike, type RemovedBranch } from '@powermove/registry/wire';
import { notFound, lockWorkspace, requireHosting, type Caller, type ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { closureOf, mediaIn, readable } from '../objects/closure';
import { record, within } from '../people';
import { HOLD_DAYS } from '../storage';
import { dropUnreached } from '../sweep';
import { syncError, V2Error } from '../v2-error';
import { settle } from './guests';
import { pushLock } from './lines';
import { about, still } from './push';
import { comesFrom, hasNow, heads, iso, knownTo, libraryOf, reached, refState, stampColumns, stampOf, type Branch, type KnownRow, type RefState } from './refs';
import { isOpen } from './renders';

type Removed = z.infer<typeof RemovedBranch>;
const held = sql`now() - make_interval(days => ${HOLD_DAYS})`;
interface Row { id: string; name: string; commit: string; guest_commit: string | null; made_by: string | null; removed: boolean }
async function rowOf(db: Db, access: ProjectAccess, id: string): Promise<Row | null> {
  const [row] = rowsOf<Row>(await db.execute(sql`select id, name, commit, guest_commit, made_by, removed_at is not null as removed from project_branches where id = ${id}::uuid and project_id = ${access.projectId}::uuid`));
  // One a guest may read nothing of is none they know.
  return row && (access.as !== 'guest' || row.guest_commit !== null) ? row : null;
}
/** A branch that is there, for the caller. */
export async function branchAt(db: Db, access: ProjectAccess, id: string): Promise<Row> {
  const row = await rowOf(db, access, id);
  if (!row) throw notFound();
  if (!row.removed) return row;
  const [branch] = await removed(db, access, sql`b.id = ${id}::uuid`);
  throw branch ? syncError({ code: 'branch_removed', branch }) : notFound();
}

/** The removed ones that can still come back. */
const removed = async (db: Db, access: ProjectAccess, which: SQL): Promise<Removed[]> => rowsOf<KnownRow & { id: string; name: string; commit: string; gone_at: string }>(await db.execute(sql`select b.id, b.name, ${access.as === 'guest' ? sql`b.guest_commit` : sql`b.commit`} as commit,
    ${knownTo(access, sql`b.removed_by`)} as known, ${stampColumns(sql`b.removed_by`, sql`b.removed_as`, sql`b.removed_at`)}, ${iso(sql`(b.removed_at + make_interval(days => ${HOLD_DAYS}))`)} as gone_at from project_branches b
  where b.project_id = ${access.projectId}::uuid and b.removed_at > ${held} and ${which} order by b.removed_at desc, b.id`))
  .map((row) => ({ id: row.id, name: row.name, commit: row.commit, removedBy: stampOf(row, row.known), goneAt: row.gone_at }));
/** For whoever may put them back: a guest those they made. */
export const removedBranches = (db: Db, access: ProjectAccess, userId: string) => removed(db, access, access.as === 'guest' ? sql`b.made_by = ${userId} and b.guest_commit is not null` : sql`true`);

/** Refuses a name one of them has, or Main's, also one that only looks the same. Told to a guest too, of one they see
    nothing of, but not which: two of a name would confuse everyone once they do. */
async function freeName(tx: Db, access: ProjectAccess, name: string, id: string): Promise<void> {
  if (alike(name) === 'main') throw new V2Error(400, 'bad_request');
  const taken = rowsOf<{ id: string; name: string; same: boolean; hidden: boolean }>(await tx.execute(sql`select id, name, lower(name) = lower(${name}) as same, guest_commit is null as hidden from project_branches
    where project_id = ${access.projectId}::uuid and removed_at is null and id <> ${id}::uuid`)).find((one) => one.same || alike(one.name) === alike(name));
  if (taken) throw syncError({ code: 'branch_exists', branch: access.as === 'guest' && taken.hidden ? { id, name } : { id: taken.id, name: taken.name } });
}
/** Members look after every branch, a guest after those they made. */
function requireTheirs(access: ProjectAccess, userId: string, { made_by }: Row): void {
  if (access.as === 'guest' && made_by !== userId) throw new V2Error(403, 'members_only');
}
const touch = (tx: Db, projectId: string) => tx.execute(sql`update projects set updated_at = now() where id = ${projectId}::uuid`);

export async function createBranch(data: Data, caller: Caller, projectId: string, asked: { id: string; name: string; from: string }): Promise<RefState> {
  return data.tx(async (tx) => {
    const access = await still(tx, caller, projectId), { userId } = caller;
    const [before] = rowsOf<{ here: boolean; name: string }>(await tx.execute(sql`select project_id = ${projectId}::uuid as here, name from project_branches where id = ${asked.id}::uuid`));
    if (before) {
      // Asked again: the answer got lost. It may have moved on since.
      if (!before.here) throw new V2Error(400, 'bad_request');
      const { id, name, commit } = await branchAt(tx, access, asked.id);
      if (!await comesFrom(tx, commit, asked.from)) throw syncError({ code: 'branch_exists', branch: { id, name } });
      return refState(tx, access, caller.userId, id);
    }
    await requireHosting(tx, access.workspaceId);
    const given = (sha: SQL) => sql`exists (select 1 from project_objects o where o.project_id = ${projectId}::uuid and o.sha = ${sha} and o.leased_until is null)`;
    if (!rowsOf(await tx.execute(sql`select 1 from project_commits c where c.project_id = ${projectId}::uuid and c.sha = ${asked.from} and c.retired_at is null ${access.as === 'guest' ? sql`and ${given(sql`c.sha`)}` : sql``}`)).length) throw syncError({ code: 'not_forward', reason: 'parents', commits: [asked.from] });
    await freeName(tx, access, asked.name, asked.id);
    within('branches', rowsOf<{ there: number }>(await tx.execute(sql`select count(*)::int as there from project_branches where project_id = ${projectId}::uuid and removed_at is null`))[0]!.there);
    // Guests start at the newest version before it that they were given.
    await tx.execute(sql`insert into project_branches (id, project_id, name, commit, guest_commit, made_by, made_as) values (${asked.id}::uuid, ${projectId}::uuid, ${asked.name}, ${asked.from},
      (select c.sha from project_commits c where c.project_id = ${projectId}::uuid and c.sha in ${reached(sql`select ${asked.from}::text`)} and ${given(sql`c.sha`)} order by c.seq desc limit 1), ${userId}, ${access.as})`);
    await settle(tx, projectId, await libraryOf(tx, access.workspaceId));
    await touch(tx, projectId);
    return refState(tx, access, userId, asked.id);
  });
}

export const renameBranch = (data: Data, caller: Caller, projectId: string, id: string, name: string): Promise<RefState> => data.tx(async (tx) => {
  const access = await still(tx, caller, projectId);
  requireTheirs(access, caller.userId, await branchAt(tx, access, id));
  await freeName(tx, access, name, id);
  await tx.execute(sql`update project_branches set name = ${name} where id = ${id}::uuid`);
  return refState(tx, access, caller.userId, id);
});

/** Takes a branch away, for everyone, as whoever does it last saw it. */
export const removeBranch = (data: Data, caller: Caller, projectId: string, id: string, commit: string): Promise<void> => data.tx(async (tx) => {
  const access = await still(tx, caller, projectId), row = await rowOf(tx, access, id);
  if (!row) throw notFound();
  requireTheirs(access, caller.userId, row);
  if (row.removed) return;
  if (row.commit !== commit) throw syncError({ code: 'moved', refs: await refState(tx, access, caller.userId, id) });
  await tx.execute(sql`update project_branches set removed_at = now(), removed_by = ${caller.userId}, removed_as = ${access.as} where id = ${id}::uuid`);
  await settle(tx, projectId, await libraryOf(tx, access.workspaceId));
  await record(tx, access.workspaceId, caller.userId, 'branch_removed', { project: await about(tx, projectId), branch: { id, name: row.name } });
});

/** Puts one back, under another name where its own was taken since. */
export const restoreBranch = (data: Data, caller: Caller, projectId: string, id: string, name?: string): Promise<RefState> => data.tx(async (tx) => {
  const access = await still(tx, caller, projectId), row = await rowOf(tx, access, id);
  if (!row) throw notFound();
  requireTheirs(access, caller.userId, row);
  if (row.removed) {
    await freeName(tx, access, name ?? row.name, id);
    if (!rowsOf(await tx.execute(sql`update project_branches set removed_at = null, removed_by = null, removed_as = null, name = ${name ?? row.name} where id = ${id}::uuid and removed_at > ${held} returning 1`)).length) throw notFound();
    await settle(tx, projectId, await libraryOf(tx, access.workspaceId));
    await touch(tx, projectId);
    await record(tx, access.workspaceId, caller.userId, 'branch_restored', { project: await about(tx, projectId), branch: { id, name: name ?? row.name } });
  }
  return refState(tx, access, caller.userId, id);
});

/** Refuses a version the project doesn't have, or that isn't the caller's to read. */
async function requireVersion(db: Db, access: ProjectAccess, commit: string): Promise<void> {
  if (!rowsOf(await db.execute(sql`select 1 from project_commits c where c.project_id = ${access.projectId}::uuid and c.sha = ${commit} and c.retired_at is null and ${readable(access, sql`c.sha`)}`)).length) throw notFound();
}
/** The caller's app has this version now. */
export async function takeIn(db: Db, access: ProjectAccess, userId: string, commit: string, branch: Branch): Promise<void> {
  await requireVersion(db, access, commit);
  if (branch !== null) await branchAt(db, access, branch);
  await db.execute(hasNow(access.projectId, userId, commit, branch));
}

/** Gives a version the caller reads a name for everyone, or takes it away. The last one given counts. */
export const nameVersion = (data: Data, caller: Caller, projectId: string, commit: string, name: string | null): Promise<void> => data.tx(async (tx) => {
  const access = await still(tx, caller, projectId), { userId } = caller;
  await requireVersion(tx, access, commit);
  if (name === null) { await tx.execute(sql`delete from version_names where project_id = ${projectId}::uuid and commit = ${commit}`); return; }
  within('names', rowsOf<{ there: number }>(await tx.execute(sql`select count(*)::int as there from version_names where project_id = ${projectId}::uuid and commit <> ${commit}`))[0]!.there);
  await tx.execute(sql`insert into version_names (project_id, commit, name, by, role) values (${projectId}::uuid, ${commit}, ${name}, ${userId}, ${access.as})
    on conflict (project_id, commit) do update set name = excluded.name, by = excluded.by, role = excluded.role, at = now()`);
});

/** Branches removed 30 days ago: their versions go, with what only those used. What another branch, or Main, has of them
    stays, and so do the videos people rendered. One that a render still under way needs waits until that is over. */
export async function purgeBranches(data: Data): Promise<void> {
  const over = sql`b.removed_at < ${held} and p.id = b.project_id and w.id = p.workspace_id and p.suspended_at is null and w.suspended_at is null`;
  for (const { id, project_id: projectId, workspace_id: workspaceId } of rowsOf<{ id: string; project_id: string; workspace_id: string }>(await data.db.execute(sql`select b.id, b.project_id, p.workspace_id from project_branches b, projects p, workspaces w where ${over} order by random() limit 50`))) await data.tx(async (tx) => {
    await pushLock(tx, workspaceId);
    await lockWorkspace(tx, workspaceId);
    const kept = reached(sql`select h.commit from ${heads} h where h.project_id = ${projectId}::uuid and h.branch is distinct from ${id}::uuid`);
    const unused = sql`v.project_id = ${projectId}::uuid and not exists (select 1 from object_links c join object_links t on t.sha = c.tree join object_links l on l.sha = t.facts->>'lock'
      cross join lateral jsonb_array_elements(l.facts->'extensions') e where c.sha in ${kept} and e->>'id' = v.id and e->>'tree' = v.tree)`;
    if (rowsOf(await tx.execute(sql`select 1 from render_requests r where r.project_id = ${projectId}::uuid and ${isOpen} and (r.commit not in ${kept}
      or exists (select 1 from jsonb_array_elements(r.extensions) x join project_versions v on v.id = x->>'id' and v.tree = x->>'tree' where ${unused}))`)).length) return;
    if (!rowsOf(await tx.execute(sql`delete from project_branches b using projects p, workspaces w where b.id = ${id}::uuid and ${over} returning 1`)).length) return;
    const gone = rowsOf<{ sha: string }>(await tx.execute(sql`delete from project_commits c where c.project_id = ${projectId}::uuid and c.retired_at is null
      and c.sha not in ${kept} returning c.sha`)).map(({ sha }) => sha);
    if (!gone.length) return;
    const uses = async (where: SQL) => {
      const trees = rowsOf<{ tree: string }>(await tx.execute(sql`select distinct l.tree from object_links l where l.sha in ${where}`)).map(({ tree }) => tree);
      return mediaIn(tx, null, (await closureOf(tx, null, trees)).files);
    };
    const still = new Set(await uses(kept)), media = (await uses(list(gone))).filter((sha256) => !still.has(sha256));
    await tx.execute(sql`delete from project_media m where m.project_id = ${projectId}::uuid and m.leased_until is null and m.sha256 in ${list(media)}
      and not exists (select 1 from render_requests r where r.project_id = m.project_id and r.video = m.sha256)`);
    await tx.execute(sql`delete from project_versions v where ${unused}`);
    // Held as part of the branch, for as long as it was.
    await dropUnreached(tx, workspaceId, sql`${held} - interval '1 minute'`);
  });
}
