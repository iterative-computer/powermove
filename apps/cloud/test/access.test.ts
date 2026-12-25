import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { memberOf, ownerOf, defaultWorkspace, projectAccess, type Caller } from '../src/access';
import { canShare, canHaveMembers, workspacePlan } from '../src/billing/workspace-plan';
import type { Data } from '../src/db/client';
import { user } from '../src/db/auth-schema';
import { projectGuests, projects, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { withData } from './db';

const as = (userId: string): Caller => ({ kind: 'person', userId });
const answer = (asked: Promise<unknown>) => asked.catch((error) => [error.status, error.code]);

/** A team of `owner` and `member` with two projects, `guest` in the first, and `stranger` in nothing. */
async function team(data: Data) {
  await data.db.insert(user).values(['owner', 'member', 'guest', 'stranger'].map((id) => ({ id, name: id, email: `${id}@example.com`, emailVerified: true })));
  const [workspace] = await data.db.insert(workspaces).values({ name: 'Studio' }).returning();
  await data.db.insert(workspaceMembers).values([{ workspaceId: workspace!.id, userId: 'owner', role: 'owner' }, { workspaceId: workspace!.id, userId: 'member', role: 'member' }]);
  const [film, other] = await data.db.insert(projects).values(['film', 'other'].map((name) => ({ documentId: name, name, workspaceId: workspace!.id, createdBy: 'owner' }))).returning();
  await data.db.insert(projectGuests).values({ projectId: film!.id, userId: 'guest' });
  return { workspace: workspace!, film: film!, other: other! };
}

test('members reach every project, a guest only theirs, and anything else looks like it was never there', () => withData(async (data) => {
  const { workspace, film, other } = await team(data), { db } = data;
  expect(await memberOf(db, as('owner'), workspace.id)).toEqual({ workspaceId: workspace.id, role: 'owner' });
  expect((await projectAccess(db, as('owner'), other.id)).as).toBe('owner');
  expect((await projectAccess(db, as('member'), other.id, { hold: true })).as).toBe('member');
  expect(await projectAccess(db, as('guest'), film.id, { hold: true })).toEqual({ projectId: film.id, workspaceId: workspace.id, as: 'guest' });
  const refused = await Promise.all([
    projectAccess(db, as('guest'), other.id), projectAccess(db, as('stranger'), film.id), projectAccess(db, as('owner'), crypto.randomUUID()),
    projectAccess(db, as('owner'), 'film'), memberOf(db, as('guest'), workspace.id), memberOf(db, as('stranger'), workspace.id),
    memberOf(db, as('owner'), crypto.randomUUID()), memberOf(db, as('owner'), "'; drop"), ownerOf(db, as('guest'), workspace.id),
  ].map(answer));
  for (const one of refused) expect(one).toEqual([404, 'not_found']);
  expect(await answer(ownerOf(db, as('member'), workspace.id))).toEqual([403, 'owners_only']);
}));

test('a member who is also a guest is a member, and leaving either way ends that access at once', () => withData(async (data) => {
  const { workspace, film } = await team(data), { db } = data;
  await db.insert(projectGuests).values({ projectId: film.id, userId: 'member' });
  expect((await projectAccess(db, as('member'), film.id)).as).toBe('member');
  await db.delete(workspaceMembers).where(eq(workspaceMembers.userId, 'member'));
  expect((await projectAccess(db, as('member'), film.id)).as).toBe('guest');
  await db.delete(projectGuests).where(eq(projectGuests.projectId, film.id));
  expect(await answer(projectAccess(db, as('member'), film.id))).toEqual([404, 'not_found']);
  expect(await answer(memberOf(db, as('member'), workspace.id))).toEqual([404, 'not_found']);
}));

test('deleted is gone for everyone; suspended is named only to those who had access', () => withData(async (data) => {
  const { workspace, film, other } = await team(data), { db } = data;
  await db.update(projects).set({ deletedAt: new Date() }).where(eq(projects.id, other.id));
  expect(await answer(projectAccess(db, as('owner'), other.id))).toEqual([404, 'not_found']);
  await db.update(projects).set({ suspendedAt: new Date() }).where(eq(projects.id, film.id));
  expect(await answer(projectAccess(db, as('guest'), film.id))).toEqual([403, 'suspended']);
  expect(await answer(projectAccess(db, as('stranger'), film.id))).toEqual([404, 'not_found']);
  await db.update(projects).set({ suspendedAt: null }).where(eq(projects.id, film.id));
  await db.update(workspaces).set({ suspendedAt: new Date() });
  expect(await answer(projectAccess(db, as('guest'), film.id))).toEqual([403, 'suspended']);
  expect(await answer(memberOf(db, as('member'), workspace.id))).toEqual([403, 'suspended']);
  expect(await answer(memberOf(db, as('stranger'), workspace.id))).toEqual([404, 'not_found']);
  await db.update(workspaces).set({ suspendedAt: null, deletedAt: new Date() });
  expect(await answer(projectAccess(db, as('guest'), film.id))).toEqual([404, 'not_found']);
  expect(await answer(memberOf(db, as('owner'), workspace.id))).toEqual([404, 'not_found']);
}));

test("a workspace's plan is the one it pays for, never its people's own", () => withData(async (data) => {
  const { workspace } = await team(data), { db } = data;
  const day = 86400000, now = Date.now();
  const row = (userId: string, plan: string, status: string, workspaceId: string) => ({ id: `${userId}-${plan}-${workspaceId}`, userId, workspaceId, stripeCustomerId: `cus_${userId}`, stripePriceId: 'price', plan, status, currentPeriodStart: new Date(now - day), currentPeriodEnd: new Date(now + day), stripeUpdatedAt: new Date() });
  await db.insert(subscriptions).values([row('member', 'aero', 'active', await defaultWorkspace(db, 'member')), row('owner', 'aerolite', 'active', await defaultWorkspace(db, 'owner'))]);
  expect(await workspacePlan(db, workspace.id)).toBeNull();
  await db.insert(subscriptions).values(row('owner', 'aero', 'active', workspace.id));
  expect(await workspacePlan(db, workspace.id)).toBe('aero');
  await db.update(subscriptions).set({ status: 'past_due' }).where(eq(subscriptions.workspaceId, workspace.id));
  expect(await workspacePlan(db, workspace.id)).toBeNull();
  expect([null, 'aerolite', 'aero'].map((plan) => [canShare(plan as 'aero'), canHaveMembers(plan as 'aero')])).toEqual([[false, false], [true, false], [true, true]]);
}));
