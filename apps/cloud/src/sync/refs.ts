/* Where a shared project and the extensions it uses are, as the caller may see them. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import type { Avatar, Stamp, Sync } from '@powermove/registry/wire';
import type { ProjectAccess } from '../access';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { locksOf, manifestsOf, readable } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { avatarSql, calledSql } from '../people';
import { blocksOf } from './blocks';
import { takesOnlyProxies } from './proxies';

export type RefState = z.infer<typeof Sync.Refs.Res>;
type Role = Stamp['as'];
export const iso = (time: SQL) => sql`to_char(${time} at time zone 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')`;
/** The columns `stampOf` reads: who, from the server's own record. */
export const stampColumns = (by: SQL, role: SQL, at: SQL) => sql`${by} as user_id, ${calledSql(by)} as user_name, ${avatarSql(by)} as user_avatar, ${role} as role, ${iso(at)} as at`;
export interface StampRow { user_id: string | null; user_name: string | null; user_avatar: Avatar | null; role: Role; at: string }
/** `known`: whether the caller is to know who it was (`knownTo`). */
export const stampOf = (row: StampRow, known: boolean): Stamp => known && row.user_id !== null
  ? { user: { id: row.user_id, name: row.user_name ?? '', avatar: row.user_avatar ?? undefined }, as: row.role, at: row.at }
  : { user: null, as: row.role, at: known ? row.at : null };
/** People a guest knows from the project: its guests, and whoever pushed something to it that they read. */
export const knownTo = (access: ProjectAccess, by: SQL): SQL => access.as !== 'guest' ? sql`true`
  : sql`(exists (select 1 from project_guests one where one.project_id = ${access.projectId}::uuid and one.user_id = ${by}) or exists (select 1 from project_commits sent where sent.project_id = ${access.projectId}::uuid and sent.by = ${by} and sent.retired_at is null and ${readable(access, sql`sent.sha`)}))`;
/** With whether the caller is to know them. */
export type KnownRow = StampRow & { known: boolean };

/** A branch by its id; null is Main. */
export type Branch = string | null;
/** The newest versions of every project: Main's, and each branch's. One that was removed is among them for as long as it
    can come back, so nothing it needs goes. The one place that says what a project still keeps. */
export const heads = sql`(select project_id, null::uuid as branch, commit, guest_commit, null::timestamptz as removed_at from project_refs
  union all select project_id, id, commit, guest_commit, removed_at from project_branches)`;
/** These commits, and all that came before them. */
export const reached = (commits: SQL): SQL => sql`(with recursive line(sha) as (${commits} union select p.sha from line l join object_links o on o.sha = l.sha cross join lateral unnest(o.parents) p(sha)) select sha from line)`;
/** Whether a version is `before`, or was made from it. */
export const comesFrom = async (tx: Db, commit: string, before: string): Promise<boolean> => commit === before || rowsOf(await tx.execute(sql`select 1 where ${before} in ${reached(sql`select ${commit}::text`)}`)).length > 0;
/** Whether the caller is told of the branch `id`: a guest of none they read nothing of, and of a removed one only if they made
    it, and so may put it back. */
const told = (access: ProjectAccess, userId: string, id: SQL): SQL => access.as !== 'guest' ? sql`true`
  : sql`exists (select 1 from project_branches t where t.id = ${id} and t.project_id = ${access.projectId}::uuid and t.guest_commit is not null and (t.removed_at is null or t.made_by = ${userId}))`;
/** The same of the version `sha`: one that only a removed branch has goes with it. A guest who had it can still read it, to
    bring what they made from it into another branch. */
export const stillTold = (access: ProjectAccess, userId: string, sha: SQL): SQL => {
  if (access.as !== 'guest') return sql`true`;
  const newest = (where: SQL) => reached(sql`select h.commit from ${heads} h where h.project_id = ${access.projectId}::uuid and ${where}`), there = sql`(h.removed_at is null or ${told(access, userId, sql`h.branch`)})`;
  return sql`(${sha} not in ${newest(sql`not ${there}`)} or ${sha} in ${newest(there)})`;
};

