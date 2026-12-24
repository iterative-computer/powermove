/* The plan a workspace is on, and what it lets the workspace do. Everything that depends on a plan asks here. */
import { and, asc, eq } from 'drizzle-orm';
import type { Db } from '../db/client';
import { billingReversals, workspaceMembers } from '../db/schema';
import { currentSubscription, periodPaid, publicStatus } from './ledger';
import { isPlanId, planById, type PlanId } from './plans';

/** A workspace's paid plan, or null: none, one that lapsed or ended, or one whose payment for this period was refunded
    or disputed (which stops it as it stops the period's credits). It decides only what may be added; what is there
    stays readable. Subscriptions are still an account's, so it is the plan of its first owner. */
export async function workspacePlan(db: Db, workspaceId: string): Promise<PlanId | null> {
  const [owner] = await db.select({ userId: workspaceMembers.userId }).from(workspaceMembers)
    .where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner')))
    .orderBy(asc(workspaceMembers.createdAt), asc(workspaceMembers.userId)).limit(1);
  const sub = owner && await currentSubscription(db, owner.userId);
  if (!sub || publicStatus(sub.status) !== 'active' || !isPlanId(sub.plan)) return null;
  const [reversed] = await db.select({ id: billingReversals.invoiceId }).from(billingReversals)
    .where(and(eq(billingReversals.userId, owner.userId), eq(billingReversals.periodStart, sub.currentPeriodStart))).limit(1);
  if (reversed && !await periodPaid(db, owner.userId, { start: sub.currentPeriodStart, end: sub.currentPeriodEnd })) return null;
  return sub.plan;
}

/** Share its projects with guests. Joining one as a guest needs no plan. */
export const canShare = (plan: PlanId | null) => plan !== null && planById(plan).includes.guests;
/** Be a team: more people than its owner. */
export const canTeam = (plan: PlanId | null) => plan !== null && planById(plan).includes.teams;
/** Keep its Library in step on every Mac. */
export const canSyncLibrary = (plan: PlanId | null) => plan !== null && planById(plan).includes.librarySync;
/** The bytes a workspace may hold. Past it nothing more is stored; what is there stays. */
export async function storageLimit(db: Db, workspaceId: string): Promise<number> {
  const plan = await workspacePlan(db, workspaceId);
  return plan === null ? 0 : planById(plan).includes.storageBytes;
}
