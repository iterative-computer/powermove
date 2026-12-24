import { Hono, type Context } from 'hono';
import { and, asc, desc, eq, sql } from 'drizzle-orm';
import { ExtensionTrust, type PersonAction } from '@powermove/registry/wire';
import { callerOf, memberOf, ownerOf, projectAccess } from '../access';
import type { Db } from '../db/client';
import { extensionBlocks, guestReads, guestVersions, projects } from '../db/schema';
import type { Env } from '../env';
import { blockedAmong } from '../extension-trust';
import { guestsOf, membersOf, named, peopleById, record, tell } from '../people';
import { requirePerson } from '../person';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';

const same = (a: string[], b: string[]) => a.length === b.length && new Set([...a, ...b]).size === a.length;
const projectOf = async (tx: Db, id: string) => {
  const [row] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, id)).limit(1);
  return row!;
};
async function memberOfProject(c: Context<Env>, tx: Db, projectId: string, hold?: 'change') {
  const access = await projectAccess(tx, callerOf(c), projectId, { hold });
  if (access.as === 'guest') throw new V2Error(403, 'members_only');
  return access;
}

/** Mounted on /v2/workspaces. */
export const blockRoutes = new Hono<Env>()
  .get('/:workspaceId/blocks', async (c) => {
    const { workspaceId } = ExtensionTrust.Blocks.Req.shape.params.parse(c.req.param()), { db } = c.var.data;
    await memberOf(db, callerOf(c), workspaceId);
    const rows = await db.select().from(extensionBlocks).where(eq(extensionBlocks.workspaceId, workspaceId)).orderBy(desc(extensionBlocks.createdAt), asc(extensionBlocks.tree));
    const people = await peopleById(db, rows.map((row) => row.blockedBy), true);
    return c.json({ items: rows.map((row) => ({ cloudId: row.cloudId, tree: row.tree, reason: row.reason, by: people.get(row.blockedBy!) ?? null, createdAt: row.createdAt.toISOString() })) });
  })
  .put('/:workspaceId/blocks/:tree', async (c) => {
    const caller = callerOf(c), { workspaceId, tree } = ExtensionTrust.Block.Req.shape.params.parse(c.req.param());
    const { cloudId, reason } = await bodyOf(c, ExtensionTrust.Block.Req.shape.body);
    await c.var.data.tx(async (tx) => {
      await ownerOf(tx, caller, workspaceId, { hold: true });
      const made = await tx.insert(extensionBlocks).values({ workspaceId, tree, cloudId, reason, blockedBy: caller.userId }).onConflictDoNothing().returning({ tree: extensionBlocks.tree });
      if (!made.length) return;
      const detail = { extension: { id: cloudId, tree }, reason };
      await tell(tx, await membersOf(tx, workspaceId), 'extension_blocked', { ...detail, person: await named(tx, caller.userId) }, caller.userId);
      await record(tx, workspaceId, caller.userId, 'extension_blocked', detail);
    });
    return c.body(null, 204);
  })
  .delete('/:workspaceId/blocks/:tree', async (c) => {
    const caller = callerOf(c), { workspaceId, tree } = ExtensionTrust.Unblock.Req.shape.params.parse(c.req.param());
    await ownerOf(c.var.data.db, caller, workspaceId);
    await requirePerson(c, 'unblock_extension', { workspaceId, tree });
    await c.var.data.tx(async (tx) => {
      await ownerOf(tx, caller, workspaceId, { hold: true });
      const [gone] = await tx.delete(extensionBlocks).where(and(eq(extensionBlocks.workspaceId, workspaceId), eq(extensionBlocks.tree, tree))).returning();
      if (gone) await record(tx, workspaceId, caller.userId, 'extension_unblocked', { extension: { id: gone.cloudId, tree } });
    });
    return c.body(null, 204);
  });

