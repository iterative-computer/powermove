/* What cloud renders are drawn from: which of it somebody must send, and what isn't let off someone's drive.

   A file is a render's when its person sent it (for this render or, within a week, for another in the same workspace), or
   when the render's project has it to give. That one rule (`keyOf`) says what is missing, what a machine may fetch and
   what is gone; nobody learns from any of it what somebody else sent. */
import { and, eq, sql, type SQL } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import { CLOUD_LIMITS, type CloudFile } from '@powermove/registry/wire';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { cloudFiles, cloudRenderFiles } from '../db/schema';
import type { MediaFile, MediaRejection } from '../media/store';
import { each } from '../objects/ingest';
import { admit, heldMedia } from '../storage';
import { guestsKnow } from '../sync/proxies';
import { V2Error } from '../v2-error';

/** Days that what someone sent stays for their next render, and that a video does. */
export const SENT_DAYS = 7, VIDEO_DAYS = 30;
const sentUntil = sql`now() + ${sql.raw(`interval '${SENT_DAYS} days'`)}`;
/** How long whoever was given a key may still be writing to it. Its row stays that long, as nobody's: bytes that land after a
    clean-up are found by the next one, also when whoever wrote them never came back to say so. */
const WRITING = sql.raw(`interval '1 hour'`);
export const newKey = () => `cloud/${crypto.randomUUID()}`;

/** Where the bytes of `f` (cloud_render_files) are for its render `r` (cloud_renders), or null. */
export const keyOf: SQL = sql`coalesce(
  (select c.key from cloud_files c where coalesce(c.render_id, c.workspace_id) in (r.id, r.workspace_id) and c.by = r.by and c.sha256 = f.sha256 and c.attempt is null and c.ready and c.size = f.size and (c.render_id is not null or not f.once) order by c.render_id nulls last limit 1),
  (select b.key from project_media m join projects p on p.id = m.project_id and p.workspace_id = r.workspace_id join workspace_media w on w.workspace_id = p.workspace_id and w.sha256 = m.sha256 and not ${heldMedia('w')} join media_blobs b on b.sha256 = m.sha256 and b.ready
    where m.project_id = r.project_id and m.sha256 = f.sha256 and m.size = f.size and m.state = 'stored' and m.leased_until is null))`;
/** Of a render's files, those that are nowhere: of `among`, or the first hundred of them all. */
export async function missingFrom(db: Db, renderId: string, among?: string[]): Promise<string[]> {
  return rowsOf<{ sha256: string }>(await db.execute(sql`select f.sha256 from cloud_render_files f join cloud_renders r on r.id = f.render_id where r.id = ${renderId}::uuid ${among ? sql`and f.sha256 in ${list(among)}` : sql``} and ${keyOf} is null ${among ? sql`` : sql`limit 100`}`)).map(({ sha256 }) => sha256);
}
export async function fileFor(db: Db, renderId: string, sha256: string): Promise<{ key: string | null; size: number } | null> {
  const [row] = rowsOf<{ key: string | null; size: string }>(await db.execute(sql`select ${keyOf} as key, f.size from cloud_render_files f join cloud_renders r on r.id = f.render_id where r.id = ${renderId}::uuid and f.sha256 = ${sha256}`));
  return row ? { key: row.key, size: Number(row.size) } : null;
}

/** Whether a workspace `w` lets its originals go up for one render, with a yes. */
const letsGo = (w: string) => sql.raw(`(not ${w}.proxies_only or ${w}.cloud_originals)`);
/** Refuses a render's files that are kept off the cloud, unless its person said yes to them and the workspace that keeps them
    so allows it. The app may say what it likes about where a file is from, so each is compared with every project its person
    reads. In a workspace that takes only proxies nobody can tell what a file is that no project gives: it needs a yes too. */