export interface Refs { branch: Branch; commit: string; guestCommit: string | null }
/** Main and the branches that weren't removed, Main first. */
export async function projectRefs(db: Db, projectId: string): Promise<Refs[]> {
  return rowsOf<{ branch: string | null; commit: string; guest_commit: string | null }>(await db.execute(sql`select branch, commit, guest_commit from ${heads} h where project_id = ${projectId}::uuid and removed_at is null order by branch nulls first`))
    .map(({ branch, commit, guest_commit }) => ({ branch, commit, guestCommit: guest_commit }));
}
export const projectRef = async (db: Db, projectId: string, branch: Branch): Promise<Refs | null> => (await projectRefs(db, projectId)).find((ref) => ref.branch === branch) ?? null;
/** Whether it has more than Main, or did in the last 30 days. */
const branched = async (db: Db, projectId: string): Promise<boolean> => rowsOf(await db.execute(sql`select 1 from project_branches where project_id = ${projectId}::uuid limit 1`)).length > 0;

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
export async function guestsOn(db: Db, access: ProjectAccess, trees: string[]): Promise<Map<string, KnownRow[]>> {
  const found = new Map<string, KnownRow[]>();
  if (!trees.length) return found;
  for (const { id, tree, ...stamp } of rowsOf<KnownRow & { id: string; tree: string }>(await db.execute(sql`select v.id, v.tree, ${knownTo(access, sql`g.guest`)} as known, ${stampColumns(sql`g.guest`, sql`'guest'`, sql`g.at`)} from project_versions v
    join version_guests g on g.project_id = v.project_id and g.id = v.id and g.tree = v.tree where v.project_id = ${access.projectId}::uuid and v.accepted_at is null and v.tree in ${list(new Set(trees))} order by g.at, g.guest`))) found.set(`${id} ${tree}`, [...found.get(`${id} ${tree}`) ?? [], stamp]);
  return found;
}

/** Which lines of the library and extensions held in it each of these locks uses. A guest's own copy brings nothing in by
    what it says it needs: that would be a way to ask what else the library has. */
export async function usesOf(db: Db, projectId: string, locks: LockEntry[][], library: Map<string, Line>): Promise<Set<string>[]> {
  const byExtension = new Map([...library.values()].map((line) => [line.extensionId, line.id]));
  const guests = new Set(rowsOf<{ id: string; tree: string }>(await db.execute(sql`select id, tree from project_versions where project_id = ${projectId}::uuid and guest_mark`)).map(({ id, tree }) => `${id} ${tree}`));
  const held = (lock: LockEntry[]) => lock.filter((entry) => entry.held && !guests.has(`${entry.id} ${entry.tree}`)), manifests = await manifestsOf(db, new Set(locks.flatMap(held).map(({ tree }) => tree)));
  return locks.map((lock) => {
    const lines = new Set<string>(), waiting = [...lock.map(({ id }) => id), ...held(lock).flatMap(({ tree }) => manifests.get(tree)?.dependsOn ?? []).flatMap((id) => byExtension.get(id) ?? [])];
    for (let id = waiting.pop(); id !== undefined; id = waiting.pop()) {
      const line = library.get(id);
      if (!line || lines.has(id)) continue;
      lines.add(id);
      waiting.push(...line.dependsOn.flatMap((needed) => byExtension.get(needed) ?? []));
    }
    // Held here and on no line yet, an extension is source like any other.
    return new Set([...lines, ...lock.map(({ id }) => id)]);
  });
}

/** What people called versions, of those the caller may read. */
async function namesOf(db: Db, access: ProjectAccess, userId: string): Promise<NonNullable<RefState['names']>> {
  return rowsOf<KnownRow & { commit: string; name: string }>(await db.execute(sql`select n.commit, n.name, ${knownTo(access, sql`n.by`)} as known, ${stampColumns(sql`n.by`, sql`n.role`, sql`n.at`)} from version_names n join project_commits c on c.project_id = n.project_id and c.sha = n.commit and c.retired_at is null
    where n.project_id = ${access.projectId}::uuid and ${readable(access, sql`n.commit`)} and ${stillTold(access, userId, sql`n.commit`)} order by n.at desc, n.commit`)).map((row) => ({ commit: row.commit, name: row.name, by: stampOf(row, row.known) }));
}

