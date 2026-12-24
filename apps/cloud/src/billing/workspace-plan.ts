/* The plan a workspace is on, and what it lets the workspace do. Everything that depends on a plan asks here. */
import { and, asc, eq } from 'drizzle-orm';
import type { Db } from '../db/client';
import { workspaceMembers } from '../db/schema';
import { currentSubscription, publicStatus } from './ledger';
import { isPlanId, type PlanId } from './plans';

/** A workspace's paid plan, or null. Subscriptions are still an account's, so it is the plan of its first owner. */
export async function workspacePlan(db: Db, workspaceId: string): Promise<PlanId | null> {
  const [owner] = await db.select({ userId: workspaceMembers.userId }).from(workspaceMembers)
    .where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner')))
    .orderBy(asc(workspaceMembers.createdAt), asc(workspaceMembers.userId)).limit(1);
  const sub = owner && await currentSubscription(db, owner.userId);
  return sub && publicStatus(sub.status) === 'active' && isPlanId(sub.plan) ? sub.plan : null;
}

/** Share its projects with guests. Joining one as a guest needs no plan. */
export const canShare = (plan: PlanId | null) => plan !== null;
/** Be a team: more people than its owner. */
export const canTeam = (plan: PlanId | null) => plan === 'aero';
