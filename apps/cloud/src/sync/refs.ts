/* Where a shared project and the extensions it uses are, as the caller may see them. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import type { Stamp, Sync } from '@powermove/registry/wire';
import type { ProjectAccess } from '../access';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { locksOf, manifestsOf, readable } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { takesOnlyProxies } from './proxies';

export type RefState = z.infer<typeof Sync.Refs.Res>;
type Role = Stamp['as'];
export const iso = (time: SQL) => sql`to_char(${time} at time zone 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')`;
/** The columns `stampOf` reads: who, from the server's own record. */
export const stampColumns = (by: SQL, role: SQL, at: SQL) => sql`${by} as user_id, (select u.name from "user" u where u.id = ${by}) as user_name, ${role} as role, ${iso(at)} as at`;
export interface StampRow { user_id: string | null; user_name: string | null; role: Role; at: string }
export const stampOf = (row: StampRow, known = true): Stamp => known && row.user_id !== null
  ? { user: { id: row.user_id, name: row.user_name ?? '' }, as: row.role, at: row.at }
  : { user: null, as: row.role, at: known ? row.at : null };
/** People a guest knows from the project: its guests, and whoever pushed to it. */
export const knownTo = (access: ProjectAccess, by: SQL): SQL => access.as !== 'guest' ? sql`true`
  : sql`(exists (select 1 from project_guests g where g.project_id = ${access.projectId}::uuid and g.user_id = ${by}) or exists (select 1 from project_commits k where k.project_id = ${access.projectId}::uuid and k.by = ${by}))`;

export interface Refs { commit: string; guestCommit: string | null }
export async function projectRef(db: Db, projectId: string): Promise<Refs | null> {
  const [row] = rowsOf<{ commit: string; guest_commit: string | null }>(await db.execute(sql`select commit, guest_commit from project_refs where project_id = ${projectId}::uuid`));
  return row ? { commit: row.commit, guestCommit: row.guest_commit } : null;
}

/** An extension's line in a workspace's library, and what its newest version needs. */
export interface Line { id: string; extensionId: string; commit: string; tree: string; dependsOn: string[] }
export async function libraryOf(db: Db, workspaceId: string): Promise<Map<string, Line>> {
  const lines = rowsOf<{ id: string; extension_id: string; commit: string; tree: string }>(await db.execute(sql`select e.id, e.extension_id, e.commit, c.tree from workspace_extensions e
    join extension_commits c on c.workspace_id = e.workspace_id and c.id = e.id and c.sha = e.commit where e.workspace_id = ${workspaceId}::uuid`));
  const manifests = await manifestsOf(db, lines.map(({ tree }) => tree));
  return new Map(lines.map(({ id, extension_id, commit, tree }) => [id, { id, extensionId: extension_id, commit, tree, dependsOn: manifests.get(tree)?.dependsOn ?? [] }]));
}

/** A recorded version of an extension in a project, with whose unaccepted change it carries. */
interface Version extends StampRow { id: string; tree: string; marked: boolean; guest_id: string | null; guest_name: string | null; guest_at: string | null }
const isMarked = sql`(v.guest_mark and v.accepted_at is null)`;

