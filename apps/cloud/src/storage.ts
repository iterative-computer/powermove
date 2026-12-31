/* What a workspace stores, and whether more may be added. Everything counts once per workspace, for as long as we keep it:
   old versions, uploads under way, and what is held for deletion. Asked when bytes are admitted, never when they are
   pushed: what is stored already was let in. */
import { sql, type SQL } from 'drizzle-orm';
import type { Place } from './access';
import { admitPastPlan, lockStorage, storageDisputed } from './billing/storage';
import { storageLimit } from './billing/workspace-plan';
import type { Db } from './db/client';
import { rowsOf } from './db/list';
import { syncError } from './v2-error';

/** The part of a workspace's storage one guest may fill, so that nobody they work with is locked out by them. */
const GUEST_SHARE = 1 / 5;
/** Days that what is taken out of the cloud, and what a deleted project held, stays before its bytes go. */
export const HOLD_DAYS = 30;
/** Hours that what was sent waits for a push that wants it. */
export const LEASE_HOURS = 24;
export const leaseEnd = sql`now() + ${sql.raw(`interval '${LEASE_HOURS} hours'`)}`;

/** Whether a workspace only holds one for deletion. Sent again, it is there for as long as its lease, and nothing of its
    hold is lost if no push wants it. */
export const heldObject = (row: string) => sql.raw(`(${row}.dropped_at is not null and ${row}.leased_until is null)`);
export const heldMedia = (row: string) => sql.raw(`(${row}.removed_at is not null and ${row}.leased_until is null)`);

/** The files of a workspace's review links, as `f`: videos, and the pictures beside them and their notes. */
const reviewFiles = (workspaceId: string) => sql`from review_files f join reviews r on r.id = f.review_id where r.workspace_id = ${workspaceId}::uuid`;
/** What cloud renders take of a workspace's storage: their files, whole or on their way, and what an open one keeps free for its video. */
const cloudBytes = (workspaceId: string): SQL => sql`(select coalesce(sum(size), 0) from cloud_files c where workspace_id = ${workspaceId}::uuid and (attempt is null or exists (select 1 from cloud_renders r where r.video_id = c.id)))
  + (select coalesce(sum(size), 0) from uploads where workspace_id = ${workspaceId}::uuid and render_id is not null and attempt is null)
  + (select coalesce(sum(room), 0) from cloud_renders where workspace_id = ${workspaceId}::uuid and ended_at is null)`;
export const cloudStored = async (db: Db, workspaceId: string) => Number(rowsOf<{ bytes: string }>(await db.execute(sql`select ${cloudBytes(workspaceId)} as bytes`))[0]!.bytes);

/** `uploading` goes by itself, within days: uploads that aren't finished, and what is there for renders in the cloud. */
export interface Usage { used: number; held: number; uploading: number }
export async function usage(db: Db, workspaceId: string, guest?: string): Promise<Usage> {
  // A guest sends no video.
  const links = (which: SQL): SQL => guest === undefined ? sql`(select coalesce(sum(f.size), 0) ${reviewFiles(workspaceId)} ${which})` : sql`0`;
  const theirs = (table: string): SQL => guest === undefined ? sql`` : table === 'uploads' ? sql`and user_id = ${guest} and by_guest` : sql`and added_by = ${guest} and by_guest`;
  const [row] = rowsOf<{ objects: string; media: string; held: string; uploading: string; cloud: string }>(await db.execute(sql`select
    (select coalesce(sum(size), 0) from workspace_objects where workspace_id = ${workspaceId}::uuid ${theirs('objects')}) as objects,
    (select coalesce(sum(size), 0) from workspace_media where workspace_id = ${workspaceId}::uuid ${theirs('media')}) + ${links(sql``)} as media,
    (select coalesce(sum(size), 0) from workspace_objects o where workspace_id = ${workspaceId}::uuid and ${heldObject('o')} ${theirs('objects')})
      + (select coalesce(sum(size), 0) from workspace_media m where workspace_id = ${workspaceId}::uuid and ${heldMedia('m')} ${theirs('media')}) + ${links(sql`and f.taken_at is not null`)} as held,
    (select coalesce(sum(size), 0) from uploads where workspace_id = ${workspaceId}::uuid and render_id is null ${theirs('uploads')}) as uploading, ${guest === undefined ? cloudBytes(workspaceId) : sql`0`} as cloud`));
  const uploading = Number(row!.uploading) + Number(row!.cloud);
  return { used: Number(row!.objects) + Number(row!.media) + uploading, held: Number(row!.held), uploading };
}

/** What comes in: `bytes` the workspace doesn't hold, and `back`, those it holds for deletion and would keep again. */
export interface Coming { bytes: number; back: number }
/** `removed`: whether the workspace holds one for deletion, or undefined when it doesn't hold it. */
export const coming = <T>(items: T[], removed: (item: T) => boolean | undefined, size: (item: T) => number): Coming => items.reduce((sum, item) => {
  const was = removed(item);
  return was === undefined ? { ...sum, bytes: sum.bytes + size(item) } : was ? { ...sum, back: sum.back + size(item) } : sum;
}, { bytes: 0, back: 0 });
/** Lets them into the project's workspace or refuses. In a transaction, nothing else is let in until it ends. */
export async function admit(tx: Db, access: Place, userId: string, { bytes, back }: Coming): Promise<void> {
  if (bytes <= 0 && back <= 0) return;
  await lockStorage(tx, access.workspaceId);
  const limit = await storageLimit(tx, access.workspaceId);
  const { used, held } = await usage(tx, access.workspaceId);
  // How full the workspace is, and on what plan, isn't a guest's to know.
  const told = access.as === 'guest' ? { used: 0, limit: 0, needed: bytes } : { used, limit, needed: bytes };
  if (!limit) throw syncError({ code: 'plan_required', ...told });
  // A guest's is never paid for past the plan.
  if (used + bytes > limit && access.as === 'guest') throw syncError({ code: 'storage_full', ...told });
  if (await storageDisputed(tx, access.workspaceId)) throw syncError({ code: 'payment_needed', ...told });
  if (used + bytes > limit) await admitPastPlan(tx, access.workspaceId, { before: used, used: used + bytes, live: used + bytes + back - held, render: access.render !== undefined }, told);
  if (access.as !== 'guest') return;
  const theirs = await usage(tx, access.workspaceId, userId), share = Math.floor(limit * GUEST_SHARE);
  if (theirs.used + bytes > share) throw syncError({ code: 'guest_storage_full', used: theirs.used, limit: share, needed: bytes });
}
