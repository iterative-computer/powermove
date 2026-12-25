/* What a project's guests may read. A member's yes is kept per project and extension (`project_extensions.guests`) and
   covers its later versions. `settle` works out, whenever a project or a line it uses moves, whether every extension has
   one: if so guests are given the newest versions, and until then they stay on the last ones they were given. */
import { sql, type SQL } from 'drizzle-orm';
import type { Avatar, Exposure } from '@powermove/registry/wire';
import type { Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { closureOf, everything, mediaIn } from '../objects/closure';
import { sentInvites } from '../invites';
import { avatarSql, calledSql } from '../people';
import { headLocks, usesOf, type Branch, type Line } from './refs';

/** Brings what the project uses, and what its guests may read, up to its newest versions and the library's. Answers with
    what they would read for the first time, when there is anyone to read it; on `only` one branch, when that is asked.
    Under the workspace's push lock. */
export async function settle(tx: Db, projectId: string, library: Map<string, Line>, only?: Branch): Promise<Exposure | null> {
  const heads = await headLocks(tx, projectId);
  if (!heads.length) return null;
  const uses = await usesOf(tx, projectId, heads.map(({ lock }) => lock), library), all = new Set(uses.flatMap((ids) => [...ids])), used = [...all].flatMap((id) => library.get(id) ?? []);
  const own = new Map(heads.flatMap(({ lock }) => lock).filter(({ id }) => !library.has(id)).map((entry) => [entry.id, entry]));
  // An extension a guest brought is theirs already, also once it has a line. It is theirs if nobody else in the workspace
  // ever sent a version of it: one they were only given in another project is for a member to say yes to here.
  await tx.execute(sql`insert into project_extensions (project_id, id, extension_id, used, guests)
    select ${projectId}::uuid, r.id, r."extensionId", true, exists (select 1 from project_versions v where v.project_id = ${projectId}::uuid and v.id = r.id and v.role = 'guest' and v.held and v.base is null
      and not exists (select 1 from project_versions o join projects p on p.id = o.project_id join projects here on here.id = v.project_id and here.workspace_id = p.workspace_id where o.id = v.id and (o.role <> 'guest' or o.by is distinct from v.by)))
    from ${rows([...used, ...own.values()].map(({ id, extensionId }) => ({ id, extensionId })), 'id text, "extensionId" text')} on conflict (project_id, id) do update set used = true`);
  await tx.execute(sql`update project_extensions set used = false where project_id = ${projectId}::uuid and used and id not in ${list(all)}`);
  const allowed = new Set(rowsOf<{ id: string }>(await tx.execute(sql`select id from project_extensions where project_id = ${projectId}::uuid and guests`)).map(({ id }) => id));

  // A line moves on for guests once all that its newest version needs may be read; a branch once all it names may.
  const byExtension = new Map(used.map((line) => [line.extensionId, line])), closed = new Set(used.filter(({ id }) => !allowed.has(id)).map(({ id }) => id));
  for (let grew = true; grew;) {
    grew = false;
    for (const line of used) if (!closed.has(line.id) && line.dependsOn.some((id) => closed.has(byExtension.get(id)?.id ?? ''))) { closed.add(line.id); grew = true; }
  }
  const open = used.filter(({ id }) => !closed.has(id));
  await tx.execute(sql`update project_extensions pe set guest_commit = r.commit from ${rows(open.map(({ id, commit }) => ({ id, commit })), 'id text, commit text')} where pe.project_id = ${projectId}::uuid and pe.id = r.id`);
  const whole = heads.filter(({ lock }) => lock.every(({ id }) => allowed.has(id)));
  if (whole.some(({ branch }) => branch === null)) await tx.execute(sql`update project_refs set guest_commit = commit where project_id = ${projectId}::uuid`);
  const branches = whole.flatMap(({ branch }) => branch ?? []);
  if (branches.length) await tx.execute(sql`update project_branches set guest_commit = commit where id::text in ${list(branches)}`);
  await grant(tx, projectId, whole.map(({ commit }) => commit), open);

  const exposure = await exposureOf(tx, projectId, library, only === undefined ? undefined : uses[heads.findIndex(({ branch }) => branch === only)]);
  return exposure.extensions.length && exposure.guests.length ? exposure : null;
}

/** Records what guests may read from now on: these versions of the project with all before them, and the lines that moved
    for them. What only another branch has stays closed until that one opens. */
async function grant(tx: Db, projectId: string, commits: string[], lines: Line[]): Promise<void> {
  const trees = new Set(lines.map(({ tree }) => tree)), give = new Set<string>();
  // Line commits name nobody and hold no names of files, so all of them go: two Macs need them to find what both had.
  for (const { sha } of rowsOf<{ sha: string }>(await tx.execute(sql`select c.sha from extension_commits c join projects p on p.workspace_id = c.workspace_id and p.id = ${projectId}::uuid
    where c.id in ${list(lines.map(({ id }) => id))} and c.retired_at is null`))) give.add(sha);
  const given = (sha: SQL) => sql`exists (select 1 from project_objects o where o.project_id = ${projectId}::uuid and o.sha = ${sha} and o.leased_until is null)`;
  const fresh = rowsOf<{ sha: string; tree: string }>(await tx.execute(sql`with recursive line(sha) as (select n.sha from ${list(commits)} n(sha) where not ${given(sql`n.sha`)}
      union select p.sha from line l join object_links o on o.sha = l.sha cross join lateral unnest(o.parents) p(sha) where not ${given(sql`p.sha`)})
    select c.sha, o.tree from line join project_commits c on c.project_id = ${projectId}::uuid and c.sha = line.sha and c.retired_at is null join object_links o on o.sha = c.sha`));
  if (fresh.length) {
    const files = await closureOf(tx, null, fresh.map(({ tree }) => tree));
    for (const sha of [...fresh.map((commit) => commit.sha), ...everything(files)]) give.add(sha);
    await tx.execute(sql`update project_media m set guests = true where project_id = ${projectId}::uuid and leased_until is null and not guests and (sha256 in ${list(await mediaIn(tx, null, files.files))}
      or exists (select 1 from render_requests r where r.project_id = m.project_id and r.video = m.sha256 and r.commit in ${list(fresh.map(({ sha }) => sha))}))`);
  }
  // Every version of an extension the project's history names, held ones too, once the extension itself may be read. Not
  // one its line got to after the last they were given: that waits with the line.
  for (const { tree } of rowsOf<{ tree: string }>(await tx.execute(sql`select v.tree from project_versions v where v.project_id = ${projectId}::uuid
    and exists (select 1 from project_extensions pe where pe.project_id = v.project_id and pe.id = v.id and pe.guests)
    and not exists (select 1 from project_objects o where o.project_id = v.project_id and o.sha = v.tree and o.leased_until is null)
    and (v.held or not exists (select 1 from project_extensions pe join projects p on p.id = pe.project_id join extension_commits c on c.workspace_id = p.workspace_id and c.id = pe.id and c.tree = v.tree and c.retired_at is null
        where pe.project_id = v.project_id and pe.id = v.id)
      or exists (select 1 from project_extensions pe join projects p on p.id = pe.project_id join extension_commits g on g.workspace_id = p.workspace_id and g.id = pe.id and g.sha = pe.guest_commit
        join extension_commits c on c.workspace_id = g.workspace_id and c.id = g.id and c.tree = v.tree and c.retired_at is null and c.seq <= g.seq where pe.project_id = v.project_id and pe.id = v.id))`))) trees.add(tree);
  for (const sha of everything(await closureOf(tx, null, trees))) give.add(sha);
  await tx.execute(sql`insert into project_objects (project_id, sha) select ${projectId}::uuid, n.sha from jsonb_array_elements_text(${JSON.stringify([...give])}::jsonb) n(sha)
    on conflict (project_id, sha) do update set leased_until = null where project_objects.leased_until is not null`);
}

/** Who reads what a project's guests may: its guests, and whoever is invited to be one, by their invite. */
export async function readersOf(db: Db, projectId: string): Promise<Exposure['guests']> {
  const guests = rowsOf<{ id: string; name: string; avatar: Avatar }>(await db.execute(sql`select u.id, ${calledSql(sql`u.id`)} as name, u.avatar from project_guests g join "user" u on u.id = g.user_id where g.project_id = ${projectId}::uuid order by u.id`));
  return [...guests.map((guest) => ({ ...guest, invited: false })), ...(await sentInvites(db, { projectId })).map(({ id, to }) => ({ id: `invite:${id}`, name: to, invited: true }))];
}

/** Who else reads all of a workspace: everyone in it but `userId`, and whoever is invited to it. */
export async function othersIn(db: Db, workspaceId: string, userId: string): Promise<Exposure['guests']> {
  const members = rowsOf<{ id: string; name: string; avatar: Avatar }>(await db.execute(sql`select m.user_id as id, ${calledSql(sql`m.user_id`)} as name, ${avatarSql(sql`m.user_id`)} as avatar from workspace_members m where m.workspace_id = ${workspaceId}::uuid and m.user_id <> ${userId} order by m.user_id`));
  return [...members.map((member) => ({ ...member, invited: false })), ...(await sentInvites(db, { workspaceId })).flatMap(({ id, to, project }) => project ? [] : [{ id: `invite:${id}`, name: to, invited: true }])];
}

/** The extensions a project's guests may read, and whoever joins them. */
export async function openTo(db: Db, projectId: string): Promise<Exposure['open']> {
  return rowsOf<Exposure['open'][number]>(await db.execute(sql`select id, extension_id as "extensionId" from project_extensions where project_id = ${projectId}::uuid and guests order by extension_id, id`));
}

/** What the project uses that its guests can't read yet, for a member to say yes to: each extension's newest version, and
    those held here where they are others. `among`: only these extensions, still with every version that would open. */
export async function exposureOf(db: Db, projectId: string, library: Map<string, Line>, among?: Set<string>): Promise<Exposure> {
  const [project] = rowsOf<{ name: string }>(await db.execute(sql`select name from projects where id = ${projectId}::uuid`));
  const waiting = rowsOf<{ id: string }>(await db.execute(sql`select id from project_extensions where project_id = ${projectId}::uuid and used and not guests`)), held = (await headLocks(db, projectId)).flatMap(({ lock }) => lock).filter((entry) => entry.held);
  const extensions = waiting.filter(({ id }) => !among || among.has(id)).flatMap(({ id }) => [library.get(id) ?? [], held.filter((entry) => entry.id === id)].flat().map(({ extensionId, tree }) => ({ id, extensionId, tree })));
  return { projectId, name: project!.name, guests: await readersOf(db, projectId), open: await openTo(db, projectId), extensions: [...new Map(extensions.map((one) => [`${one.id} ${one.tree}`, one])).values()].sort((a, b) => a.extensionId < b.extensionId ? -1 : 1) };
}

/** Forgets every version guests were given, for a history that starts again. */
export async function ungrant(tx: Db, projectId: string): Promise<void> {
  await tx.execute(sql`delete from project_objects where project_id = ${projectId}::uuid and leased_until is null`);
  await tx.execute(sql`update project_refs set guest_commit = null where project_id = ${projectId}::uuid`);
}