/** A member's signed yes about one version and exactly the guests it was shown to concern. */
async function yes(c: Context<Env>, action: Extract<PersonAction, 'accept_guest_change' | 'widen_guest_reading'>) {
  const caller = callerOf(c), { projectId } = ExtensionTrust.Accept.Req.shape.params.parse(c.req.param());
  const version = await bodyOf(c, ExtensionTrust.Accept.Req.shape.body), { cloudId, tree } = version, readers = [...new Set(version.readers)].sort();
  await memberOfProject(c, c.var.data.db, projectId);
  await requirePerson(c, action, { projectId, cloudId, tree, readers });
  await c.var.data.tx(async (tx) => {
    // Held against the project, so nobody joins it and no push lands while this is decided.
    const { workspaceId } = await memberOfProject(c, tx, projectId, 'change');
    if (!same(readers, await guestsOf(tx, projectId))) throw new V2Error(409, 'changed');
    if ((await blockedAmong(tx, workspaceId, [tree])).size) throw new V2Error(409, 'blocked');
    const detail = { project: await projectOf(tx, projectId), extension: { id: cloudId, tree } };
    if (action === 'widen_guest_reading') {
      await tx.insert(guestReads).values({ projectId, cloudId, tree, readers, approvedBy: caller.userId }).onConflictDoNothing();
      await record(tx, workspaceId, caller.userId, 'guests_may_read', detail);
      return;
    }
    const [newest] = await tx.select().from(guestVersions).where(and(eq(guestVersions.projectId, projectId), eq(guestVersions.cloudId, cloudId))).orderBy(desc(guestVersions.seenAt)).limit(1);
    if (newest?.tree !== tree || newest.state === 'undone') throw new V2Error(409, 'changed');
    if (newest.state === 'accepted') return;
    await tx.update(guestVersions).set({ state: 'accepted', readers, decidedBy: caller.userId, decidedAt: sql`now()` })
      .where(and(eq(guestVersions.projectId, projectId), eq(guestVersions.cloudId, cloudId), eq(guestVersions.tree, tree)));
    await tell(tx, newest.authorId ? [newest.authorId] : [], 'guest_change_accepted', { ...detail, person: await named(tx, caller.userId) }, caller.userId);
    await record(tx, workspaceId, caller.userId, 'guest_change_accepted', { ...detail, ...(newest.authorId && { person: await named(tx, newest.authorId) }) });
  });
  return c.body(null, 204);
}

/** Mounted on /v2/projects. */
export const guestVersionRoutes = new Hono<Env>()
  .get('/:projectId/extension-trust', async (c) => {
    const { projectId } = ExtensionTrust.Get.Req.shape.params.parse(c.req.param()), { db } = c.var.data;
    const access = await projectAccess(db, callerOf(c), projectId), member = access.as !== 'guest';
    const [blocked, versions, readers] = await Promise.all([
      db.select({ tree: extensionBlocks.tree }).from(extensionBlocks).where(eq(extensionBlocks.workspaceId, access.workspaceId)).orderBy(asc(extensionBlocks.tree)),
      db.select().from(guestVersions).where(eq(guestVersions.projectId, projectId)).orderBy(desc(guestVersions.seenAt), asc(guestVersions.tree)),
      guestsOf(db, projectId),
    ]);
    const people = await peopleById(db, [...versions.flatMap((row) => [row.authorId, row.decidedBy]), ...readers], member);
    const person = (id: string | null) => people.get(id!) ?? null;
    return c.json({
      blocked: blocked.map((row) => row.tree), readers: readers.map((id) => person(id)!).filter(Boolean),
      guestVersions: versions.map((row) => ({ cloudId: row.cloudId, tree: row.tree, base: row.base, by: person(row.authorId), state: row.state, pushedAt: row.seenAt.toISOString(), decidedBy: person(row.decidedBy), decidedAt: row.decidedAt?.toISOString() ?? null })),
    });
  })
  .post('/:projectId/guest-versions/accept', (c) => yes(c, 'accept_guest_change'))
  .post('/:projectId/guest-reads', (c) => yes(c, 'widen_guest_reading'))
  .post('/:projectId/guest-versions/undo', async (c) => {
    const caller = callerOf(c), { projectId } = ExtensionTrust.Undo.Req.shape.params.parse(c.req.param());
    const { cloudId, tree } = await bodyOf(c, ExtensionTrust.Undo.Req.shape.body);
    await c.var.data.tx(async (tx) => {
      const { workspaceId } = await memberOfProject(c, tx, projectId, 'change');
      const [undone] = await tx.update(guestVersions).set({ state: 'undone', decidedBy: caller.userId, decidedAt: sql`now()` })
        .where(and(eq(guestVersions.projectId, projectId), eq(guestVersions.cloudId, cloudId), eq(guestVersions.tree, tree), eq(guestVersions.state, 'waiting'))).returning();
      if (!undone) throw new V2Error(409, 'changed');
      const detail = { project: await projectOf(tx, projectId), extension: { id: cloudId, tree } };
      await tell(tx, undone.authorId ? [undone.authorId] : [], 'guest_change_undone', { ...detail, person: await named(tx, caller.userId) }, caller.userId);
      await record(tx, workspaceId, caller.userId, 'guest_change_undone', detail);
    });
    return c.body(null, 204);
  });
