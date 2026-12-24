/* What an owner does about a workspace's storage: files only old versions use can be taken out, held for 30 days, and put
   back until then. */
import { sql } from 'drizzle-orm';
import type { MediaKind } from '@powermove/registry/wire';
import { ownerOf, type Caller } from '../access';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { closureOf, mediaIn } from '../objects/closure';
import { record } from '../people';
import { HOLD_DAYS } from '../storage';
import { syncError } from '../v2-error';
import { pushLock } from './lines';
import { isOpen } from './renders';

/** What the newest version of any project names, the one its guests are still on, and any someone was asked to render. A project that was deleted may be
    restored, so it counts. */
async function inUse(db: Db, workspaceId: string): Promise<Set<string>> {
  const heads = rowsOf<{ tree: string }>(await db.execute(sql`select l.tree from projects p join object_links l on l.sha in (select unnest(array[f.commit, f.guest_commit]) from project_refs f where f.project_id = p.id
    union select r.commit from render_requests r where r.project_id = p.id and ${isOpen}) where p.workspace_id = ${workspaceId}::uuid`));
  return new Set(await mediaIn(db, null, (await closureOf(db, null, heads.map(({ tree }) => tree))).files));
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
    const gone = rowsOf<{ sha256: string; size: string }>(await tx.execute(sql`update workspace_media set removed_at = now(), leased_until = null where workspace_id = ${workspaceId}::uuid and removed_at is null and sha256 in ${list(media)} returning sha256, size`));
    await tx.execute(sql`update project_media m set state = 'removed' from projects p where p.id = m.project_id and p.workspace_id = ${workspaceId}::uuid and m.state = 'stored' and m.sha256 in ${list(gone.map(({ sha256 }) => sha256))}`);
    if (gone.length) await record(tx, workspaceId, caller.userId, 'media_removed', {});
    return { removed: gone.map(({ sha256 }) => sha256), bytes: gone.reduce((sum, { size }) => sum + Number(size), 0), freedAt: new Date(Date.now() + HOLD_DAYS * 86_400_000).toISOString() };
  });
}

export async function restoreMedia(data: Data, caller: Caller, workspaceId: string, media: string[]) {
  return data.tx(async (tx) => {
    await ownerOf(tx, caller, workspaceId, { hold: true });
    const named = sql`exists (select 1 from project_media m join projects p on p.id = m.project_id where p.workspace_id = ${workspaceId}::uuid and m.sha256 = w.sha256 and m.state = 'removed')`;
    const back = rowsOf<{ sha256: string }>(await tx.execute(sql`update workspace_media w set removed_at = null where w.workspace_id = ${workspaceId}::uuid and w.removed_at is not null and w.sha256 in ${list(media)} and ${named} returning w.sha256`)).map(({ sha256 }) => sha256);
    await tx.execute(sql`update project_media m set state = 'stored' from projects p where p.id = m.project_id and p.workspace_id = ${workspaceId}::uuid and m.state = 'removed' and m.sha256 in ${list(back)}`);
    if (back.length) await record(tx, workspaceId, caller.userId, 'media_restored', {});
    return { restored: back };
  });
}
