/* A shared project goes to another workspace: the same project, with its history, branches, guests and files, that other
   people have from then on. */
import { and, eq, isNull, sql } from 'drizzle-orm';
import { lockProject, lockWorkspace, memberOf, projectAccess, requireHosting, type Caller } from './access';
import type { Db } from './db/client';
import { projectGuests, projects } from './db/schema';
import { rowsOf } from './db/list';
import { membersOf, named, record, tell, within } from './people';
import { linksChanged } from './reviews/files';
import { admit, heldMedia, heldObject } from './storage';
import { dropUnreached } from './sweep';
import { pushLock } from './sync/lines';
import { takesOnlyProxies } from './sync/proxies';
import { syncError, V2Error } from './v2-error';

const HOLDS = [
  { table: sql.raw('workspace_objects'), key: sql.raw('sha'), gone: sql.raw('dropped_at'), of: sql.raw('project_objects'), held: heldObject },
  { table: sql.raw('workspace_media'), key: sql.raw('sha256'), gone: sql.raw('removed_at'), of: sql.raw('project_media'), held: heldMedia },
];

/** Moves the project, for an owner of where it is who is in the workspace it goes to. */
export async function moveProject(tx: Db, caller: Caller, projectId: string, to: string): Promise<void> {
  const { workspaceId: from } = await projectAccess(tx, caller, projectId);
  if (from === to) return;
  // As a push does, before any row; and both in one order, so two moves never wait for each other.
  const both = [from, to].sort();
  for (const id of both) await pushLock(tx, id);
  for (const id of both) await lockWorkspace(tx, id);
  await lockProject(tx, projectId);
  const access = await projectAccess(tx, caller, projectId);
  // Someone else moved it meanwhile.
  if (access.workspaceId !== from) throw new V2Error(409, 'changed');
  if (access.as !== 'owner') throw new V2Error(403, 'owners_only');
  const { role } = await memberOf(tx, caller, to);
  await requireHosting(tx, to);
  const live = await tx.select({ documentId: projects.documentId }).from(projects).where(and(eq(projects.workspaceId, to), isNull(projects.deletedAt)));
  const [project] = await tx.select({ id: projects.id, name: projects.name, documentId: projects.documentId }).from(projects).where(eq(projects.id, projectId));
  if (live.some(({ documentId }) => documentId === project!.documentId)) throw new V2Error(409, 'project_exists');
  within('projects', live.length);
  // An extension belongs to a workspace, and an id of one is no other's to give.
  if (rowsOf(await tx.execute(sql`select 1 from project_extensions where project_id = ${projectId}::uuid union all select 1 from project_versions where project_id = ${projectId}::uuid limit 1`)).length) throw new V2Error(409, 'has_extensions');
  if (await takesOnlyProxies(tx, to)) {
    const originals = rowsOf<{ sha256: string }>(await tx.execute(sql`select sha256 from project_media where project_id = ${projectId}::uuid and kind = 'original' and state = 'stored' limit 1000`));
    if (originals.length) throw syncError({ code: 'proxies_only', files: originals.map(({ sha256 }) => ({ sha256, name: '', why: 'original' as const })) });
  }
  const its = ({ table, key, of }: typeof HOLDS[number]) => sql`${table} w where w.workspace_id = ${from}::uuid and exists (select 1 from ${of} p where p.project_id = ${projectId}::uuid and p.${key} = w.${key})`;
  let bytes = 0, back = 0;
  for (const hold of HOLDS) {
    const [sum] = rowsOf<{ bytes: string; back: string }>(await tx.execute(sql`select coalesce(sum(s.size) filter (where t.size is null), 0) as bytes, coalesce(sum(s.size) filter (where ${hold.held('t')} and not ${hold.held('s')}), 0) as back
      from (select w.* from ${its(hold)}) s left join ${hold.table} t on t.workspace_id = ${to}::uuid and t.${hold.key} = s.${hold.key}`));
    bytes += Number(sum!.bytes); back += Number(sum!.back);
  }
  // Its review links go with it, and what they keep counts there from now on.
  const [links] = rowsOf<{ bytes: string }>(await tx.execute(sql`select coalesce(sum(f.size), 0) as bytes from review_files f join reviews r on r.id = f.review_id where r.project_id = ${projectId}::uuid`));
  bytes += Number(links!.bytes);
  await admit(tx, { projectId, workspaceId: to, as: role }, caller.userId, { bytes, back });
  // A push in the new workspace must be able to keep files sent before the move. Carry the longer lease,
  // preserving any hold until a push takes the file. A permanent copy on either side wins.
  for (const { table, key, gone, ...hold } of HOLDS) await tx.execute(sql`insert into ${table} as t (workspace_id, ${key}, size, added_by, by_guest, leased_until, ${gone})
    select ${to}::uuid, w.${key}, w.size, w.added_by, w.by_guest, w.leased_until, w.${gone} from ${its({ table, key, gone, ...hold })} order by w.${key}
    on conflict (workspace_id, ${key}) do update set
      leased_until = case when excluded.leased_until is not null then greatest(t.leased_until, excluded.leased_until) end,
      ${gone} = case when excluded.leased_until is not null then t.${gone} end
    where (t.leased_until is not null or t.${gone} is not null) and (excluded.leased_until is not null or excluded.${gone} is null)`);
  await tx.execute(sql`update uploads set workspace_id = ${to}::uuid where project_id = ${projectId}::uuid`);
  await tx.execute(sql`update review_files f set taken_at = null from reviews r where r.id = f.review_id and r.project_id = ${projectId}::uuid`);
  await tx.execute(sql`update reviews set workspace_id = ${to}::uuid where project_id = ${projectId}::uuid`);
  await tx.update(projects).set({ workspaceId: to }).where(eq(projects.id, projectId));
  const there = await membersOf(tx, to), about = { project: { id: projectId, name: project!.name } };
  // Who is in the workspace has it as a member; a guest's place left behind would outlive a removal.
  await tx.delete(projectGuests).where(and(eq(projectGuests.projectId, projectId), sql`${projectGuests.userId} in (select user_id from workspace_members where workspace_id = ${to}::uuid)`));
  await dropUnreached(tx, from);
  await linksChanged(tx, sql`r.project_id = ${projectId}::uuid`);
  const left = (await membersOf(tx, from)).filter((id) => !there.includes(id));
  await tell(tx, left, 'project_moved', { ...about, person: await named(tx, caller.userId) }, caller.userId);
  await record(tx, from, caller.userId, 'project_moved', about);
  await record(tx, to, caller.userId, 'project_created', about);
}