export async function refState(db: Db, access: ProjectAccess): Promise<RefState> {
  const guest = access.as === 'guest', ref = await projectRef(db, access.projectId), commit = guest ? ref?.guestCommit ?? null : ref?.commit ?? null;
  const [pushed] = commit === null ? [] : rowsOf<StampRow>(await db.execute(sql`select ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)} from project_commits c where c.project_id = ${access.projectId}::uuid and c.sha = ${commit}`));
  // Guests may still be on a version from before the project let go of an extension.
  const lock = commit === null ? [] : (await locksOf(db, access, [commit])).get(commit) ?? [];
  const extensions = rowsOf<StampRow & { id: string; extension_id: string; commit: string; tree: string; waiting: boolean; known: boolean }>(await db.execute(sql`
    select e.id, e.extension_id, c.sha as commit, c.tree, c.sha <> e.commit as waiting, ${knownTo(access, sql`c.by`)} as known, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)}
    from project_extensions pe join workspace_extensions e on e.workspace_id = ${access.workspaceId}::uuid and e.id = pe.id
    join extension_commits c on c.workspace_id = e.workspace_id and c.id = e.id and c.sha = ${guest ? sql`pe.guest_commit` : sql`e.commit`}
    where pe.project_id = ${access.projectId}::uuid and ${guest ? sql`pe.guests and (pe.used or pe.id in ${list(lock.map(({ id }) => id))})` : sql`pe.used`} order by e.extension_id`));
  const held = lock.filter((entry) => entry.held);
  const versions = new Map(rowsOf<Version>(await db.execute(sql`select v.id, v.tree, ${isMarked} as marked, ${stampColumns(sql`v.by`, sql`v.role`, sql`v.at`)}, v.guest as guest_id, (select u.name from "user" u where u.id = v.guest) as guest_name, ${iso(sql`v.guest_at`)} as guest_at
    from project_versions v where v.project_id = ${access.projectId}::uuid and v.tree in ${list(held.map(({ tree }) => tree))}`)).map((row) => [`${row.id} ${row.tree}`, row]));
  const blocked = rowsOf<{ id: string; tree: string }>(await db.execute(sql`select b.id, b.tree from extension_blocks b where b.workspace_id = ${access.workspaceId}::uuid ${guest ? sql`and ${readable(access, sql`b.tree`)}` : sql``} order by b.at`));
  return {
    as: access.as, proxiesOnly: await takesOnlyProxies(db, access.workspaceId),
    project: pushed ? { commit: commit!, by: stampOf(pushed), waiting: ref!.commit !== commit } : null,
    extensions: extensions.map((row) => ({ id: row.id, extensionId: row.extension_id, commit: row.commit, tree: row.tree, by: stampOf(row, row.known), waiting: row.waiting })),
    held: held.flatMap(({ id, extensionId, tree, held: hold }) => {
      const version = versions.get(`${id} ${tree}`);
      return version ? [{ id, extensionId, tree, base: hold!.base, by: stampOf(version), guest: version.marked ? stampOf({ user_id: version.guest_id, user_name: version.guest_name, role: 'guest', at: version.guest_at! }) : null }] : [];
    }),
    blocked,
  };
}

export const PAGE = 200;
/** One page of what `rows` finds, newest first, and where the next begins. */
export function page<T extends { sha: string }, U>(rows: T[], of: (row: T) => U): { commits: U[]; next: string | null } {
  return { commits: rows.slice(0, PAGE).map(of), next: rows.length > PAGE ? rows[PAGE - 1]!.sha : null };
}

export async function projectHistory(db: Db, access: ProjectAccess, before?: string) {
  const rows = rowsOf<StampRow & { sha: string }>(await db.execute(sql`select c.sha, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)} from project_commits c
    where c.project_id = ${access.projectId}::uuid and c.retired_at is null and ${readable(access, sql`c.sha`)}
      ${before ? sql`and c.seq < (select seq from project_commits b where b.project_id = c.project_id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  return page(rows, (row) => ({ commit: row.sha, by: stampOf(row) }));
}

export async function extensionHistory(db: Db, access: ProjectAccess, id: string, before?: string) {
  const rows = rowsOf<StampRow & { sha: string; tree: string; known: boolean }>(await db.execute(sql`select c.sha, c.tree, ${knownTo(access, sql`c.by`)} as known, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)} from extension_commits c
    where c.workspace_id = ${access.workspaceId}::uuid and c.id = ${id} and c.retired_at is null and exists (select 1 from project_extensions pe where pe.project_id = ${access.projectId}::uuid and pe.id = c.id)
      and ${readable(access, sql`c.sha`)} and ${readable(access, sql`c.tree`)}
      ${before ? sql`and c.seq < (select seq from extension_commits b where b.workspace_id = c.workspace_id and b.id = c.id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  return page(rows, (row) => ({ commit: row.sha, tree: row.tree, by: stampOf(row, row.known) }));
}

/** What the newest version of a project is locked to. A push only takes locks that can be read. */
export async function headLock(db: Db, projectId: string): Promise<LockEntry[]> {
  const ref = await projectRef(db, projectId);
  return ref ? (await locksOf(db, null, [ref.commit])).get(ref.commit) ?? [] : [];
}
