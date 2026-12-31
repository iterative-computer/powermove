import { Hono } from 'hono';
import { and, asc, eq, isNull, sql } from 'drizzle-orm';
import { PICTURE_BYTES, Projects } from '@powermove/registry/wire';
import { callerOf, lockProject, memberOf, notFound, ownerOf, projectAccess, requireHosting, type Caller, type ProjectAccess } from '../access';
import type { Db } from '../db/client';
import { user } from '../db/auth-schema';
import { projectGuests, projectPictures, projects, publishers, workspaceMembers } from '../db/schema';
import type { Env } from '../env';
import { readJsonLimited } from '../body';
import { closeInvitesFor, sentInvites } from '../invites';
import { moveProject } from '../moving';
import { guestsOf, limited, membersOf, named, ownersOf, personColumns, record, stillHeld, tell, toPerson, within } from '../people';
import { projectDto, sharedWith, withDocument } from '../projects';
import { linksChanged, shareReviews } from '../reviews/files';
import { settle } from '../sync/guests';
import { pushLock } from '../sync/lines';
import { libraryOf } from '../sync/refs';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';

const idOf = (c: { req: { param(): Record<string, string> } }) => Projects.Get.Req.shape.params.parse(c.req.param()).projectId;
const membersOnly = () => new V2Error(403, 'members_only');
/** As `projectAccess`, for what only an owner of the project's workspace does. */
async function ownerOfProject(tx: Db, caller: Caller, projectId: string): Promise<ProjectAccess> {
  const access = await projectAccess(tx, caller, projectId, { hold: 'change' });
  if (access.as !== 'owner') throw new V2Error(403, 'owners_only');
  return access;
}
const about = async (tx: Db, id: string) => {
  const [row] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, id)).limit(1);
  return row!;
};
/** Ends a guest's access; false when they weren't one. */
async function takeOut(tx: Db, projectId: string, userId: string): Promise<boolean> {
  return (await tx.delete(projectGuests).where(and(eq(projectGuests.projectId, projectId), eq(projectGuests.userId, userId))).returning({ id: projectGuests.userId })).length > 0;
}

