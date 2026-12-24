/* Media files of shared projects: footage, fonts, comment attachments, anything named by the SHA-256 of its bytes. One copy
   for everyone, at a key nobody can guess from the hash. The server hashes every byte before a file can be named. */
import { sql } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import type { ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { each } from '../objects/ingest';
import { admit, coming, leaseEnd, type Coming } from '../storage';
import { refuseBytes } from '../sync/proxies';

export interface MediaFile { sha256: string; bytes: Uint8Array }
export type MediaRejection = 'hash_mismatch' | 'too_large' | 'try_again';

/** Of `media`, what the caller must send: a member what the workspace doesn't hold, a guest what the project doesn't.
    What needn't be sent is kept for another day. */
export async function missingMedia(db: Db, access: ProjectAccess, media: string[]): Promise<string[]> {
  const held = access.as === 'guest'
    ? sql`select 1 from project_media p where p.project_id = ${access.projectId}::uuid and p.sha256 = m.value and p.state = 'stored' and p.guests`
    : sql`select 1 from workspace_media w where w.workspace_id = ${access.workspaceId}::uuid and w.sha256 = m.value and w.removed_at is null`;
  const missing = rowsOf<{ sha: string }>(await db.execute(sql`select distinct m.value as sha from jsonb_array_elements_text(${JSON.stringify(media)}::jsonb) m where not exists (${held})`)).map((row) => row.sha);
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
  // The update locks each row: cleanup, which locks it too, sees either this or nothing.
  const ready = rowsOf<{ sha256: string; size: string }>(await tx.execute(sql`update media_blobs set last_seen_at = now() where sha256 in ${list(media)} and ready returning sha256, size`)).map((row) => ({ sha256: row.sha256, size: Number(row.size) }));
  await tx.execute(sql`insert into workspace_media (workspace_id, sha256, size, added_by, by_guest, leased_until)
    select ${access.workspaceId}::uuid, r.sha256, r.size, ${userId}, ${access.as === 'guest'}, ${leaseEnd} from ${rows(ready, 'sha256 text, size bigint')} order by r.sha256
    on conflict (workspace_id, sha256) do update set removed_at = null,
      leased_until = case when workspace_media.leased_until is null and workspace_media.removed_at is null then null else excluded.leased_until end`);
  // One the project knew only as kept on a drive, or as removed, is here now.
  await tx.execute(sql`insert into project_media (project_id, sha256, size, state, by, role, guests, leased_until)
    select ${access.projectId}::uuid, r.sha256, r.size, 'stored', ${userId}, ${access.as}, ${access.as === 'guest'}, ${leaseEnd} from ${rows(ready, 'sha256 text, size bigint')} order by r.sha256
    on conflict (project_id, sha256) do update set state = 'stored', size = excluded.size, guests = project_media.guests or excluded.guests,
      by = case project_media.state when 'stored' then project_media.by else excluded.by end, role = case project_media.state when 'stored' then project_media.role else excluded.role end,
      leased_until = case when project_media.leased_until is null then null else excluded.leased_until end`);
  // The project still names it, so the workspace keeps it past the day.
  await tx.execute(sql`update workspace_media w set leased_until = null from project_media p
    where w.workspace_id = ${access.workspaceId}::uuid and p.project_id = ${access.projectId}::uuid and p.sha256 = w.sha256 and p.leased_until is null and w.sha256 in ${list(media)}`);
  return ready.map((row) => row.sha256);
}

/** What of these files the workspace keeps only from now on. */
export async function comingMedia(tx: Db, workspaceId: string, files: { sha256: string; size: number }[]): Promise<Coming> {
  const held = new Map(rowsOf<{ sha256: string; removed: boolean }>(await tx.execute(sql`select sha256, removed_at is not null as removed from workspace_media where workspace_id = ${workspaceId}::uuid and sha256 in ${list(files.map((f) => f.sha256))}`)).map((row) => [row.sha256, row.removed]));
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
