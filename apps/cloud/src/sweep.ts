/* What workspaces no longer keep: uploads and objects no push wanted, what was held for 30 days, and projects deleted
   that long ago. Runs before the object sweep (gc.ts), which deletes the bytes of what nobody needs any more. */
import { sql } from 'drizzle-orm';
import type { Data, Db } from './db/client';
import { list, rows, rowsOf } from './db/list';
import { letGo } from './cloud/files';
import { closureOf, everything } from './objects/closure';
import { dropUpload, type Buckets, type Upload } from './media/uploads';
import { endReviews, sweepReviews } from './reviews/files';
import { heldObject, HOLD_DAYS } from './storage';
import { purgeBranches } from './sync/branches';

const held = sql.raw(`interval '${HOLD_DAYS} days'`);
/** Rows one statement takes, so it never holds its locks for long. */
const BATCH = 5000;

export async function sweepStorage(data: Data, buckets: Pick<Buckets, 'MEDIA' | 'REVIEWS'>): Promise<void> {
  const { db } = data;
  await purgeDeleted(data, buckets);
  await purgeBranches(data);
  // Someone taken out can't go on with what they were sending.
  await db.execute(sql`update uploads u set expires_at = now() - interval '1 second' where expires_at > now()
    and not exists (select 1 from workspace_members m where m.workspace_id = u.workspace_id and m.user_id = u.user_id) and not exists (select 1 from project_guests g where g.project_id = u.project_id and g.user_id = u.user_id)`);
  const over = rowsOf<Pick<Upload, 'id' | 'kind' | 'key' | 'multipartId'>>(await db.execute(sql`select id, kind, key, multipart_id as "multipartId" from uploads where expires_at < now() order by expires_at limit 200`));
  for (const upload of over) await dropUpload(data, buckets, upload, sql`expires_at < now()`);
  // The bytes go with the next look at the renders in the cloud.
  await letGo(db);

  await batches(() => db.execute(sql`delete from project_objects where leased_until < now() and ctid = any(array(select ctid from project_objects where leased_until < now() limit ${BATCH})) returning 1`));
  // A guest reads nothing their project's workspace doesn't keep.
  // One that was held already when it was sent again is held on, from when it was.
  await batches(() => db.execute(sql`update workspace_objects set leased_until = null where ctid = any(array(select ctid from workspace_objects where leased_until < now() and dropped_at is not null limit ${BATCH})) and leased_until < now() returning 1`));
  await db.execute(sql`update workspace_media set leased_until = null where leased_until < now() and removed_at is not null`);
  const past = sql`(w.leased_until < now() or w.dropped_at < now() - ${held} and w.leased_until is null)`;
  await batches(() => db.execute(sql`with gone as (
      delete from workspace_objects w where ${past}
        and ctid = any(array(select ctid from workspace_objects w where ${past} limit ${BATCH})) returning workspace_id, sha
    ), read as (delete from project_objects po using gone, projects p where p.id = po.project_id and p.workspace_id = gone.workspace_id and po.sha = gone.sha)
    select 1 from gone`));
  await db.execute(sql`delete from project_media where leased_until < now()`);
  // What a lapse took goes only when this run has just made sure that nobody paid for it (lapse.ts).
  await db.execute(sql`delete from workspace_media w where (leased_until < now() or removed_at < now() - ${held} and leased_until is null)
    and not exists (select 1 from storage_removals r where r.workspace_id = w.workspace_id and r.sha256 = w.sha256 and r.done_at is not null and (r.confirmed_at is null or r.confirmed_at < now() - interval '1 hour'))`);
  await sweepBlobs(data, buckets.MEDIA);
  await sweepReviews(data, buckets.REVIEWS);
}

async function batches(once: () => Promise<unknown>): Promise<void> {
  while (rowsOf(await once()).length === BATCH) { /* again */ }
}

const nobodys = sql`last_seen_at < now() - interval '24 hours' and not exists (select 1 from workspace_media w where w.sha256 = media_blobs.sha256)`;
/** Media bytes nobody holds. A file stops being `ready` first, so that nobody is given it while its bytes go; the row is
    locked while they do, so a new upload of the same file waits and then stores its own. */
async function sweepBlobs(data: Data, bucket: R2Bucket): Promise<void> {
  const going = rowsOf<{ sha256: string }>(await data.db.execute(sql`update media_blobs set ready = false where ${nobodys} and sha256 in (select sha256 from media_blobs where ${nobodys} limit 500) returning sha256`));
  for (const { sha256 } of going) {
    await data.tx(async (tx) => {
      const [blob] = rowsOf<{ key: string }>(await tx.execute(sql`select key from media_blobs where sha256 = ${sha256} and not ready and ${nobodys} for update`));
      if (!blob) return;
      await bucket.delete(blob.key);
      await tx.execute(sql`delete from media_blobs where sha256 = ${sha256}`);
    });
  }
}