export const projectRoutes = new Hono<Env>()
  .post('/', async (c) => {
    const caller = callerOf(c), { workspaceId, documentId, name, reviews } = await bodyOf(c, Projects.Create.Req.shape.body);
    await memberOf(c.var.data.db, caller, workspaceId);
    await limited(c, 'project_create_user', caller.userId);
    const live = and(eq(projects.workspaceId, workspaceId), eq(projects.documentId, documentId), isNull(projects.deletedAt));
    const { id, made } = await c.var.data.tx(async (tx) => {
      await memberOf(tx, caller, workspaceId, { hold: true });
      const [there] = await tx.select({ id: projects.id }).from(projects).where(live).limit(1);
      const at = async (id: string, made: boolean) => { if (reviews) await shareReviews(tx, caller.userId, { id, workspaceId, documentId }); return { id, made }; };
      if (there) return at(there.id, false);
      await requireHosting(tx, workspaceId);
      const [count] = await tx.select({ live: sql<number>`count(*)::int` }).from(projects).where(and(eq(projects.workspaceId, workspaceId), isNull(projects.deletedAt)));
      within('projects', count!.live);
      const [row] = await tx.insert(projects).values({ workspaceId, documentId, name, createdBy: caller.userId }).onConflictDoNothing().returning({ id: projects.id });
      if (row) {
        await record(tx, workspaceId, caller.userId, 'project_created', { project: { id: row.id, name } });
        return at(row.id, true);
      }
      // Another Mac's first push of the same document got there first.
      const [other] = await tx.select({ id: projects.id }).from(projects).where(live).limit(1);
      return at(other!.id, false);
    });
    return c.json(await projectDto(c.var.data.db, caller, id), made ? 201 : 200);
  })
  .get('/shared', async (c) => c.json({ items: await sharedWith(c.var.data.db, callerOf(c)) }))
  .get('/find', async (c) => {
    const caller = callerOf(c), { documentId } = Projects.Find.Req.shape.query.parse(c.req.query());
    return c.json({ items: await withDocument(c.var.data.db, caller, documentId) });
  })
  .get('/:projectId', async (c) => {
    const caller = callerOf(c), { db } = c.var.data, { projectId } = await projectAccess(db, caller, idOf(c));
    return c.json(await projectDto(db, caller, projectId));
  })
  .get('/:projectId/people', async (c) => {
    const { db } = c.var.data, access = await projectAccess(db, callerOf(c), idOf(c)), member = access.as !== 'guest';
    const [members, guests] = await Promise.all([
      db.select({ person: personColumns, as: workspaceMembers.role, since: workspaceMembers.createdAt }).from(workspaceMembers)
        .innerJoin(user, eq(user.id, workspaceMembers.userId)).leftJoin(publishers, eq(publishers.userId, user.id))
        .where(eq(workspaceMembers.workspaceId, access.workspaceId)).orderBy(asc(workspaceMembers.role), asc(workspaceMembers.createdAt), asc(user.id)),
      db.select({ person: personColumns, since: projectGuests.createdAt }).from(projectGuests)
        .innerJoin(user, eq(user.id, projectGuests.userId)).leftJoin(publishers, eq(publishers.userId, user.id))
        .where(eq(projectGuests.projectId, access.projectId)).orderBy(asc(projectGuests.createdAt), asc(user.id)),
    ]);
    const shown = member ? members : members.filter((row) => row.as === 'owner');
    return c.json({
      people: [...shown, ...guests.map((row) => ({ ...row, as: 'guest' as const }))].map((row) => ({ ...toPerson(row.person, member), as: row.as, since: row.since.toISOString() })),
      others: members.length - shown.length,
      invites: member ? await sentInvites(db, { projectId: access.projectId }) : [],
    });
  })
  .patch('/:projectId', async (c) => {
    const caller = callerOf(c), id = idOf(c), { name } = await bodyOf(c, Projects.Rename.Req.shape.body);
    await c.var.data.tx(async (tx) => {
      const access = await projectAccess(tx, caller, id, { hold: 'change' });
      if (access.as === 'guest') throw membersOnly();
      await tx.update(projects).set({ name, updatedAt: new Date() }).where(eq(projects.id, id));
      await record(tx, access.workspaceId, caller.userId, 'project_renamed', { project: { id, name } });
    });
    return c.json(await projectDto(c.var.data.db, caller, id));
  })
  .delete('/:projectId', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      const { workspaceId } = await ownerOfProject(tx, caller, id), project = await about(tx, id);
      await tx.update(projects).set({ deletedAt: new Date() }).where(eq(projects.id, id));
      await linksChanged(tx, sql`r.project_id = ${id}::uuid`);
      await tell(tx, [...await membersOf(tx, workspaceId), ...await guestsOf(tx, id)], 'project_deleted', { project, person: await named(tx, caller.userId) }, caller.userId);
      await record(tx, workspaceId, caller.userId, 'project_deleted', { project });
    });
    return c.body(null, 204);
  })
  .post('/:projectId/restore', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      const [row] = await tx.select({ workspaceId: projects.workspaceId, documentId: projects.documentId }).from(projects).where(and(eq(projects.id, id), stillHeld(projects.deletedAt))).limit(1);
      if (!row) throw notFound();
      await pushLock(tx, row.workspaceId);
      // Who isn't an owner of its workspace doesn't learn that there was a project.
      const member = await memberOf(tx, caller, row.workspaceId, { hold: true });
      if (member.role !== 'owner') throw notFound();
      await lockProject(tx, id);
      const [there] = await tx.select({ id: projects.id }).from(projects).where(and(eq(projects.workspaceId, row.workspaceId), eq(projects.documentId, row.documentId), isNull(projects.deletedAt))).limit(1);
      if (there && there.id !== id) throw new V2Error(409, 'project_exists');
      const [back] = await tx.update(projects).set({ deletedAt: null }).where(and(eq(projects.id, id), eq(projects.workspaceId, row.workspaceId), stillHeld(projects.deletedAt))).returning({ id: projects.id });
      if (!back) throw notFound();
      await linksChanged(tx, sql`r.project_id = ${id}::uuid`);
      // Library pushes skip deleted projects. Catch up only the lines their guests may read.
      await settle(tx, id, await libraryOf(tx, row.workspaceId));
      const project = await about(tx, id);
      await tell(tx, [...await membersOf(tx, row.workspaceId), ...await guestsOf(tx, id)], 'project_restored', { project, person: await named(tx, caller.userId) }, caller.userId);
      await record(tx, row.workspaceId, caller.userId, 'project_restored', { project });
    });
    return c.json(await projectDto(c.var.data.db, caller, id));
  })
  .post('/:projectId/move', async (c) => {
    const caller = callerOf(c), id = idOf(c), { workspaceId } = await bodyOf(c, Projects.Move.Req.shape.body);
    await c.var.data.tx((tx) => moveProject(tx, caller, id, workspaceId));
    return c.json(await projectDto(c.var.data.db, caller, id));
  })
  .get('/:projectId/picture', async (c) => {
    const { db } = c.var.data, { projectId } = await projectAccess(db, callerOf(c), idOf(c));
    const [picture] = await db.select({ jpeg: projectPictures.jpeg }).from(projectPictures).where(eq(projectPictures.projectId, projectId));
    if (!picture) throw notFound();
    return c.body(picture.jpeg, 200, { 'Content-Type': 'image/jpeg', 'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'private, no-store' });
  })
  .put('/:projectId/picture', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await limited(c, 'picture_user', caller.userId);
    const asked = Projects.SetPicture.Req.shape.body.parse(await readJsonLimited(c, PICTURE_BYTES * 4 / 3 + 1024));
    const jpeg = Uint8Array.from(atob(asked.jpeg), (char) => char.charCodeAt(0)), end = jpeg.length - 2;
    if (jpeg.length > PICTURE_BYTES || jpeg[0] !== 0xff || jpeg[1] !== 0xd8 || jpeg[end] !== 0xff || jpeg[end + 1] !== 0xd9) throw new V2Error(400, 'bad_request');
    await c.var.data.tx(async (tx) => {
      await projectAccess(tx, caller, id, { hold: true });
      await tx.insert(projectPictures).values({ projectId: id, jpeg }).onConflictDoUpdate({ target: projectPictures.projectId, set: { id: crypto.randomUUID(), jpeg } });
    });
    return c.body(null, 204);
  })
  .post('/:projectId/leave', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      const [row] = await tx.select({ workspaceId: projects.workspaceId }).from(projects).innerJoin(projectGuests, eq(projectGuests.projectId, projects.id))
        .where(and(eq(projects.id, id), eq(projectGuests.userId, caller.userId))).limit(1);
      if (!row) throw notFound();
      await lockProject(tx, id);
      if (!await takeOut(tx, id, caller.userId)) throw notFound();
      const detail = { project: await about(tx, id), person: await named(tx, caller.userId) };
      await tell(tx, (await ownersOf(tx, [row.workspaceId])).get(row.workspaceId)!.map((owner) => owner.id), 'guest_left', detail);
      await record(tx, row.workspaceId, caller.userId, 'guest_left', detail);
    });
    return c.body(null, 204);
  })
  .delete('/:projectId/guests/:userId', async (c) => {
    const caller = callerOf(c), { projectId, userId } = Projects.RemoveGuest.Req.shape.params.parse(c.req.param());
    await c.var.data.tx(async (tx) => {
      const { workspaceId } = await ownerOfProject(tx, caller, projectId);
      if (!await takeOut(tx, projectId, userId)) throw notFound();
      await closeInvitesFor(tx, workspaceId, userId, 'received', projectId);
      const project = await about(tx, projectId);
      await tell(tx, [userId], 'removed_from_project', { project });
      await record(tx, workspaceId, caller.userId, 'guest_removed', { project, person: await named(tx, userId) });
    });
    return c.body(null, 204);
  });
