/* What a project's guests may read. A member's yes is kept per project and extension (`project_extensions.guests`) and
   covers its later versions. `settle` works out, whenever a project or a line it uses moves, whether every extension has
   one: if so guests are given the newest versions, and until then they stay on the last ones they were given. */
import { sql } from 'drizzle-orm';
import type { Exposure } from '@powermove/registry/wire';
import type { Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { closureOf, everything, locksOf, manifestsOf } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { sentInvites } from '../invites';
import { calledSql } from '../people';
import { headLock, projectRef, type Line } from './refs';

/** The lines of a project's extensions, and of what those need. A guest's own copy brings nothing in by what it says it
    needs: that would be a way to ask what else the library has. */
async function usesOf(tx: Db, projectId: string, lock: LockEntry[], library: Map<string, Line>): Promise<Set<string>> {
  const byExtension = new Map([...library.values()].map((line) => [line.extensionId, line.id]));
  const guests = new Set(rowsOf<{ id: string; tree: string }>(await tx.execute(sql`select id, tree from project_versions where project_id = ${projectId}::uuid and guest_mark`)).map(({ id, tree }) => `${id} ${tree}`));
  const held = lock.filter((entry) => entry.held && !guests.has(`${entry.id} ${entry.tree}`)), manifests = await manifestsOf(tx, held.map(({ tree }) => tree));
  const uses = new Set<string>(), waiting = [...lock.map(({ id }) => id), ...held.flatMap(({ tree }) => manifests.get(tree)?.dependsOn ?? []).flatMap((id) => byExtension.get(id) ?? [])];
  for (let id = waiting.pop(); id !== undefined; id = waiting.pop()) {
    const line = library.get(id);
    if (!line || uses.has(id)) continue;
    uses.add(id);
    waiting.push(...line.dependsOn.flatMap((needed) => byExtension.get(needed) ?? []));
  }
  return uses;
}

/** Brings what the project uses, and what its guests may read, up to its newest version and the library's. Answers with
    what they would read for the first time, when there is anyone to read it. Under the workspace's push lock. */
export async function settle(tx: Db, projectId: string, library: Map<string, Line>): Promise<Exposure | null> {
  const ref = await projectRef(tx, projectId);
  if (!ref) return null;
  const lock = await headLock(tx, projectId), uses = await usesOf(tx, projectId, lock, library), used = [...uses].map((id) => library.get(id)!);
  // Held here and on no line yet, an extension is source like any other.
  const own = lock.filter(({ id }) => !library.has(id));
  // An extension a guest brought is theirs already, also once it has a line.
  await tx.execute(sql`insert into project_extensions (project_id, id, extension_id, used, guests)
    select ${projectId}::uuid, r.id, r."extensionId", true, exists (select 1 from project_versions v where v.project_id = ${projectId}::uuid and v.id = r.id and v.role = 'guest' and v.held and v.base is null)
    from ${rows([...used, ...own].map(({ id, extensionId }) => ({ id, extensionId })), 'id text, "extensionId" text')} on conflict (project_id, id) do update set used = true`);
  await tx.execute(sql`update project_extensions set used = false where project_id = ${projectId}::uuid and used and id not in ${list([...uses, ...own.map(({ id }) => id)])}`);
  const allowed = new Set(rowsOf<{ id: string }>(await tx.execute(sql`select id from project_extensions where project_id = ${projectId}::uuid and guests`)).map(({ id }) => id));

  // A line moves on for guests once all that its newest version needs may be read; the project once all it names may.
  const byExtension = new Map(used.map((line) => [line.extensionId, line])), closed = new Set(used.filter(({ id }) => !allowed.has(id)).map(({ id }) => id));
  for (let grew = true; grew;) {
    grew = false;
    for (const line of used) if (!closed.has(line.id) && line.dependsOn.some((id) => closed.has(byExtension.get(id)?.id ?? ''))) { closed.add(line.id); grew = true; }
  }
  const open = used.filter(({ id }) => !closed.has(id));
  await tx.execute(sql`update project_extensions pe set guest_commit = r.commit from ${rows(open.map(({ id, commit }) => ({ id, commit })), 'id text, commit text')} where pe.project_id = ${projectId}::uuid and pe.id = r.id`);
  const whole = lock.every(({ id }) => allowed.has(id));
  if (whole) await tx.execute(sql`update project_refs set guest_commit = commit where project_id = ${projectId}::uuid`);
  await grant(tx, projectId, whole, open);

  const exposure = await exposureOf(tx, projectId, library);
  return exposure.extensions.length && exposure.guests.length ? exposure : null;
}

/** Records what guests may read from now on: the project's versions when `whole`, and the lines that moved for them. */
async function grant(tx: Db, projectId: string, whole: boolean, lines: Line[]): Promise<void> {
  const trees = new Set(lines.map(({ tree }) => tree)), give = new Set<string>();
  // Line commits name nobody and hold no names of files, so all of them go: two Macs need them to find what both had.
  for (const { sha } of rowsOf<{ sha: string }>(await tx.execute(sql`select c.sha from extension_commits c join projects p on p.workspace_id = c.workspace_id and p.id = ${projectId}::uuid
    where c.id in ${list(lines.map(({ id }) => id))} and c.retired_at is null`))) give.add(sha);
  if (whole) {
    for (const { sha, tree } of rowsOf<{ sha: string; tree: string }>(await tx.execute(sql`select c.sha, l.tree from project_commits c join object_links l on l.sha = c.sha where c.project_id = ${projectId}::uuid and c.retired_at is null
      and not exists (select 1 from project_objects o where o.project_id = c.project_id and o.sha = c.sha and o.leased_until is null)`))) { give.add(sha); trees.add(tree); }
    await tx.execute(sql`update project_media set guests = true where project_id = ${projectId}::uuid and leased_until is null and not guests`);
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
  const guests = rowsOf<{ id: string; name: string }>(await db.execute(sql`select u.id, ${calledSql(sql`u.id`)} as name from project_guests g join "user" u on u.id = g.user_id where g.project_id = ${projectId}::uuid order by u.id`));
  return [...guests.map((guest) => ({ ...guest, invited: false })), ...(await sentInvites(db, { projectId })).map(({ id, to }) => ({ id: `invite:${id}`, name: to, invited: true }))];
}

/** Who else reads all of a workspace: everyone in it but `userId`, and whoever is invited to it. */
export async function othersIn(db: Db, workspaceId: string, userId: string): Promise<Exposure['guests']> {
  const members = rowsOf<{ id: string; name: string }>(await db.execute(sql`select m.user_id as id, ${calledSql(sql`m.user_id`)} as name from workspace_members m where m.workspace_id = ${workspaceId}::uuid and m.user_id <> ${userId} order by m.user_id`));
  return [...members.map((member) => ({ ...member, invited: false })), ...(await sentInvites(db, { workspaceId })).flatMap(({ id, to, project }) => project ? [] : [{ id: `invite:${id}`, name: to, invited: true }])];
}

/** The extensions a project's guests may read, and whoever joins them. */
export async function openTo(db: Db, projectId: string): Promise<Exposure['open']> {
  return rowsOf<Exposure['open'][number]>(await db.execute(sql`select id, extension_id as "extensionId" from project_extensions where project_id = ${projectId}::uuid and guests order by extension_id, id`));
}

/** What the project uses that its guests can't read yet, for a member to say yes to: each extension's newest version, and
    the one held here where that is another. */
export async function exposureOf(db: Db, projectId: string, library: Map<string, Line>): Promise<Exposure> {
  const [project] = rowsOf<{ name: string }>(await db.execute(sql`select name from projects where id = ${projectId}::uuid`));
  const waiting = rowsOf<{ id: string }>(await db.execute(sql`select id from project_extensions where project_id = ${projectId}::uuid and used and not guests`)), held = (await headLock(db, projectId)).filter((entry) => entry.held);
  const extensions = waiting.flatMap(({ id }) => [library.get(id) ?? [], held.find((entry) => entry.id === id) ?? []].flat().map(({ extensionId, tree }) => ({ id, extensionId, tree })));
  return { projectId, name: project!.name, guests: await readersOf(db, projectId), open: await openTo(db, projectId), extensions: [...new Map(extensions.map((one) => [`${one.id} ${one.tree}`, one])).values()].sort((a, b) => a.extensionId < b.extensionId ? -1 : 1) };
}

/** Forgets every version guests were given, for a history that starts again. */
export async function ungrant(tx: Db, projectId: string): Promise<void> {
  await tx.execute(sql`delete from project_objects where project_id = ${projectId}::uuid and leased_until is null`);
  await tx.execute(sql`update project_refs set guest_commit = null where project_id = ${projectId}::uuid`);
}
