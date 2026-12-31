import { Hono } from 'hono';
import { and, asc, desc, eq, isNull, or, sql } from 'drizzle-orm';
import { type WorkspaceDto, Workspaces } from '@powermove/registry/wire';
import { callerOf, hosts, lockWorkspace, memberOf, notFound, ownerOf, type Caller } from '../access';
import { releaseCards } from '../billing/cardholder';
import { endPlan, existingCustomer } from '../billing/checkout';
import { canHaveMembers, workspacePlan } from '../billing/workspace-plan';
import type { Db } from '../db/client';
import { user } from '../db/auth-schema';
import { outer } from '../db/list';
import { publishers, workspaceActivity, workspaceMembers, workspaces } from '../db/schema';
import type { Env } from '../env';
import { closeInvitesFor, sentInvites } from '../invites';
import { holdOwnerships, keepsOne, ownersIn } from '../ownership';
import { goneAt, guestsIn, limited, membersOf, named, ownersOf, peopleById, personColumns, record, stillHeld, tell, toPerson, withAvatars, within } from '../people';
import { requirePerson } from '../person';
import { projectsIn } from '../projects';
import { endReviewsOf, linksChanged } from '../reviews/files';
import { readBy } from '../sync/refs';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';

const ACTIVITY_PAGE = 100;
const idOf = (c: { req: { param(): Record<string, string> } }) => Workspaces.Get.Req.shape.params.parse(c.req.param()).workspaceId;

/** The caller's workspaces, deleted ones they own included while they are held. */
async function workspacesOf(db: Db, caller: Caller, only?: string): Promise<WorkspaceDto[]> {
  const rows = await db.select({
    workspace: workspaces, role: workspaceMembers.role,
    members: sql<number>`(select count(*)::int from workspace_members m where m.workspace_id = ${outer(workspaces.id)})`,
  }).from(workspaces).innerJoin(workspaceMembers, and(eq(workspaceMembers.workspaceId, workspaces.id), eq(workspaceMembers.userId, caller.userId)))
    .where(and(only ? eq(workspaces.id, only) : undefined, or(isNull(workspaces.deletedAt), and(eq(workspaceMembers.role, 'owner'), stillHeld(workspaces.deletedAt)))))
    .orderBy(desc(sql`${workspaces.defaultOf} is not distinct from ${caller.userId}`), asc(sql`lower(${workspaces.name})`), asc(workspaces.id));
  return Promise.all(rows.map(async ({ workspace, role, members }): Promise<WorkspaceDto> => {
    const plan = await workspacePlan(db, workspace.id);
    return {
      id: workspace.id, name: workspace.name, role, default: workspace.defaultOf === caller.userId, plan, hosts: hosts(plan, members), takesMembers: canHaveMembers(plan), members, createdAt: workspace.createdAt.toISOString(),
      suspended: workspace.suspendedAt !== null, proxiesOnly: workspace.proxiesOnly, cloudOriginals: workspace.cloudOriginals, deletedAt: workspace.deletedAt?.toISOString() ?? null, goneAt: goneAt(workspace.deletedAt),
    };
  }));
}
async function workspaceDto(db: Db, caller: Caller, id: string): Promise<WorkspaceDto> {
  const [dto] = await workspacesOf(db, caller, id);
  if (!dto) throw notFound();
  return dto;
}
const about = async (tx: Db, id: string) => {
  const [row] = await tx.select({ id: workspaces.id, name: workspaces.name }).from(workspaces).where(eq(workspaces.id, id)).limit(1);
  return row!;
};

