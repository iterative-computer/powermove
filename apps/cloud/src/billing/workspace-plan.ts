/* The plan a workspace is on, and what it lets the workspace do. Everything that depends on a plan asks here. */
import { and, eq, gte, max } from 'drizzle-orm';
import type { Db } from '../db/client';
import { billingReversals } from '../db/schema';
import { currentSubscription, paidSince, publicStatus } from './ledger';
import { isPlanId, planById, type PlanId } from './plans';

/** How long a plan goes on without word of the payment for its period, from the day that period began: Stripe sends a
    webhook we missed again for three days. */
export const LATE_MS = 3 * 86_400_000;

/** A workspace's paid plan, or null: none, one that lapsed or ended, one whose payment for this period was refunded or
    disputed (which stops it as it stops the period's credits), or one whose payment hasn't been heard of for `LATE_MS`.
    It decides only what may be added; what is there stays readable. */
export async function workspacePlan(db: Db, workspaceId: string): Promise<PlanId | null> {
  const sub = await currentSubscription(db, workspaceId);
  if (!sub || publicStatus(sub.status) !== 'active' || !isPlanId(sub.plan)) return null;
  // The latest payment taken back that is for this period or, if we haven't heard of the renewal, the next.
  const [{ reversed }] = await db.select({ reversed: max(billingReversals.periodStart) }).from(billingReversals)
    .where(and(eq(billingReversals.workspaceId, workspaceId), gte(billingReversals.periodStart, sub.currentPeriodStart))) as [{ reversed: Date | null }];
  if (reversed && !await paidSince(db, workspaceId, reversed)) return null;
  const until = await paidSince(db, workspaceId, sub.currentPeriodStart) ? sub.currentPeriodEnd : sub.currentPeriodStart;
  return Date.now() < until.getTime() + LATE_MS ? sub.plan : null;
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