export async function refuseOffCloud(tx: Db, renderId: string): Promise<void> {
  const kept = rowsOf<{ sha256: string }>(await tx.execute(sql`with r as materialized (select * from cloud_renders where id = ${renderId}::uuid),
    f as materialized (select f.sha256, f.size, f.kind, f.once, f.sha256 = any(r.off_cloud) as yes, exists (select 1 from project_media m where m.project_id = r.project_id and m.sha256 = f.sha256 and m.state = 'stored' and m.leased_until is null) as given from cloud_render_files f, r where f.render_id = r.id),
    reads as materialized (select p.id, w.proxies_only, ${letsGo('w')} as lets, exists (select 1 from workspace_members s where s.workspace_id = w.id and s.user_id = r.by) as member
      from r, projects p join workspaces w on w.id = p.workspace_id where p.deleted_at is null and w.deleted_at is null
      and (exists (select 1 from workspace_members s where s.workspace_id = w.id and s.user_id = r.by) or exists (select 1 from project_guests g where g.project_id = p.id and g.user_id = r.by)))
    select distinct f.sha256 from f join project_media m on m.sha256 = f.sha256 join reads on reads.id = m.project_id
      where not f.given and (reads.member or ${guestsKnow}) and (m.state = 'drive' or reads.proxies_only and m.kind = 'original' and m.state <> 'stored') and not (f.yes and reads.lets)
    union select f.sha256 from f, r join workspaces w on w.id = r.workspace_id where w.proxies_only and f.kind = 'media' and not f.given and not (f.yes and ${letsGo('w')})
    limit 1000`)).map(({ sha256 }) => sha256);
  if (kept.length) throw offCloud(kept);
}
export const offCloud = (files: string[]) => new V2Error(403, 'off_cloud', undefined, undefined, { files });

/** Adds to what a render is drawn from (one named as both kinds is `media`), and answers with those somebody must send. What was said yes to, or was made from it,
    is this render's alone, and a copy its person had sent before that isn't kept for another. */
export async function nameFiles(tx: Db, render: { id: string; workspaceId: string; by: string; offCloud: string[] }, files: CloudFile[], again: boolean): Promise<string[]> {
  const named = files.map(({ sha256 }) => sha256), yes = new Set(render.offCloud);
  if (new Set(named).size !== named.length) throw new V2Error(400, 'bad_request');
  if (again) await tx.delete(cloudRenderFiles).where(eq(cloudRenderFiles.renderId, render.id));
  await tx.execute(sql`insert into cloud_render_files as f (render_id, sha256, size, kind, once) select ${render.id}::uuid, r.sha256, r.size, r.kind, r.once
    from ${rows(files.map((file) => ({ ...file, once: file.once || yes.has(file.sha256) })), 'sha256 text, size bigint, kind text, once boolean')} order by r.sha256
    on conflict (render_id, sha256) do update set once = f.once or excluded.once, kind = greatest(f.kind, excluded.kind)`);
  const [all] = rowsOf<{ files: number; bytes: string; wrong: boolean }>(await tx.execute(sql`select count(*)::int as files, sum(f.size) as bytes, exists (select 1 from ${rows(files, 'sha256 text, size bigint')} join cloud_render_files g on g.render_id = ${render.id}::uuid and g.sha256 = r.sha256 and g.size <> r.size) as wrong
    from cloud_render_files f where f.render_id = ${render.id}::uuid`));
  if (all!.wrong) throw new V2Error(400, 'bad_request');
  if (all!.files > CLOUD_LIMITS.files || Number(all!.bytes) > CLOUD_LIMITS.bytes) throw new V2Error(413, 'too_large');
  await refuseOffCloud(tx, render.id);
  // Cleaning up takes the same rows: it either sees this or has taken them, and then they are missing.
  await tx.execute(sql`update cloud_files c set leased_until = case when f.once then now() else ${sentUntil} end from cloud_render_files f where f.render_id = ${render.id}::uuid and f.sha256 in ${list(named)}
    and c.workspace_id = ${render.workspaceId}::uuid and c.render_id is null and c.attempt is null and c.by = ${render.by} and c.sha256 = f.sha256`);
  return missingFrom(tx, render.id, named);
}

