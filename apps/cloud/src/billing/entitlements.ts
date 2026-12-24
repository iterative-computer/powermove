import { and, eq } from 'drizzle-orm';
import type { Db } from '../db/client';
import { billingReversals, workspaces } from '../db/schema';
import { currentSubscription, periodPaid, publicStatus, type Status } from './ledger';
import { type Includes, NOTHING, type PlanId, isPlanId, planById } from './plans';

export interface WorkspacePlan { plan: PlanId | null; status: Status | null; includes: Includes }
const FREE: WorkspacePlan = { plan: null, status: null, includes: NOTHING };

/** A workspace's plan and what it may do in the cloud now: the one answer every route asks. `plan` and `status` name
    what it has, a lapsed plan included; `includes` is nothing unless the plan is active and its period's payment
    stands (a refund or a dispute stops it, as it stops the period's credits). What was allowed before stays readable:
    this decides only what may be added. */
export async function workspacePlan(db: Db, workspaceId: string): Promise<WorkspacePlan> {
  const [workspace] = await db.select({ owner: workspaces.personalOf }).from(workspaces).where(eq(workspaces.id, workspaceId)).limit(1);
  if (!workspace?.owner) return FREE;
  const sub = await currentSubscription(db, workspace.owner);
  const status = sub && publicStatus(sub.status);
  if (!sub || !status || !isPlanId(sub.plan)) return FREE;
  if (status !== 'active') return { plan: status === 'canceled' ? null : sub.plan, status, includes: NOTHING };
  const period = { start: sub.currentPeriodStart, end: sub.currentPeriodEnd };
  const [reversed] = await db.select({ id: billingReversals.invoiceId }).from(billingReversals)
    .where(and(eq(billingReversals.userId, workspace.owner), eq(billingReversals.periodStart, period.start))).limit(1);
  const stands = !reversed || await periodPaid(db, workspace.owner, period);
  return { plan: sub.plan, status, includes: stands ? planById(sub.plan).includes : NOTHING };
}

/** The bytes a workspace may hold. Past it (or with no plan) nothing more is stored; what is there stays. */
export async function storageLimit(db: Db, workspaceId: string): Promise<number> {
  return (await workspacePlan(db, workspaceId)).includes.storageBytes;
}
