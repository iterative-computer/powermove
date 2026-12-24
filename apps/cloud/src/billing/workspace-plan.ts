/* The plan a workspace is on, and what it lets the workspace do. Everything that depends on a plan asks here. */
import { and, eq } from 'drizzle-orm';
import type { Db } from '../db/client';
import { billingReversals } from '../db/schema';
import { currentSubscription, periodPaid, publicStatus } from './ledger';
import { isPlanId, planById, type PlanId } from './plans';

/** A workspace's paid plan, or null: none, one that lapsed or ended, or one whose payment for this period was refunded
    or disputed (which stops it as it stops the period's credits). It decides only what may be added; what is there
    stays readable. */
export async function workspacePlan(db: Db, workspaceId: string): Promise<PlanId | null> {
  const sub = await currentSubscription(db, workspaceId);
  if (!sub || publicStatus(sub.status) !== 'active' || !isPlanId(sub.plan)) return null;
  const [reversed] = await db.select({ id: billingReversals.invoiceId }).from(billingReversals)
    .where(and(eq(billingReversals.workspaceId, workspaceId), eq(billingReversals.periodStart, sub.currentPeriodStart))).limit(1);
  if (reversed && !await periodPaid(db, workspaceId, { start: sub.currentPeriodStart, end: sub.currentPeriodEnd })) return null;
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