/** Where Main is, or one of the branches, and the newest versions of them all. */
export async function refState(db: Db, access: ProjectAccess, userId: string, branch: Branch = null): Promise<RefState> {
  const guest = access.as === 'guest', stamp = (by: SQL, role: SQL, at: SQL) => sql`(select to_jsonb(s) from (select ${knownTo(access, by)} as known, ${stampColumns(by, role, at)}) s)`;
  const refs = rowsOf<{ branch: string | null; name: string; newest: string; commit: string | null; pushed: KnownRow; made: KnownRow }>(await db.execute(sql`select h.branch, b.name, h.commit as newest, c.sha as commit, ${stamp(sql`c.by`, sql`c.role`, sql`c.at`)} as pushed, ${stamp(sql`b.made_by`, sql`b.made_as`, sql`b.made_at`)} as made
    from ${heads} h left join project_branches b on b.id = h.branch left join project_commits c on c.project_id = h.project_id and c.sha = ${guest ? sql`h.guest_commit` : sql`h.commit`}
    where h.project_id = ${access.projectId}::uuid and h.removed_at is null order by b.made_at nulls first, b.id`));
  // One that nobody pushed to yet was last touched by whoever made it.
  const read = refs.flatMap(({ branch: id, name, newest, commit, pushed, made }) => {
    const last = id !== null && made.at > pushed.at ? made : pushed;
    return commit === null ? [] : [{ id, name, madeBy: made, ref: { commit, by: stampOf(last, last.known), waiting: commit !== newest } }];
  });
  const at = (id: Branch) => read.find((one) => one.id === id)?.ref ?? null, project = at(branch), commit = project?.commit ?? null;
  // Guests may still be on a version from before the project let go of an extension.
  const lock = commit === null ? [] : (await locksOf(db, access, [commit])).get(commit) ?? [];
  const { newest } = refs.find((one) => one.branch === branch) ?? {};
  const [here] = refs.length > 1 && newest ? await usesOf(db, access.projectId, [(await locksOf(db, null, [newest])).get(newest) ?? []], await libraryOf(db, access.workspaceId)) : [];
  const used = here ? sql`pe.id in ${list(here)}` : sql`pe.used`;
  const extensions = rowsOf<KnownRow & { id: string; extension_id: string; commit: string; tree: string; waiting: boolean }>(await db.execute(sql`
    select e.id, e.extension_id, c.sha as commit, c.tree, c.sha <> e.commit as waiting, ${knownTo(access, sql`c.by`)} as known, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)}
    from project_extensions pe join workspace_extensions e on e.workspace_id = ${access.workspaceId}::uuid and e.id = pe.id
    join extension_commits c on c.workspace_id = e.workspace_id and c.id = e.id and c.sha = ${guest ? sql`pe.guest_commit` : sql`e.commit`}
    where pe.project_id = ${access.projectId}::uuid and ${guest ? sql`pe.guests and (${used} or pe.id in ${list(lock.map(({ id }) => id))})` : used} order by e.extension_id`));
  const held = lock.filter((entry) => entry.held);
  const guests = await guestsOn(db, access, held.map(({ tree }) => tree)), versions = new Map(rowsOf<KnownRow & { id: string; tree: string }>(await db.execute(sql`select v.id, v.tree, ${knownTo(access, sql`v.by`)} as known, ${stampColumns(sql`v.by`, sql`v.role`, sql`v.at`)}
    from project_versions v where v.project_id = ${access.projectId}::uuid and v.tree in ${list(held.map(({ tree }) => tree))}`)).map((row) => [`${row.id} ${row.tree}`, row]));
  return {
    as: access.as, workspaceId: access.workspaceId, proxiesOnly: await takesOnlyProxies(db, access.workspaceId),
    project, main: at(null), branches: read.flatMap(({ id, name, madeBy, ref }) => id === null ? [] : [{ id, name, madeBy: stampOf(madeBy, madeBy.known), ...ref }]), names: await namesOf(db, access, userId),
    extensions: extensions.map((row) => ({ id: row.id, extensionId: row.extension_id, commit: row.commit, tree: row.tree, by: stampOf(row, row.known), waiting: row.waiting })),
    held: held.flatMap(({ id, extensionId, tree, held: hold }) => {
      const version = versions.get(`${id} ${tree}`);
      return version ? [{ id, extensionId, tree, base: hold!.base, by: stampOf(version, version.known), guests: (guests.get(`${id} ${tree}`) ?? []).map((row) => stampOf(row, row.known)) }] : [];
    }),
    ...await blocksOf(db, access),
  };
}

