/* Where a shared project and the extensions it uses are, as the caller may see them. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import type { Stamp, Sync } from '@powermove/registry/wire';
import type { ProjectAccess } from '../access';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { locksOf, manifestsOf, readable } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { calledSql } from '../people';
import { blocksOf } from './blocks';
import { takesOnlyProxies } from './proxies';

export type RefState = z.infer<typeof Sync.Refs.Res>;
type Role = Stamp['as'];
export const iso = (time: SQL) => sql`to_char(${time} at time zone 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')`;
/** The columns `stampOf` reads: who, from the server's own record. */
export const stampColumns = (by: SQL, role: SQL, at: SQL) => sql`${by} as user_id, ${calledSql(by)} as user_name, ${role} as role, ${iso(at)} as at`;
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

/** Every extension whose source everyone in a workspace reads: in its Library, or held in a project of it. */
export async function readBy(db: Db, workspaceId: string): Promise<{ id: string; extensionId: string }[]> {
  return rowsOf<{ id: string; extensionId: string }>(await db.execute(sql`select id, min(extension_id) as "extensionId" from (
      select id, extension_id from workspace_extensions where workspace_id = ${workspaceId}::uuid
      union select pe.id, pe.extension_id from project_extensions pe join projects p on p.id = pe.project_id where p.workspace_id = ${workspaceId}::uuid
    ) read group by id order by 2, 1`));
}

/** Everyone whose unaccepted change these versions of a project carry, by "<id> <tree>", in the order they made them. */
export async function guestsOn(db: Db, projectId: string, trees: string[]): Promise<Map<string, StampRow[]>> {
  const found = new Map<string, StampRow[]>();
  if (!trees.length) return found;
  for (const { id, tree, ...stamp } of rowsOf<StampRow & { id: string; tree: string }>(await db.execute(sql`select v.id, v.tree, ${stampColumns(sql`g.guest`, sql`'guest'`, sql`g.at`)} from project_versions v
    join version_guests g on g.project_id = v.project_id and g.id = v.id and g.tree = v.tree where v.project_id = ${projectId}::uuid and v.accepted_at is null and v.tree in ${list(new Set(trees))} order by g.at, g.guest`))) found.set(`${id} ${tree}`, [...found.get(`${id} ${tree}`) ?? [], stamp]);
  return found;
}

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
  const guests = await guestsOn(db, access.projectId, held.map(({ tree }) => tree)), versions = new Map(rowsOf<StampRow & { id: string; tree: string }>(await db.execute(sql`select v.id, v.tree, ${stampColumns(sql`v.by`, sql`v.role`, sql`v.at`)}
    from project_versions v where v.project_id = ${access.projectId}::uuid and v.tree in ${list(held.map(({ tree }) => tree))}`)).map((row) => [`${row.id} ${row.tree}`, row]));
  return {
    as: access.as, proxiesOnly: await takesOnlyProxies(db, access.workspaceId),
    project: pushed ? { commit: commit!, by: stampOf(pushed), waiting: ref!.commit !== commit } : null,
    extensions: extensions.map((row) => ({ id: row.id, extensionId: row.extension_id, commit: row.commit, tree: row.tree, by: stampOf(row, row.known), waiting: row.waiting })),
    held: held.flatMap(({ id, extensionId, tree, held: hold }) => {
      const version = versions.get(`${id} ${tree}`);
      return version ? [{ id, extensionId, tree, base: hold!.base, by: stampOf(version), guests: (guests.get(`${id} ${tree}`) ?? []).map((row) => stampOf(row)) }] : [];
    }),
    ...await blocksOf(db, access),
  };
}

export const PAGE = 200;
/** One page of what `rows` finds, newest first, and where the next begins. */
export function page<T extends { sha: string }, U>(rows: T[], of: (row: T) => U): { commits: U[]; next: string | null } {
  return { commits: rows.slice(0, PAGE).map(of), next: rows.length > PAGE ? rows[PAGE - 1]!.sha : null };
}

/** Whether somebody changed something in version `c`: not in one that only joins two others, nor in one that only notes
    which extensions and fonts the project uses now. */
const madeByHand = () => {
  const rest = (tree: SQL) => sql`array_remove(array_remove(${tree}.files, ${tree}.facts->>'lock'), ${tree}.facts->>'fonts')`;
  return sql`not exists (select 1 from object_links v where v.sha = c.sha and (cardinality(v.parents) > 1 or exists (select 1 from object_links t, object_links p, object_links u
    where t.sha = v.tree and p.sha = v.parents[1] and u.sha = p.tree and t.folders = u.folders and ${rest(sql`t`)} = ${rest(sql`u`)})))`;
};

export async function projectHistory(db: Db, access: ProjectAccess, before?: string) {
  const rows = rowsOf<StampRow & { sha: string; made: boolean }>(await db.execute(sql`select c.sha, ${madeByHand()} as made, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)} from project_commits c
    where c.project_id = ${access.projectId}::uuid and c.retired_at is null and ${readable(access, sql`c.sha`)}
      ${before ? sql`and c.seq < (select seq from project_commits b where b.project_id = c.project_id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  return page(rows, (row) => ({ commit: row.sha, made: row.made, by: stampOf(row) }));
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