/** How a file somebody sends for a render is kept: theirs for a week, or this render's alone. Null: the render has no such file. */
export async function keptAs(db: Db, renderId: string, sha256: string): Promise<{ size: number; once: boolean } | null> {
  const [row] = await db.select({ size: cloudRenderFiles.size, once: cloudRenderFiles.once }).from(cloudRenderFiles).where(and(eq(cloudRenderFiles.renderId, renderId), eq(cloudRenderFiles.sha256, sha256))).limit(1);
  return row ?? null;
}
interface Sender { id: string; workspaceId: string; by: string }
/** The rows of files that somebody sent. What is there already stays as it is, for longer. */
export async function keep(tx: Db, { id, workspaceId, by }: Sender, files: { sha256: string; size: number; once: boolean; key: string; ready: boolean }[]): Promise<{ sha256: string; key: string; ready: boolean }[]> {
  return rowsOf(await tx.execute(sql`insert into cloud_files as c (workspace_id, render_id, by, sha256, size, key, ready, leased_until)
    select ${workspaceId}::uuid, case when r.once then ${id}::uuid end, ${by}, r.sha256, r.size, r.key, r.ready, ${sentUntil} from ${rows(files, 'sha256 text, size bigint, once boolean, key text, ready boolean')} order by r.sha256
    on conflict (coalesce(render_id, workspace_id), by, sha256) where attempt is null do update set leased_until = excluded.leased_until, at = case when c.ready then c.at else now() end returning c.sha256, c.key, c.ready`));
}
/** Stores small files that arrived whole. `open` holds the render as one that still takes files. */
export async function storeSmall(data: Data, bucket: R2Bucket, sender: Sender, open: (tx: Db) => Promise<unknown>, files: MediaFile[]): Promise<{ stored: string[]; rejected: { sha256: string; code: MediaRejection }[] }> {
  const rejected: { sha256: string; code: MediaRejection }[] = [], good: { file: MediaFile; once: boolean }[] = [];
  for (const file of new Map(files.map((file) => [file.sha256, file])).values()) {
    const as = await keptAs(data.db, sender.id, file.sha256);
    if (!as || await sha256Hex(file.bytes) !== file.sha256 || as.size !== file.bytes.length) rejected.push({ sha256: file.sha256, code: 'hash_mismatch' });
    else good.push({ file, once: as.once });
  }
  if (!good.length) return { stored: [], rejected };
  // Written down before the bytes are, so that none are ever left that nobody knows of.
  const at = new Map((await data.tx(async (tx) => {
    const here = new Set(rowsOf<{ sha256: string }>(await tx.execute(sql`select c.sha256 from cloud_files c join ${rows(good.map(({ file, once }) => ({ sha256: file.sha256, once })), 'sha256 text, once boolean')} on r.sha256 = c.sha256
      and coalesce(c.render_id, c.workspace_id) = case when r.once then ${sender.id}::uuid else ${sender.workspaceId}::uuid end where c.by = ${sender.by} and c.attempt is null`)).map(({ sha256 }) => sha256));
    await admit(tx, { projectId: null, workspaceId: sender.workspaceId, as: 'member', render: { id: sender.id, attempt: null } }, sender.by, { bytes: good.reduce((sum, { file }) => here.has(file.sha256) ? sum : sum + file.bytes.length, 0), back: 0 });
    await open(tx);
    return keep(tx, sender, good.map(({ file, once }) => ({ sha256: file.sha256, size: file.bytes.length, once, key: newKey(), ready: false })));
  })).map((row) => [row.sha256, row]));
  const written = good.filter(({ file }) => !at.get(file.sha256)!.ready);
  await each(written, async ({ file }) => { await bucket.put(at.get(file.sha256)!.key, file.bytes); });
  const stored = new Set(rowsOf<{ sha256: string }>(await data.db.execute(sql`update cloud_files c set ready = true from ${rows([...at.values()], 'sha256 text, key text')} where c.key = r.key and c.by is not null returning c.sha256`)).map(({ sha256 }) => sha256));
  // The render ended meanwhile, or the file came another way: these bytes are nobody's.
  await each(written.filter(({ file }) => !stored.has(file.sha256)), async ({ file }) => { await bucket.delete(at.get(file.sha256)!.key); });
  return { stored: [...stored], rejected: [...rejected, ...good.filter(({ file }) => !stored.has(file.sha256)).map(({ file }) => ({ sha256: file.sha256, code: 'try_again' as const }))] };
}

