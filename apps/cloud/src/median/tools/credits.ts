import { and, desc, eq, inArray, like, sql } from 'drizzle-orm';
import { defineConfig, p } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { aeroBlocks, creditLedger } from '../../db/schema';
import { billingState, displayCredits, lockBalance, periodBalance, spendingPeriod } from '../../billing/ledger';
import { creditUnit } from '../../aero/pricing';
import { UNKNOWN, accountOf, audit, callKey } from '../visitor';

/* Aero credits: where this period's went, a goodwill top-up, and lifting a review pause. */

const MAX_GOODWILL = 1000;

export function creditTools(data: Data, env: CloudflareBindings) {
  return defineConfig({
    tools: {
      aeroUsage: {
        description: 'Where the signed-in customer’s Aero credits went this billing period: credits spent per day, and the most recent Aero requests with their model, credits, and whether the cost was estimated (a request whose usage never came back is billed at its full hold). Use it when credits ran out faster than expected or a request seemed to cost too much.',
        risk: 'low',
        input: { recent: p.number('How many recent requests to list, 1 to 20. Default 10.').optional() },
        async execute({ recent }, context) {
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          const unit = creditUnit(env);
          const state = await billingState(data.db, account.id, unit);
          if (!state.period || unit === null) return { known: true, plan: state.plan?.name ?? 'Free', credits: state.credits, days: [], requests: [] };
          const rows = await data.db.select({
            at: creditLedger.createdAt, model: creditLedger.model, kind: creditLedger.kind, cost: creditLedger.costNanoUsd, hold: creditLedger.holdNanoUsd,
            estimated: creditLedger.estimated, source: creditLedger.usageSource,
          }).from(creditLedger)
            .where(and(eq(creditLedger.userId, account.id), inArray(creditLedger.kind, ['spend', 'hold']), sql`${creditLedger.periodStart} = ${state.period.start}::timestamptz`))
            .orderBy(desc(creditLedger.createdAt)).limit(Math.min(20, Math.max(1, Math.round(recent ?? 10))));
          return {
            known: true,
            plan: state.plan?.name ?? 'Free',
            periodEnd: state.period.end,
            credits: state.credits,
            days: state.daily.filter(day => day.credits > 0),
            requests: rows.map(row => ({
              at: row.at.toISOString(),
              model: row.model,
              running: row.kind === 'hold',
              credits: Math.round(((row.kind === 'hold' ? row.hold : row.cost) / unit) * 100) / 100,
              estimated: row.estimated || row.source === 'hold',
              refusedByProvider: row.source === 'none',
            })),
          };
        },
      },
      grantCredits: {
        description: 'Add goodwill Aero credits to the signed-in customer’s current Aerolite period (for example after a failed run that used credits). 1 to 1000 credits, which last until the period ends and never roll over. Only for an active Aerolite plan. A teammate approves this.',
        risk: 'high',
        input: {
          credits: p.number('Whole credits to add, 1 to 1000.'),
          reason: p.enum(['failed_run', 'service_problem', 'goodwill'], 'Why the credits are given.'),
        },
        async execute({ credits, reason }, context) {
          if (!Number.isInteger(credits) || credits < 1 || credits > MAX_GOODWILL) throw new Error(`Credits can be granted 1 to ${MAX_GOODWILL} at a time, in whole credits.`);
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          const unit = creditUnit(env);
          if (unit === null) return { known: true, ok: false, reason: 'pricing_unavailable' };
          const key = callKey(context, 'goodwill');
          const result = await data.tx(async (tx) => {
            await lockBalance(tx, account.id);
            const current = await spendingPeriod(tx, account.id);
            if (!current) return { ok: false as const, reason: 'no_active_period' };
            // A period whose plan grant hasn't landed yet (or was reversed) gets nothing extra: the invoice's grant
            // tops a period up to the plan's credits, and a goodwill grant before it would take its place.
            const [paid] = await tx.select({ id: creditLedger.id }).from(creditLedger).where(and(
              eq(creditLedger.userId, account.id), eq(creditLedger.kind, 'grant'), like(creditLedger.idempotencyKey, 'invoice:%'),
              sql`${creditLedger.periodStart} = ${current.period.start.toISOString()}::timestamptz`, sql`${creditLedger.revokedAt} is null`,
            )).limit(1);
            if (!paid) return { ok: false as const, reason: 'period_not_paid' };
            const inserted = await tx.insert(creditLedger).values({
              userId: account.id, kind: 'grant', idempotencyKey: key, credits, subscriptionId: current.subscriptionId,
              periodStart: current.period.start, periodEnd: current.period.end,
            }).onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
            if (inserted.length) await audit(tx, account.id, 'support_grant_credits', `${credits} credits, ${reason}`, context);
            return { ok: true as const, status: inserted.length ? 'updated' : 'unchanged', balance: displayCredits(await periodBalance(tx, account.id, current.period, unit), unit), periodEnd: current.period.end.toISOString() };
          });
          return { known: true, ...result };
        },
      },
      unblockAero: {
        description: 'Lift the review pause on the signed-in customer’s Aero (accountStatus says aeroPausedForReview): Aero paused the account because a request settled above what it had reserved. A teammate approves this after checking aeroUsage.',
        risk: 'high',
        input: {},
        async execute(_input, context) {
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          const removed = await data.tx(async (tx) => {
            const rows = await tx.delete(aeroBlocks).where(eq(aeroBlocks.userId, account.id)).returning({ reason: aeroBlocks.reason });
            if (rows.length) await audit(tx, account.id, 'unblock_aero', rows[0]!.reason, context);
            return rows.length;
          });
          return { known: true, ok: true, status: removed ? 'updated' : 'unchanged' };
        },
      },
    },
  });
}
