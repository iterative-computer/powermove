/* What an owner does about a workspace's storage: files only old versions use can be taken out, held for 30 days, and put
   back until then. */
import { eq, sql } from 'drizzle-orm';
import type { MediaKind } from '@powermove/registry/wire';
import { ownerOf, projectAccess, type Caller } from '../access';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { closureOf, mediaIn } from '../objects/closure';
import { projects } from '../db/schema';
import { guestsOf, membersOf, named, record, tell } from '../people';
import { admit, heldMedia, HOLD_DAYS } from '../storage';
import { lockStorage } from '../billing/storage';
import { storageLimit } from '../billing/workspace-plan';
import { syncError, V2Error } from '../v2-error';
import { pushLock } from './lines';
import { heads } from './refs';
import { isOpen } from './renders';

/** What the newest version of any project's branches names, the one its guests are still on, and any someone was asked to
    render. A project or a branch that was deleted may be restored, so it counts. */
export async function inUse(db: Db, workspaceId: string): Promise<Set<string>> {
  const newest = rowsOf<{ tree: string }>(await db.execute(sql`select l.tree from projects p join object_links l on l.sha in (select unnest(array[f.commit, f.guest_commit]) from ${heads} f where f.project_id = p.id
    union select r.commit from render_requests r where r.project_id = p.id and ${isOpen}) where p.workspace_id = ${workspaceId}::uuid`));
  return new Set(await mediaIn(db, null, (await closureOf(db, null, newest.map(({ tree }) => tree))).files));
}

export async function oldMedia(db: Db, workspaceId: string) {
  const used = await inUse(db, workspaceId);
  const files = rowsOf<{ sha256: string; size: string; kind: MediaKind; projects: { id: string; name: string }[] }>(await db.execute(sql`select w.sha256, w.size, min(m.kind) as kind, jsonb_agg(jsonb_build_object('id', p.id, 'name', p.name) order by p.name) as projects
    from workspace_media w join project_media m on m.sha256 = w.sha256 and m.state = 'stored' join projects p on p.id = m.project_id and p.workspace_id = w.workspace_id
    where w.workspace_id = ${workspaceId}::uuid and w.removed_at is null and w.leased_until is null and p.deleted_at is null group by w.sha256, w.size order by w.size desc, w.sha256`));
  return files.filter(({ sha256 }) => !used.has(sha256)).map((file) => ({ ...file, size: Number(file.size) }));
}

export async function removeMedia(data: Data, caller: Caller, workspaceId: string, media: string[]) {
  return data.tx(async (tx) => {
    await ownerOf(tx, caller, workspaceId);
    // No push may start to use one between the look and the removal.
    await pushLock(tx, workspaceId);
    await ownerOf(tx, caller, workspaceId, { hold: true });
    const used = await inUse(tx, workspaceId), blocking = media.filter((sha256) => used.has(sha256));
    if (blocking.length) throw syncError({ code: 'in_use', media: blocking });
    const gone = await takeOut(tx, workspaceId, media);
    if (gone.removed.length) await record(tx, workspaceId, caller.userId, 'media_removed', {});
    return gone;
  });
}

/** Takes a finished project's footage out of the cloud: every file no other project stores. The edit and its history stay, and
    the files are held as any others taken out. */
export async function finishProject(data: Data, caller: Caller, projectId: string) {
  return data.tx(async (tx) => {
    const { workspaceId, as } = await projectAccess(tx, caller, projectId);
    if (as !== 'owner') throw new V2Error(403, 'owners_only');
    await pushLock(tx, workspaceId);
    await ownerOf(tx, caller, workspaceId, { hold: true });
    if (rowsOf(await tx.execute(sql`select 1 from render_requests r where r.project_id = ${projectId}::uuid and ${isOpen}`)).length) throw new V2Error(409, 'render_waiting');
    const files = rowsOf<{ sha256: string }>(await tx.execute(sql`select m.sha256 from project_media m where m.project_id = ${projectId}::uuid and m.state = 'stored'
      and not exists (select 1 from project_media o join projects p on p.id = o.project_id and p.workspace_id = ${workspaceId}::uuid where o.sha256 = m.sha256 and o.state = 'stored' and o.project_id <> m.project_id)`)).map(({ sha256 }) => sha256);
    const removed = await takeOut(tx, workspaceId, files), [project] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, projectId)).limit(1);
    if (removed.removed.length) {
      const detail = { project: project!, person: await named(tx, caller.userId) };
      await tell(tx, [...await membersOf(tx, workspaceId), ...await guestsOf(tx, projectId)], 'project_finished', detail, caller.userId);
      await record(tx, workspaceId, caller.userId, 'project_finished', { project: project! });
    }
    return removed;
  });
}

async function takeOut(tx: Db, workspaceId: string, media: string[]) {
  const gone = rowsOf<{ sha256: string; size: string }>(await tx.execute(sql`update workspace_media w set removed_at = now(), leased_until = null where workspace_id = ${workspaceId}::uuid and not ${heldMedia('w')} and sha256 in ${list(media)} returning sha256, size`));
  await tx.execute(sql`update project_media m set state = 'removed' from projects p where p.id = m.project_id and p.workspace_id = ${workspaceId}::uuid and m.state = 'stored' and m.sha256 in ${list(gone.map(({ sha256 }) => sha256))}`);
  return { removed: gone.map(({ sha256 }) => sha256), bytes: gone.reduce((sum, { size }) => sum + Number(size), 0), freedAt: new Date(Date.now() + HOLD_DAYS * 86_400_000).toISOString() };
}

export async function restoreMedia(data: Data, caller: Caller, workspaceId: string, media: string[]) {
  return data.tx(async (tx) => {
    await ownerOf(tx, caller, workspaceId, { hold: true });
    const named = sql`exists (select 1 from project_media m join projects p on p.id = m.project_id where p.workspace_id = ${workspaceId}::uuid and m.sha256 = w.sha256 and m.state = 'removed')
      and not exists (select 1 from storage_removals r where r.workspace_id = w.workspace_id and r.sha256 = w.sha256 and r.done_at is not null)`;
    const these = sql`w.workspace_id = ${workspaceId}::uuid and w.removed_at is not null and w.sha256 in ${list(media)} and ${named}`;
    // Room for it, as for anything that comes in. Once there is no plan nothing does, but what is there can be put back.
    await lockStorage(tx, workspaceId);
    const [{ size }] = rowsOf<{ size: string }>(await tx.execute(sql`select coalesce(sum(w.size) filter (where ${heldMedia('w')}), 0) as size from workspace_media w where ${these}`)) as [{ size: string }];
    if (await storageLimit(tx, workspaceId)) await admit(tx, { projectId: null, workspaceId, as: 'owner' }, caller.userId, { bytes: 0, back: Number(size) });
    const back = rowsOf<{ sha256: string }>(await tx.execute(sql`update workspace_media w set removed_at = null, leased_until = null where ${these} returning w.sha256`)).map(({ sha256 }) => sha256);
    await tx.execute(sql`update project_media m set state = 'stored' from projects p where p.id = m.project_id and p.workspace_id = ${workspaceId}::uuid and m.state = 'removed' and m.sha256 in ${list(back)}`);
    if (back.length) await record(tx, workspaceId, caller.userId, 'media_restored', {});
    return { restored: back };
  });
}