const pastHold = sql`(p.deleted_at < now() - ${held} or w.deleted_at < now() - ${held}) and p.suspended_at is null and w.suspended_at is null`;
/** Projects and workspaces deleted 30 days ago. A workspace's own row stays, for its billing records. Suspended ones stay
    whole, for whoever looks into them. Each is looked at again under the lock a restore takes: one that came back in the
    last moment stays whole too. */
async function purgeDeleted(data: Data, buckets: Pick<Buckets, 'MEDIA' | 'REVIEWS'>): Promise<void> {
  const { db } = data;
  const gone = rowsOf<{ id: string; workspace_id: string }>(await db.execute(sql`select p.id, p.workspace_id from projects p join workspaces w on w.id = p.workspace_id where ${pastHold} limit 50`));
  for (const { id, workspace_id } of gone) {
    const open = rowsOf<Pick<Upload, 'id' | 'kind' | 'key' | 'multipartId'>>(await db.execute(sql`select id, kind, key, multipart_id as "multipartId" from uploads where project_id = ${id}::uuid`));
    for (const upload of open) await dropUpload(data, buckets, upload, sql`exists (select 1 from projects p join workspaces w on w.id = p.workspace_id where p.id = uploads.project_id and ${pastHold})`);
    await data.tx(async (tx) => {
      await tx.execute(sql`select 1 from workspaces where id = ${workspace_id}::uuid for update`);
      const went = rowsOf(await tx.execute(sql`delete from projects p using workspaces w where w.id = p.workspace_id and p.id = ${id}::uuid and ${pastHold} and not exists (select 1 from uploads where project_id = p.id) returning 1`));
      if (!went.length) return;
      // They were held as part of the project, for as long as it was.
      await dropUnreached(tx, workspace_id, sql`now() - ${held} - interval '1 minute'`);
    });
  }
  await data.tx(async (tx) => {
    const empty = rowsOf<{ id: string }>(await tx.execute(sql`select id from workspaces w where w.deleted_at < now() - ${held} and w.suspended_at is null
      and not exists (select 1 from projects p where p.workspace_id = w.id) order by id for update`)), these = sql`(select r.id from ${rows(empty, 'id uuid')})`;
    await endReviews(tx, sql`r.workspace_id in ${these}`);
    for (const table of ['workspace_extensions', 'extension_commits', 'extension_blocks', 'extension_origins', 'guest_content', 'libraries', 'workspace_members', 'workspace_invites', 'workspace_activity', 'review_reports']) await tx.execute(sql`delete from ${sql.raw(table)} where workspace_id in ${these}`);
    await tx.execute(sql`update workspace_objects set dropped_at = now() - ${held} - interval '1 minute', leased_until = null where workspace_id in ${these} and dropped_at is null`);
    await tx.execute(sql`update workspace_media set removed_at = now() - ${held} - interval '1 minute', leased_until = null where workspace_id in ${these} and removed_at is null`);
  });
}

/** Drops what no history of the workspace reaches any more: it can't be read from now on, and goes after 30 days. What was
    sent and not pushed yet has its lease to run out. Under the workspace's lock (`lockWorkspace`). */
export async function dropUnreached(tx: Db, workspaceId: string, at = sql`now()`): Promise<void> {
  const commits = rowsOf<{ sha: string; tree: string }>(await tx.execute(sql`select c.sha, l.tree from (
      select c.sha from project_commits c join projects p on p.id = c.project_id where p.workspace_id = ${workspaceId}::uuid and c.retired_at is null
      union select sha from extension_commits where workspace_id = ${workspaceId}::uuid and retired_at is null
    ) c join object_links l on l.sha = c.sha`));
  const versions = rowsOf<{ tree: string }>(await tx.execute(sql`select distinct v.tree from project_versions v join projects p on p.id = v.project_id where p.workspace_id = ${workspaceId}::uuid`));
  const kept = [...commits.map(({ sha }) => sha), ...everything(await closureOf(tx, null, [...commits, ...versions].map(({ tree }) => tree)))];
  await tx.execute(sql`update workspace_objects set dropped_at = ${at} where workspace_id = ${workspaceId}::uuid and dropped_at is null and leased_until is null and sha not in ${list(kept)}`);
  await tx.execute(sql`delete from project_objects po using projects p, workspace_objects w where p.id = po.project_id and p.workspace_id = ${workspaceId}::uuid and w.workspace_id = p.workspace_id and w.sha = po.sha and ${heldObject('w')}`);
  await tx.execute(sql`update workspace_media w set removed_at = ${at} where workspace_id = ${workspaceId}::uuid and removed_at is null and leased_until is null
    and not exists (select 1 from project_media m join projects p on p.id = m.project_id where p.workspace_id = w.workspace_id and m.sha256 = w.sha256 and m.state = 'stored')`);
}
