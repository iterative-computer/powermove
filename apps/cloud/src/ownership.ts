/* Everyone always owns a workspace, and one of them is their default: what a request that names none is about. Whoever ends
   someone's ownership of one, theirs or another's, holds their ownerships first (`holdOwnerships`) and then sees to it that
   they still have both (`keepsOne`). */
import { and, asc, eq, isNull, sql } from 'drizzle-orm';
import type { Db } from './db/client';
import { list, rowsOf } from './db/list';
import { user } from './db/auth-schema';
import { workspaceMembers, workspaces } from './db/schema';
import { V2Error } from './v2-error';

/** Locks a workspace as `lockWorkspace` does, with every other one that `people` own, always in the same order: so two
    that would each end one of a person's last two ownerships wait for each other. */
export async function holdOwnerships(tx: Db, workspaceId: string, people: string[]): Promise<void> {
  await tx.execute(sql`select 1 from "user" where id in ${list(people)} order by id for no key update`);
  await tx.execute(sql`select 1 from workspaces w where w.id = ${workspaceId}::uuid or w.deleted_at is null and exists (select 1 from workspace_members m where m.workspace_id = w.id and m.role = 'owner' and m.user_id in ${list(people)}) order by w.id for no key update`);
}

/** After an ownership of theirs ended: the default moves to another workspace they own. Whoever ends their own last one is
    refused; someone it is done to gets a new one, as with a new account. */
export async function keepsOne(tx: Db, userId: string, theirDoing: boolean): Promise<void> {
  const owned = await tx.select({ id: workspaces.id, defaultOf: workspaces.defaultOf }).from(workspaces)
    .innerJoin(workspaceMembers, and(eq(workspaceMembers.workspaceId, workspaces.id), eq(workspaceMembers.userId, userId), eq(workspaceMembers.role, 'owner')))
    .where(isNull(workspaces.deletedAt)).orderBy(sql`${workspaces.suspendedAt} is not null`, asc(workspaces.createdAt), asc(workspaces.id));
  if (!owned.length && theirDoing) throw new V2Error(409, 'last_workspace');
  if (owned.some((one) => one.defaultOf === userId)) return;
  await tx.update(workspaces).set({ defaultOf: null }).where(eq(workspaces.defaultOf, userId));
  // One can be the default of one person only.
  const next = owned.find((one) => one.defaultOf === null);
  if (next) await tx.update(workspaces).set({ defaultOf: userId }).where(eq(workspaces.id, next.id));
  else await tx.execute(sql`select personal_workspace(id, name, email) from ${user} where id = ${userId}`);
}

/** The owners of a workspace. */
export const ownersIn = async (tx: Db, workspaceId: string) =>
  rowsOf<{ id: string }>(await tx.execute(sql`select user_id as id from workspace_members where workspace_id = ${workspaceId}::uuid and role = 'owner' order by user_id`)).map(({ id }) => id);
