/* What a workspace stores, and whether more may be added. Everything counts once per workspace, for as long as we keep it:
   old versions, uploads under way, and what is held for deletion. Asked when bytes are admitted, never when they are
   pushed: what is stored already was let in. */
import { sql, type SQL } from 'drizzle-orm';
import type { ProjectAccess } from './access';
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

export interface Usage { used: number; held: number; uploading: number }
export async function usage(db: Db, workspaceId: string, guest?: string): Promise<Usage> {
  const theirs = (table: string): SQL => guest === undefined ? sql`` : table === 'uploads' ? sql`and user_id = ${guest} and by_guest` : sql`and added_by = ${guest} and by_guest`;
  const [row] = rowsOf<{ objects: string; media: string; held: string; uploading: string }>(await db.execute(sql`select
    (select coalesce(sum(size), 0) from workspace_objects where workspace_id = ${workspaceId}::uuid ${theirs('objects')}) as objects,
    (select coalesce(sum(size), 0) from workspace_media where workspace_id = ${workspaceId}::uuid ${theirs('media')}) as media,
    (select coalesce(sum(size), 0) from workspace_objects where workspace_id = ${workspaceId}::uuid and dropped_at is not null ${theirs('objects')})
      + (select coalesce(sum(size), 0) from workspace_media where workspace_id = ${workspaceId}::uuid and removed_at is not null ${theirs('media')}) as held,
    (select coalesce(sum(size), 0) from uploads where workspace_id = ${workspaceId}::uuid ${theirs('uploads')}) as uploading`));
  const uploading = Number(row!.uploading);
  return { used: Number(row!.objects) + Number(row!.media) + uploading, held: Number(row!.held), uploading };
}

/** Lets `bytes` more into the project's workspace or refuses. In a transaction, nothing else is let in until it ends. */
export async function admit(tx: Db, access: ProjectAccess, userId: string, bytes: number): Promise<void> {
  if (bytes <= 0) return;
  await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`storage:${access.workspaceId}`}))`);
  const limit = await storageLimit(tx, access.workspaceId);
  const { used } = await usage(tx, access.workspaceId);
  // How full the workspace is, and on what plan, isn't a guest's to know.
  const told = access.as === 'guest' ? { used: 0, limit: 0, needed: bytes } : { used, limit, needed: bytes };
  if (!limit) throw syncError({ code: 'plan_required', ...told });
  if (used + bytes > limit) throw syncError({ code: 'storage_full', ...told });
  if (access.as !== 'guest') return;
  const theirs = await usage(tx, access.workspaceId, userId), share = Math.floor(limit * GUEST_SHARE);
  if (theirs.used + bytes > share) throw syncError({ code: 'guest_storage_full', used: theirs.used, limit: share, needed: bytes });
}
