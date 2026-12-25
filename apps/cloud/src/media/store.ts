/* Media files of shared projects: footage, fonts, comment attachments, anything named by the SHA-256 of its bytes. One copy
   for everyone, at a key nobody can guess from the hash. The server hashes every byte before a file can be named. */
import { sql, type SQL } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import type { MediaKind } from '@powermove/registry/wire';
import type { ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { each } from '../objects/ingest';
import { admit, coming, heldMedia, leaseEnd, type Coming } from '../storage';
import { pushLock } from '../sync/lines';
import { refuseBytes, takesOnlyProxies } from '../sync/proxies';

export interface MediaFile { sha256: string; bytes: Uint8Array }
export type MediaRejection = 'hash_mismatch' | 'too_large' | 'try_again';

/** Whether the workspace has a file to give: its bytes are here, and one of its projects stores it. What someone sent and
    then left on a drive is nobody's to take, and goes with its lease. */
export const hasToGive = (workspaceId: string, sha256: SQL): SQL => sql`exists (select 1 from workspace_media w join project_media g on g.sha256 = w.sha256 and g.state = 'stored' join projects gp on gp.id = g.project_id and gp.workspace_id = w.workspace_id
  where w.workspace_id = ${workspaceId}::uuid and w.sha256 = ${sha256} and not ${heldMedia('w')})`;
/** Locks the workspace's files, so that cleanup, which locks them too, waits for what is decided about them. */
export const lockMedia = (tx: Db, workspaceId: string, media: string[]) => tx.execute(sql`select 1 from workspace_media where workspace_id = ${workspaceId}::uuid and sha256 in ${list(media)} order by sha256 for update`);
/** Ends the lease of files a project stores for good, and any hold. Nothing else keeps one past its day. */
export const keepMedia = (tx: Db, workspaceId: string, media: string[]) => tx.execute(sql`update workspace_media w set leased_until = null, removed_at = null where w.workspace_id = ${workspaceId}::uuid and w.leased_until is not null and w.sha256 in ${list(media)}
  and exists (select 1 from project_media m join projects p on p.id = m.project_id where p.workspace_id = w.workspace_id and m.sha256 = w.sha256 and m.state = 'stored' and m.leased_until is null)`);
/** Stores in a project, on a member's word, files their workspace has to give: ones it doesn't know, and ones it knows as
    `over`. */
export async function takeMedia(tx: Db, { projectId, workspaceId, as }: ProjectAccess, userId: string, media: string[], over: 'drive' | 'removed', kind: MediaKind = 'other'): Promise<void> {
  if (!media.length) return;
  await lockMedia(tx, workspaceId, media);
  const there = rowsOf<{ sha256: string; size: string }>(await tx.execute(sql`select f.sha256, f.size from workspace_media f where f.workspace_id = ${workspaceId}::uuid and f.sha256 in ${list(media)} and ${hasToGive(workspaceId, sql`f.sha256`)}`)).map((row) => ({ sha256: row.sha256, size: Number(row.size) }));
  // One given by name is refused even when it isn't here; one a version only names, just when this would store it.
  await refuseBytes(tx, projectId, workspaceId, over === 'drive' ? media : there.map(({ sha256 }) => sha256), [over]);
  await tx.execute(sql`insert into project_media as m (project_id, sha256, size, state, kind, by, role) select ${projectId}::uuid, r.sha256, r.size, 'stored', ${kind}, ${userId}, ${as} from ${rows(there, 'sha256 text, size bigint')} order by r.sha256
    on conflict (project_id, sha256) do update set state = 'stored', size = excluded.size ${over === 'drive' ? sql`, by = excluded.by, role = excluded.role, at = now()` : sql``} where m.state = ${over}`);
  await keepMedia(tx, workspaceId, media);
}

/** Of `media`, what the caller must send: a member what the workspace hasn't to give, a guest what the project hasn't.
    What needn't be sent is kept for another day. */
export async function missingMedia(db: Db, access: ProjectAccess, media: string[]): Promise<string[]> {
  const held = access.as === 'guest'
    ? sql`select 1 from project_media p where p.project_id = ${access.projectId}::uuid and p.sha256 = m.value and p.state = 'stored' and p.guests`
    : null;
  const missing = rowsOf<{ sha: string }>(await db.execute(sql`select distinct m.value as sha from jsonb_array_elements_text(${JSON.stringify(media)}::jsonb) m where not ${held ? sql`exists (${held})` : hasToGive(access.workspaceId, sql`m.value`)}`)).map((row) => row.sha);
  const left = new Set(missing), kept = media.filter((sha) => !left.has(sha));
  if (kept.length) {
    await db.execute(sql`update workspace_media set leased_until = ${leaseEnd} where workspace_id = ${access.workspaceId}::uuid and leased_until is not null and sha256 in ${list(kept)}`);
    await db.execute(sql`update project_media set leased_until = ${leaseEnd} where project_id = ${access.projectId}::uuid and leased_until is not null and sha256 in ${list(kept)}`);
  }
  return missing;
}

/** Records that the caller sent these files to the project: it and its workspace hold them, for a day unless a push
    names them. Returns those whose bytes are there. */
export async function giveMedia(tx: Db, access: ProjectAccess, userId: string, media: string[]): Promise<string[]> {
  // Asked here, however the bytes came and however long that took: a push may have named one an original since.
  if (await takesOnlyProxies(tx, access.workspaceId)) {
    await pushLock(tx, access.workspaceId);
    await refuseBytes(tx, access.projectId, access.workspaceId, media);
  }
  // The update locks each row: cleanup, which locks it too, sees either this or nothing.
  const ready = rowsOf<{ sha256: string; size: string }>(await tx.execute(sql`update media_blobs set last_seen_at = now() where sha256 in ${list(media)} and ready returning sha256, size`)).map((row) => ({ sha256: row.sha256, size: Number(row.size) }));
  await tx.execute(sql`insert into workspace_media (workspace_id, sha256, size, added_by, by_guest, leased_until)
    select ${access.workspaceId}::uuid, r.sha256, r.size, ${userId}, ${access.as === 'guest'}, ${leaseEnd} from ${rows(ready, 'sha256 text, size bigint')} order by r.sha256
    on conflict (workspace_id, sha256) do update set leased_until = case when workspace_media.leased_until is null and workspace_media.removed_at is null then null else excluded.leased_until end`);
  // One the project knew only as kept on a drive, or as removed, is here now.
  await tx.execute(sql`insert into project_media (project_id, sha256, size, state, by, role, guests, leased_until)
    select ${access.projectId}::uuid, r.sha256, r.size, 'stored', ${userId}, ${access.as}, ${access.as === 'guest'}, ${leaseEnd} from ${rows(ready, 'sha256 text, size bigint')} order by r.sha256
    on conflict (project_id, sha256) do update set state = 'stored', size = excluded.size, guests = project_media.guests or excluded.guests,
      by = case project_media.state when 'stored' then project_media.by else excluded.by end, role = case project_media.state when 'stored' then project_media.role else excluded.role end,
      leased_until = case when project_media.leased_until is null then null else excluded.leased_until end`);
  await keepMedia(tx, access.workspaceId, media);
  return ready.map((row) => row.sha256);
}

/** What of these files the workspace keeps only from now on. */
export async function comingMedia(tx: Db, workspaceId: string, files: { sha256: string; size: number }[]): Promise<Coming> {
  const held = new Map(rowsOf<{ sha256: string; removed: boolean }>(await tx.execute(sql`select sha256, ${heldMedia('m')} as removed from workspace_media m where workspace_id = ${workspaceId}::uuid and sha256 in ${list(files.map((f) => f.sha256))}`)).map((row) => [row.sha256, row.removed]));
  return coming(files, ({ sha256 }) => held.get(sha256), ({ size }) => size);
}

/** Stores small files that arrived whole. */
export async function storeMedia(data: Data, bucket: R2Bucket, access: ProjectAccess, userId: string, files: MediaFile[]): Promise<{ stored: string[]; rejected: { sha256: string; code: MediaRejection }[] }> {
  const rejected: { sha256: string; code: MediaRejection }[] = [], good: MediaFile[] = [];
  for (const file of new Map(files.map((file) => [file.sha256, file])).values()) {
    if (await sha256Hex(file.bytes) === file.sha256) good.push(file);
    else rejected.push({ sha256: file.sha256, code: 'hash_mismatch' });
  }
  if (!good.length) return { stored: [], rejected };
  await refuseBytes(data.db, access.projectId, access.workspaceId, good.map(({ sha256 }) => sha256));
  const sizes = good.map(({ sha256, bytes }) => ({ sha256, size: bytes.length }));
  await data.tx(async (tx) => admit(tx, access, userId, await comingMedia(tx, access.workspaceId, sizes)));
  const blobs = new Map(rowsOf<{ sha256: string; key: string; ready: boolean }>(await data.db.execute(sql`
    insert into media_blobs (sha256, key, size) select r.sha256, 'media/' || gen_random_uuid(), r.size from ${rows(sizes, 'sha256 text, size bigint')} order by r.sha256
    on conflict (sha256) do update set last_seen_at = now() returning sha256, key, ready`)).map((row) => [row.sha256, row]));
  await each(good.filter((file) => !blobs.get(file.sha256)!.ready), async (file) => { await bucket.put(blobs.get(file.sha256)!.key, file.bytes); });
  const stored = await data.tx(async (tx) => {
    await admit(tx, access, userId, await comingMedia(tx, access.workspaceId, sizes));
    // The key is asked for again: cleanup may have deleted this row and its bytes since.
    await tx.execute(sql`update media_blobs b set ready = true from ${rows([...blobs.values()], 'sha256 text, key text')} where b.sha256 = r.sha256 and b.key = r.key`);
    return giveMedia(tx, access, userId, good.map((file) => file.sha256));
  });
  const there = new Set(stored);
  rejected.push(...good.filter((file) => !there.has(file.sha256)).map(({ sha256 }) => ({ sha256, code: 'try_again' as const })));
  return { stored, rejected };
}
