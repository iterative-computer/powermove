/* The plan a workspace is on, and what it lets the workspace do. Everything that depends on a plan asks here. */
import { and, eq, gte, max, sql } from 'drizzle-orm';
import type { Db } from '../db/client';
import { rowsOf } from '../db/list';
import { billingReversals } from '../db/schema';
import { currentSubscription, paidSince, publicStatus } from './ledger';
import { isPlanId, planById, type PlanId } from './plans';
import { V2Error } from '../v2-error';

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
/** Have more people in it than one. */
export const canHaveMembers = (plan: PlanId | null) => plan !== null && planById(plan).includes.members;
/** Refuses a plan for one person while others are in the workspace, or invited to it. */
export async function requireFits(tx: Db, workspaceId: string, plan: PlanId | null): Promise<void> {
  if (plan === null || canHaveMembers(plan)) return;
  const others = rowsOf(await tx.execute(sql`select 1 from workspace_members where workspace_id = ${workspaceId}::uuid offset 1`)).length
    || rowsOf(await tx.execute(sql`select 1 from workspace_invites where workspace_id = ${workspaceId}::uuid and state = 'open' and expires_at > now() limit 1`)).length;
  if (others) throw new V2Error(409, 'has_members');
}
/** Keep its Library in step on people's Macs. */
export const canSyncLibrary = (plan: PlanId | null) => plan !== null && planById(plan).includes.librarySync;
/** Send videos to clients by review links. */
export const canLink = (plan: PlanId | null) => plan !== null && planById(plan).includes.reviewLinks;
/** The bytes a workspace may hold. Past it nothing more is stored; what is there stays. */
export async function storageLimit(db: Db, workspaceId: string): Promise<number> {
  const plan = await workspacePlan(db, workspaceId);
  return plan === null ? 0 : planById(plan).includes.storageBytes;
}
