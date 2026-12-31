/* What a render in the cloud costs its workspace, on the same ledger as Aero. The most it may cost is held from the press for
   as long as the render is open, across the end of a period too, and settled in the transaction that ends it: by what was
   drawn when its video is in or its person cancelled, else by nothing. So unlike a hold for AI it has no end of its own, and
   is never taken for a spend. What was paid can be given back, once (`payback`). */
import { and, eq, sql } from 'drizzle-orm';
import { available, exhausted, lockBalance, refusal, repayExtra, spendingPeriod } from '../billing/ledger';
import type { Db } from '../db/client';
import { aeroBlocks, creditLedger } from '../db/schema';
import { V2Error } from '../v2-error';

const keyOf = (renderId: string) => `render:${renderId}`;
/** Past any render's end. */
const NEVER = new Date('2200-01-01T00:00:00Z');

/** Holds `nano` for a render, or refuses (402). In a transaction of whoever is in the workspace. */
export async function holdFor(tx: Db, render: { id: string; workspaceId: string; by: string; maximumNano: number; engine: string }, unit: number, priceVersion: string): Promise<void> {
  const { workspaceId, by, maximumNano } = render;
  await lockBalance(tx, workspaceId);
  const now = await spendingPeriod(tx, workspaceId);
  if (!now) throw new V2Error(402, await refusal(tx, workspaceId));
  const [blocked] = await tx.select({ userId: aeroBlocks.userId }).from(aeroBlocks).where(eq(aeroBlocks.userId, by)).limit(1);
  if (blocked) throw new V2Error(403, 'account_review');
  await repayExtra(tx, workspaceId, now.period, unit);
  const pools = await available(tx, workspaceId, now.period, unit);
  if (pools.planNano + pools.extraNano < maximumNano) throw new V2Error(402, exhausted(pools));
  await tx.insert(creditLedger).values({
    workspaceId, userId: by, kind: 'hold', usage: 'render', idempotencyKey: keyOf(render.id), credits: 0, subscriptionId: now.subscriptionId, periodStart: now.period.start, periodEnd: now.period.end,
    model: `render/${render.engine}`, holdNanoUsd: maximumNano, extraNanoUsd: Math.max(0, maximumNano - pools.planNano), holdExpiresAt: NEVER, priceVersion,
  });
}

/** Ends the hold: `nano` of it is spent, plan credits first, and the rest is free again. Only once: a render ends once. */
export async function settle(tx: Db, renderId: string, workspaceId: string, nano: number, unit: number | null): Promise<void> {
  await lockBalance(tx, workspaceId);
  const [spent] = await tx.update(creditLedger).set({
    kind: 'spend', costNanoUsd: nano, usageSource: nano ? 'reported' : 'none', extraNanoUsd: sql`greatest(0, ${nano}::bigint - (${creditLedger.holdNanoUsd} - ${creditLedger.extraNanoUsd}))`,
  }).where(and(eq(creditLedger.idempotencyKey, keyOf(renderId)), eq(creditLedger.kind, 'hold'))).returning({ start: creditLedger.periodStart, end: creditLedger.periodEnd });
  if (spent?.start && spent.end && unit !== null) await repayExtra(tx, workspaceId, { start: spent.start, end: spent.end }, unit);
}

/** Gives back what a render cost, once. Plan credits of a period that is over come back as extra usage, which lasts: they
    would be worth nothing. It is written down on the day of the spend, so that a day never has less than nothing. */
export async function payBack(tx: Db, renderId: string, workspaceId: string, unit: number | null): Promise<void> {
  await lockBalance(tx, workspaceId);
  const [spent] = await tx.select().from(creditLedger).where(and(eq(creditLedger.idempotencyKey, keyOf(renderId)), eq(creditLedger.kind, 'spend'))).limit(1);
  if (!spent?.costNanoUsd) return;
  const now = (await spendingPeriod(tx, workspaceId))?.period, goesOn = now !== undefined && now.start.getTime() === spent.periodStart?.getTime();
  await tx.insert(creditLedger).values({
    workspaceId, userId: spent.userId, kind: 'payback', usage: 'render', idempotencyKey: `payback:${spent.idempotencyKey}`, credits: 0, subscriptionId: spent.subscriptionId, periodStart: spent.periodStart, periodEnd: spent.periodEnd,
    model: spent.model, costNanoUsd: spent.costNanoUsd, extraNanoUsd: goesOn ? spent.extraNanoUsd : spent.costNanoUsd, priceVersion: spent.priceVersion, createdAt: spent.createdAt,
  }).onConflictDoNothing({ target: creditLedger.idempotencyKey });
  // What others drew of extra usage meanwhile goes back to the plan now: once the period is over it couldn't.
  if (goesOn && unit !== null) await repayExtra(tx, workspaceId, now, unit);
}