/** Holds a render as one that takes what is being sent: its person's files until all are there, or its newest attempt's video.
    Ending it waits for this, and this for that. A video is alone in it: what else its attempt sends waits too. */
export async function stillTakes(tx: Db, { id, attempt }: { id: string; attempt: number | null }): Promise<void> {
  const [open] = rowsOf(await tx.execute(sql`select 1 from cloud_renders where id = ${id}::uuid and ${attempt === null ? sql`state in ('preparing', 'sending')` : sql`ended_at is null and attempt = ${attempt} and state in ('starting', 'drawing', 'checking')`} ${attempt === null ? sql`for share` : sql`for update`}`));
  if (!open) throw attempt === null ? new V2Error(409, 'changed') : new V2Error(410, 'over');
}
/** A large file that is up, and was read back: what its person sent, or a video, for an hour unless the render takes it.
    Finished twice at once, it is kept once. */
export async function keepUpload(tx: Db, { id, attempt }: { id: string; attempt: number | null }, { id: uploadId, workspaceId, userId, sha, size, key }: { id: string; workspaceId: string; userId: string; sha: string; size: number; key: string }): Promise<void> {
  if (attempt !== null) { await tx.insert(cloudFiles).values({ id: uploadId, workspaceId, renderId: id, attempt, by: userId, sha256: sha, size, key, leasedUntil: new Date(Date.now() + 3_600_000) }).onConflictDoNothing({ target: cloudFiles.id }); return; }
  const as = await keptAs(tx, id, sha);
  if (!as || as.size !== size) throw new V2Error(409, 'changed');
  const [kept] = await keep(tx, { id, workspaceId, by: userId }, [{ sha256: sha, size, once: as.once, key, ready: true }]);
  if (kept!.key === key || kept!.ready) return;
  // A small one's row, whose bytes haven't come: it has these now, and those are nobody's if they still do.
  await tx.execute(sql`update cloud_files set key = ${key}, ready = true where key = ${kept!.key}`);
  await tx.insert(cloudFiles).values({ workspaceId, renderId: id, sha256: sha, size: 0, key: kept!.key, ready: false, leasedUntil: sql`now() + ${WRITING}` });
}

/** Ends the lease of what nobody may have any more. A suspended workspace keeps its own for whoever looks into it. */
export const letGo = (db: Db) => db.execute(sql`update cloud_files c set leased_until = now() where leased_until > now() and not exists (select 1 from workspace_members m where m.workspace_id = c.workspace_id and m.user_id = c.by)
  and not exists (select 1 from workspaces w where w.id = c.workspace_id and w.suspended_at is not null)`);
/** Over, and none that an open render is drawn from. */
const over = sql`c.leased_until <= now() and not exists (select 1 from cloud_renders r join cloud_render_files f on f.render_id = r.id and f.sha256 = c.sha256 where r.ended_at is null and r.workspace_id = c.workspace_id and r.by = c.by and c.attempt is null and (c.render_id = r.id or c.render_id is null and not f.once))
  and (c.render_id is not null and c.attempt is null or not exists (select 1 from workspaces w where w.id = c.workspace_id and w.suspended_at is not null))`;
/** Deletes what is over: the bytes under their row's lock, then the row, or for a while only whose it was. Whether there may be more. */
export async function sweepFiles(data: Data, bucket: R2Bucket, most = 500): Promise<boolean> {
  const found = rowsOf<{ id: string }>(await data.db.execute(sql`select c.id from cloud_files c where ${over} order by c.leased_until limit ${most}`));
  await each(found, ({ id }) => data.tx(async (tx) => {
    const [file] = rowsOf<{ key: string; writing: boolean }>(await tx.execute(sql`select c.key, c.attempt is null and c.at > now() - ${WRITING} as writing from cloud_files c where c.id = ${id}::uuid and ${over} for update of c skip locked`));
    if (!file) return;
    await bucket.delete(file.key);
    if (file.writing) await tx.update(cloudFiles).set({ by: null, size: 0, ready: false, leasedUntil: sql`${cloudFiles.at} + ${WRITING}` }).where(eq(cloudFiles.id, id));
    else await tx.delete(cloudFiles).where(eq(cloudFiles.id, id));
  }));
  return found.length === most;
}
