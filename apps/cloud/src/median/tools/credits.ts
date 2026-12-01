import { and, desc, eq, inArray, sql } from 'drizzle-orm';
import { defineConfig, p } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { aeroBlocks, creditLedger } from '../../db/schema';
import { billingState, extraBalance, grantExtra, lockBalance } from '../../billing/ledger';
import { creditUnit } from '../../aero/pricing';
import { UNKNOWN, accountOf, audit, callKey } from '../visitor';

/* Aero credits: where this period's went, a goodwill grant of extra usage, and lifting a review pause. */

/** The most one grant may add: 20,000 credits ($100). */
const MAX_GOODWILL = 20_000;

export function creditTools(data: Data, env: CloudflareBindings) {
  return defineConfig({
    tools: {
      aeroUsage: {
        description: 'Where the signed-in customer’s Aero credits went this billing period: credits spent per day, and recent Aero requests with their model, credits (and how many came from extra usage), and whether the cost was estimated (a request whose usage never came back is billed at its full hold). Also plan credits left and extra usage left (never expires, spent after plan credits). Use it when credits ran out faster than expected or a request seemed to cost too much.',
        risk: 'low',
        input: { recent: p.number('How many recent requests to list, 1 to 20. Default 10.').optional() },
        async execute({ recent }, context) {
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          const unit = creditUnit(env);
          const state = await billingState(data.db, account.id, unit);
          if (!state.period || unit === null) return { known: true, plan: state.plan?.name ?? 'Free', credits: state.credits, extraUsage: state.extra, days: [], requests: [] };
          const rows = await data.db.select({
            at: creditLedger.createdAt, model: creditLedger.model, kind: creditLedger.kind, cost: creditLedger.costNanoUsd, hold: creditLedger.holdNanoUsd, extra: creditLedger.extraNanoUsd,
            estimated: creditLedger.estimated, source: creditLedger.usageSource,
          }).from(creditLedger)
            .where(and(eq(creditLedger.userId, account.id), inArray(creditLedger.kind, ['spend', 'hold']), sql`${creditLedger.periodStart} = ${state.period.start}::timestamptz`))
            .orderBy(desc(creditLedger.createdAt)).limit(Math.min(20, Math.max(1, Math.round(recent ?? 10))));
          return {
            known: true,
            plan: state.plan?.name ?? 'Free',
            periodEnd: state.period.end,
            credits: state.credits,
            extraUsage: state.extra,
            days: state.daily.filter(day => day.credits > 0),
            requests: rows.map(row => ({
              at: row.at.toISOString(),
              model: row.model,
              running: row.kind === 'hold',
              credits: Math.round(((row.kind === 'hold' ? row.hold : row.cost) / unit) * 100) / 100,
              fromExtraUsage: Math.round((row.extra / unit) * 100) / 100,
              estimated: row.estimated || row.source === 'hold',
              refusedByProvider: row.source === 'none',
            })),
          };
        },
      },
      grantCredits: {
        description: 'Give the signed-in customer goodwill extra usage (say after a failed run that used credits): credits that never expire and are spent after the plan’s monthly credits. Give whole credits (1 to 20,000) or dollars, converted at the credit price (at $0.005 a credit, $1 is 200 credits). Aero spends them only while the customer has an active Aerolite plan; until then they wait on the account. A teammate approves this.',
        risk: 'high',
        input: {
          credits: p.number('Whole credits to add, 1 to 20,000. Give this or dollars.').optional(),
          dollars: p.number('Dollars of credits to add, in whole cents (20,000 credits at most). Give this or credits.').optional(),
          reason: p.enum(['failed_run', 'service_problem', 'goodwill'], 'Why the credits are given.'),
        },
        async execute({ credits, dollars, reason }, context) {
          const unit = creditUnit(env);
          if (unit === null) return { known: true, ok: false, reason: 'pricing_unavailable' };
          if ((credits === undefined) === (dollars === undefined)) throw new Error('Give either credits or dollars, not both.');
          let amount = credits;
          if (dollars !== undefined) {
            const cents = Math.round(dollars * 100);
            if (!Number.isFinite(dollars) || Math.abs(cents - dollars * 100) > 1e-6) throw new Error('Dollars are given in whole cents.');
            const exact = cents * 1e7 / unit;
            if (!Number.isInteger(exact)) throw new Error(`That amount isn't a whole number of credits (1 credit is $${(unit / 1e9).toFixed(3)}).`);
            amount = exact;
          }
          if (amount === undefined || !Number.isInteger(amount) || amount < 1 || amount > MAX_GOODWILL) throw new Error(`Credits can be granted 1 to ${MAX_GOODWILL.toLocaleString('en-US')} at a time, in whole credits.`);
          const granted = amount;
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          const key = callKey(context, 'goodwill');
          const result = await data.tx(async (tx) => {
            await lockBalance(tx, account.id);
            const added = await grantExtra(tx, { userId: account.id, key, credits: granted });
            if (added) await audit(tx, account.id, 'support_grant_credits', `${granted} extra usage credits, ${reason}`, context);
            const left = Math.max(0, Math.floor((await extraBalance(tx, account.id, unit)).remainingNano / unit));
            return { ok: true as const, status: added ? 'updated' : 'unchanged', credits: granted, extraUsage: { remaining: left } };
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
