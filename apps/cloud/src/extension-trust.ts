/* Which extension versions may run, and how, where other people's code meets a project. The server keeps this by the
   exact version (its git tree), never by who pushed last or what a lock says:

   - `stampVersion` is called by the push, for every extension version it brings to a project, and says whether that
     version carries a guest's change nobody accepted.
   - `waitingAmong` is what a move of a library line checks: a waiting version never gets there.
   - `guestsMayRead` is a member's yes to new source for a project's guests.
   - `blockedAmong` is an owner's stop, for the whole workspace. */
import { and, desc, eq, inArray, ne, or, sql } from 'drizzle-orm';
import type { Caller, ProjectAccess } from './access';
import type { Db } from './db/client';
import { extensionBlocks, guestReads, guestVersions } from './db/schema';

export interface Version { cloudId: string; tree: string }

/** Records a version a push brings to a project, and answers whether it is to run in the sandbox. A guest's always is,
    until a member accepts exactly it. So is one a member made `from` a waiting version: `from` are this extension's
    trees in the pushed commit's parents, as the server read them from its own objects, not as the pusher tells it.
    Not for a version the workspace's library already has: that is nobody's change. */
export async function stampVersion(tx: Db, caller: Caller, access: ProjectAccess, version: Version & { base: string | null; from: string[] }): Promise<{ waiting: boolean }> {
  const { projectId } = access, { cloudId, tree, base } = version;
  // What it was made from here, or the same code waiting in another project of the workspace, under any id.
  const [parent] = await tx.select({ authorId: guestVersions.authorId }).from(guestVersions).where(and(ne(guestVersions.state, 'accepted'), or(
    version.from.length ? and(eq(guestVersions.projectId, projectId), eq(guestVersions.cloudId, cloudId), inArray(guestVersions.tree, version.from)) : undefined,
    and(eq(guestVersions.tree, tree), sql`${guestVersions.projectId} in (select id from projects where workspace_id = ${access.workspaceId}::uuid)`),
  ))).orderBy(desc(guestVersions.seenAt)).limit(1);
  if (access.as === 'guest' || parent) {
    const [row] = await tx.insert(guestVersions).values({ projectId, cloudId, tree, base, authorId: access.as === 'guest' ? caller.userId : parent!.authorId })
      .onConflictDoUpdate({ target: [guestVersions.projectId, guestVersions.cloudId, guestVersions.tree],
        // Accepted stays accepted: the yes was to this very tree. One that was undone is offered again.
        set: { seenAt: sql`clock_timestamp()`, state: sql`case when ${guestVersions.state} = 'accepted' then ${guestVersions.state} else 'waiting' end` } })
      .returning({ state: guestVersions.state });
    return { waiting: row!.state !== 'accepted' };
  }
  // Accepted here before, and pushed again: it is the newest once more.
  await tx.update(guestVersions).set({ seenAt: sql`clock_timestamp()` }).where(and(eq(guestVersions.projectId, projectId), eq(guestVersions.cloudId, cloudId), eq(guestVersions.tree, tree)));
  return { waiting: false };
}

/** Those of `trees` that carry a guest's change nobody accepted, in any project of the workspace. */
export async function waitingAmong(tx: Db, workspaceId: string, trees: string[]): Promise<Set<string>> {
  if (!trees.length) return new Set();
  const rows = await tx.select({ tree: guestVersions.tree }).from(guestVersions)
    .where(and(inArray(guestVersions.tree, trees), sql`${guestVersions.projectId} in (select id from projects where workspace_id = ${workspaceId}::uuid)`))
    .groupBy(guestVersions.tree).having(sql`not bool_or(${guestVersions.state} = 'accepted')`);
  return new Set(rows.map((row) => row.tree));
}
/** Those of `trees` the workspace's owners blocked. */
export async function blockedAmong(tx: Db, workspaceId: string, trees: string[]): Promise<Set<string>> {
  if (!trees.length) return new Set();
  const rows = await tx.select({ tree: extensionBlocks.tree }).from(extensionBlocks).where(and(eq(extensionBlocks.workspaceId, workspaceId), inArray(extensionBlocks.tree, trees)));
  return new Set(rows.map((row) => row.tree));
}
/** Whether a member said yes to a project's guests reading this version. */
export async function guestsMayRead(tx: Db, projectId: string, { cloudId, tree }: Version): Promise<boolean> {
  const [row] = await tx.select({ tree: guestReads.tree }).from(guestReads).where(and(eq(guestReads.projectId, projectId), eq(guestReads.cloudId, cloudId), eq(guestReads.tree, tree))).limit(1);
  return row !== undefined;
}