/** Refuses what would leave a workspace, already locked, without an owner. */
async function keepsAnOwner(tx: Db, workspaceId: string, without: string) {
  const [other] = await tx.select({ id: workspaceMembers.userId }).from(workspaceMembers)
    .where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner'), sql`${workspaceMembers.userId} <> ${without}`)).limit(1);
  if (!other) throw new V2Error(409, 'last_owner');
}
/** Ends someone's membership in a workspace that is locked, with everything that could let them back in. */
async function takeOut(tx: Db, workspaceId: string, userId: string) {
  const [gone] = await tx.delete(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.userId, userId))).returning();
  if (!gone) throw notFound();
  await tx.execute(sql`delete from project_guests g using projects p where p.id = g.project_id and p.workspace_id = ${workspaceId}::uuid and g.user_id = ${userId}`);
  await closeInvitesFor(tx, workspaceId, userId, 'both');
  await endReviewsOf(tx, userId, workspaceId);
}

export const workspaceRoutes = new Hono<Env>()
  .get('/', async (c) => c.json({ items: await workspacesOf(c.var.data.db, callerOf(c)) }))
  .post('/', async (c) => {
    const caller = callerOf(c), { name } = await bodyOf(c, Workspaces.Create.Req.shape.body);
    await limited(c, 'workspace_create_user', caller.userId);
    const id = await c.var.data.tx(async (tx) => {
      await tx.execute(sql`select 1 from "user" where id = ${caller.userId} for update`);
      const [owned] = await tx.select({ count: sql<number>`count(*)::int` }).from(workspaceMembers).innerJoin(workspaces, eq(workspaces.id, workspaceMembers.workspaceId))
        .where(and(eq(workspaceMembers.userId, caller.userId), eq(workspaceMembers.role, 'owner'), isNull(workspaces.deletedAt)));
      within('workspaces', owned!.count);
      const [made] = await tx.insert(workspaces).values({ name }).returning({ id: workspaces.id });
      await tx.insert(workspaceMembers).values({ workspaceId: made!.id, userId: caller.userId, role: 'owner' });
      await record(tx, made!.id, caller.userId, 'workspace_created', { workspace: { id: made!.id, name } });
      return made!.id;
    });
    return c.json(await workspaceDto(c.var.data.db, caller, id), 201);
  })
  .get('/:workspaceId', async (c) => {
    const caller = callerOf(c), { db } = c.var.data, { role, workspaceId } = await memberOf(db, caller, idOf(c));
    const [workspace, people, invites, extensions] = await Promise.all([
      workspaceDto(db, caller, workspaceId),
      db.select({ person: personColumns, role: workspaceMembers.role, joinedAt: workspaceMembers.createdAt }).from(workspaceMembers)
        .innerJoin(user, eq(user.id, workspaceMembers.userId)).leftJoin(publishers, eq(publishers.userId, user.id))
        .where(eq(workspaceMembers.workspaceId, workspaceId)).orderBy(asc(workspaceMembers.role), asc(workspaceMembers.createdAt), asc(user.id)),
      role === 'owner' ? sentInvites(db, { workspaceId }) : [],
      readBy(db, workspaceId),
    ]);
    return c.json({ workspace, people: people.map((row) => ({ ...toPerson(row.person, true), role: row.role, joinedAt: row.joinedAt.toISOString() })), invites, extensions });
  })
  .patch('/:workspaceId', async (c) => {
    const caller = callerOf(c), id = idOf(c), asked = await bodyOf(c, Workspaces.Change.Req.shape.body);
    if (asked.cloudOriginals) {
      await ownerOf(c.var.data.db, caller, id);
      await requirePerson(c, 'allow_cloud_originals', { workspaceId: id });
    }
    await c.var.data.tx(async (tx) => {
      await ownerOf(tx, caller, id, { hold: 'change' });
      const [before] = await tx.select().from(workspaces).where(eq(workspaces.id, id)).limit(1);
      await tx.update(workspaces).set(asked).where(eq(workspaces.id, id));
      const workspace = { id, name: asked.name ?? before!.name };
      if (asked.name !== undefined) await record(tx, id, caller.userId, 'workspace_renamed', { workspace });
      if (asked.proxiesOnly !== undefined && asked.proxiesOnly !== before!.proxiesOnly) await record(tx, id, caller.userId, asked.proxiesOnly ? 'proxies_only' : 'originals_too', { workspace });
      if (asked.cloudOriginals !== undefined && asked.cloudOriginals !== before!.cloudOriginals) await record(tx, id, caller.userId, asked.cloudOriginals ? 'cloud_originals' : 'no_cloud_originals', { workspace });
    });
    return c.json(await workspaceDto(c.var.data.db, caller, id));
  })
  .delete('/:workspaceId', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      const owners = await ownersIn(tx, id);
      await holdOwnerships(tx, id, owners);
      await ownerOf(tx, caller, id);
      // Someone made an owner just now isn't held.
      if ((await ownersIn(tx, id)).some((one) => !owners.includes(one))) throw new V2Error(409, 'changed');
      const workspace = await about(tx, id);
      await tell(tx, [...await membersOf(tx, id), ...await guestsIn(tx, id)], 'workspace_deleted', { workspace, person: await named(tx, caller.userId) }, caller.userId);
      await tx.update(workspaces).set({ deletedAt: new Date() }).where(eq(workspaces.id, id));
      for (const owner of owners) await keepsOne(tx, owner, owner === caller.userId);
      await linksChanged(tx, sql`r.workspace_id = ${id}::uuid`);
      await record(tx, id, caller.userId, 'workspace_deleted', { workspace });
      // Its plan ends with it. Restored, it needs a new one.
      await endPlan(c.env, await existingCustomer(tx, id));
    });
    return c.body(null, 204);
  })
  .post('/:workspaceId/restore', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      await lockWorkspace(tx, id);
      const [row] = await tx.select({ id: workspaces.id }).from(workspaces).innerJoin(workspaceMembers, eq(workspaceMembers.workspaceId, workspaces.id))
        .where(and(eq(workspaces.id, id), eq(workspaceMembers.userId, caller.userId), eq(workspaceMembers.role, 'owner'), stillHeld(workspaces.deletedAt))).limit(1);
      if (!row) throw notFound();
      await tx.update(workspaces).set({ deletedAt: null }).where(eq(workspaces.id, id));
      await linksChanged(tx, sql`r.workspace_id = ${id}::uuid`);
      const workspace = await about(tx, id);
      await tell(tx, [...await membersOf(tx, id), ...await guestsIn(tx, id)], 'workspace_restored', { workspace, person: await named(tx, caller.userId) }, caller.userId);
      await record(tx, id, caller.userId, 'workspace_restored', { workspace });
    });
    return c.json(await workspaceDto(c.var.data.db, caller, id));
  })
  .post('/:workspaceId/leave', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      await holdOwnerships(tx, id, [caller.userId]);
      // Also out of a suspended one.
      const [row] = await tx.select({ role: workspaceMembers.role }).from(workspaceMembers).innerJoin(workspaces, eq(workspaces.id, workspaceMembers.workspaceId))
        .where(and(eq(workspaceMembers.workspaceId, id), eq(workspaceMembers.userId, caller.userId), isNull(workspaces.deletedAt))).limit(1);
      if (!row) throw notFound();
      if (row.role === 'owner') await keepsAnOwner(tx, id, caller.userId);
      await takeOut(tx, id, caller.userId);
      await keepsOne(tx, caller.userId, true);
      const detail = { workspace: await about(tx, id), person: await named(tx, caller.userId) };
      await tell(tx, (await ownersOf(tx, [id])).get(id)!.map((owner) => owner.id), 'member_left', detail);
      await record(tx, id, caller.userId, 'member_left', detail);
    });
    await releaseCards(c.var.data, c.env);
    return c.body(null, 204);
  })
  .patch('/:workspaceId/members/:userId', async (c) => {
    const caller = callerOf(c), { workspaceId, userId } = Workspaces.SetRole.Req.shape.params.parse(c.req.param());
    const { role } = await bodyOf(c, Workspaces.SetRole.Req.shape.body);
    await ownerOf(c.var.data.db, caller, workspaceId);
    if (role === 'owner') await requirePerson(c, 'make_owner', { workspaceId, userId });
    await c.var.data.tx(async (tx) => {
      await holdOwnerships(tx, workspaceId, [userId]);
      await ownerOf(tx, caller, workspaceId);
      const [member] = await tx.select({ role: workspaceMembers.role }).from(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.userId, userId))).limit(1);
      if (!member) throw notFound();
      if (member.role === role) return;
      if (role === 'member') {
        await keepsAnOwner(tx, workspaceId, userId);
        // What only an owner could have sent.
        await closeInvitesFor(tx, workspaceId, userId, 'sent');
      }
      await tx.update(workspaceMembers).set({ role }).where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.userId, userId)));
      await keepsOne(tx, userId, userId === caller.userId);
      const detail = { workspace: await about(tx, workspaceId), person: await named(tx, userId), role };
      await tell(tx, [userId, ...(await ownersOf(tx, [workspaceId])).get(workspaceId)!.map((owner) => owner.id)], 'role_changed', detail, caller.userId);
      await record(tx, workspaceId, caller.userId, 'role_changed', detail);
    });
    if (role === 'member') await releaseCards(c.var.data, c.env);
    return c.body(null, 204);
  })
  .delete('/:workspaceId/members/:userId', async (c) => {
    const caller = callerOf(c), { workspaceId, userId } = Workspaces.Remove.Req.shape.params.parse(c.req.param());
    await c.var.data.tx(async (tx) => {
      await holdOwnerships(tx, workspaceId, [userId]);
      await ownerOf(tx, caller, workspaceId);
      await takeOut(tx, workspaceId, userId);
      await keepsAnOwner(tx, workspaceId, userId);
      await keepsOne(tx, userId, userId === caller.userId);
      const detail = { workspace: await about(tx, workspaceId), person: await named(tx, userId) };
      await tell(tx, [userId], 'removed_from_workspace', { workspace: detail.workspace });
      await record(tx, workspaceId, caller.userId, 'member_removed', detail);
    });
    await releaseCards(c.var.data, c.env);
    return c.body(null, 204);
  })
  .get('/:workspaceId/projects', async (c) => {
    const caller = callerOf(c), { db } = c.var.data, { deleted } = Workspaces.Projects.Req.shape.query.parse(c.req.query());
    const member = deleted ? await ownerOf(db, caller, idOf(c)) : await memberOf(db, caller, idOf(c));
    return c.json({ items: await projectsIn(db, caller, member, deleted === '1') });
  })
  .get('/:workspaceId/activity', async (c) => {
    const { db } = c.var.data, { workspaceId } = await ownerOf(db, callerOf(c), idOf(c));
    const { before } = Workspaces.Activity.Req.shape.query.parse(c.req.query());
    const [, at, id] = before?.match(/^(\d+)-([0-9a-f-]{36})$/) ?? [];
    if (before && !id) throw new V2Error(400, 'bad_request');
    // The cursor is the last line's time in microseconds, as Postgres keeps it, and its id.
    const micros = sql<string>`(extract(epoch from ${workspaceActivity.createdAt}) * 1000000)::bigint::text`;
    const rows = await db.select({ line: workspaceActivity, micros }).from(workspaceActivity)
      .where(and(eq(workspaceActivity.workspaceId, workspaceId), id ? sql`((extract(epoch from ${workspaceActivity.createdAt}) * 1000000)::bigint, ${workspaceActivity.id}) < (${at}::bigint, ${id}::uuid)` : undefined))
      .orderBy(desc(workspaceActivity.createdAt), desc(workspaceActivity.id)).limit(ACTIVITY_PAGE + 1);
    const page = rows.slice(0, ACTIVITY_PAGE), last = page.at(-1), actors = await peopleById(db, page.map((row) => row.line.actorId), true), details = await withAvatars(db, page.map((row) => row.line.detail));
    return c.json({
      items: page.map(({ line }, i) => ({ id: line.id, action: line.action, actor: actors.get(line.actorId!) ?? null, detail: details[i]!, createdAt: line.createdAt.toISOString() })),
      before: rows.length > ACTIVITY_PAGE && last ? `${last.micros}-${last.line.id}` : null,
    });
  });