/** Notes that a person has this version now. Said again, it is still since when they had it. */
export const hasNow = (projectId: string, userId: string, commit: string, branch: Branch): SQL => sql`insert into project_has (project_id, user_id, commit, branch) values (${projectId}::uuid, ${userId}, ${commit}, ${branch}::uuid)
  on conflict (project_id, user_id) do update set commit = excluded.commit, branch = excluded.branch, at = now() where (project_has.commit, project_has.branch) is distinct from (excluded.commit, excluded.branch)`;
/** Which version everyone has whom the caller is shown (`/people`): a guest the owners and the other guests. */
export async function whoHas(db: Db, access: ProjectAccess, userId: string) {
  const rows = rowsOf<{ id: string; name: string; avatar: Avatar; as: Role; commit: string | null; branch: string | null; at: string | null }>(await db.execute(sql`select p.user_id as id, ${calledSql(sql`p.user_id`)} as name, ${avatarSql(sql`p.user_id`)} as avatar, p.as, c.sha as commit, case when c.sha is not null then h.branch end as branch, ${iso(sql`h.at`)} as at
    from (select user_id, role::text as as from workspace_members where workspace_id = ${access.workspaceId}::uuid ${access.as === 'guest' ? sql`and role = 'owner'` : sql``}
      union all select g.user_id, 'guest' from project_guests g where g.project_id = ${access.projectId}::uuid and not exists (select 1 from workspace_members m where m.workspace_id = ${access.workspaceId}::uuid and m.user_id = g.user_id)) p
    left join project_has h on h.project_id = ${access.projectId}::uuid and h.user_id = p.user_id
    left join project_commits c on c.project_id = h.project_id and c.sha = h.commit and c.retired_at is null and ${readable(access, sql`c.sha`)} and ${stillTold(access, userId, sql`c.sha`)}
      and (h.branch is null or ${told(access, userId, sql`h.branch`)})
    order by h.at desc nulls last, name, p.user_id`));
  return rows.map(({ id, name, avatar, as, commit, branch, at }) => ({ user: { id, name, avatar }, as, has: at === null ? null : { commit, branch, at } }));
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

export async function projectHistory(db: Db, access: ProjectAccess, branch: Branch, before?: string) {
  const ref = await projectRef(db, access.projectId, branch), some = ref && await branched(db, access.projectId);
  const rows = rowsOf<StampRow & { sha: string; made: boolean }>(await db.execute(sql`select c.sha, ${madeByHand()} as made, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)} from project_commits c
    where c.project_id = ${access.projectId}::uuid and c.retired_at is null and ${readable(access, sql`c.sha`)} ${some ? sql`and c.sha in ${reached(sql`select ${ref.commit}::text`)}` : sql``}
      ${before ? sql`and c.seq < (select seq from project_commits b where b.project_id = c.project_id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  // Whoever pushed what the caller reads is someone they know.
  return page(rows, (row) => ({ commit: row.sha, made: row.made, by: stampOf(row, true) }));
}

export async function extensionHistory(db: Db, access: ProjectAccess, id: string, before?: string) {
  const rows = rowsOf<KnownRow & { sha: string; tree: string }>(await db.execute(sql`select c.sha, c.tree, ${knownTo(access, sql`c.by`)} as known, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)} from extension_commits c
    where c.workspace_id = ${access.workspaceId}::uuid and c.id = ${id} and c.retired_at is null and exists (select 1 from project_extensions pe where pe.project_id = ${access.projectId}::uuid and pe.id = c.id)
      and ${readable(access, sql`c.sha`)} and ${readable(access, sql`c.tree`)}
      ${before ? sql`and c.seq < (select seq from extension_commits b where b.workspace_id = c.workspace_id and b.id = c.id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  return page(rows, (row) => ({ commit: row.sha, tree: row.tree, by: stampOf(row, row.known) }));
}

/** What the newest versions of a project are locked to, by branch. A push only takes locks that can be read. */
export async function headLocks(db: Db, projectId: string): Promise<(Refs & { lock: LockEntry[] })[]> {
  const refs = await projectRefs(db, projectId), locks = await locksOf(db, null, new Set(refs.map(({ commit }) => commit)));
  return refs.map((ref) => ({ ...ref, lock: locks.get(ref.commit) ?? [] }));
}
