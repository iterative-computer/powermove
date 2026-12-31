import { and, desc, eq, inArray, ne, sql } from 'drizzle-orm';
import { defineConfig, p } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { aeroBlocks, creditLedger } from '../../db/schema';
import { billingState, extraBalance, grantExtra, lockBalance, resumeExtra } from '../../billing/ledger';
import { creditUnit } from '../../aero/pricing';
import { PACK } from '../../billing/packs';
import { UNKNOWN, accountOf, audit, callKey, workspaceInput } from '../visitor';

/* Aero credits: where this period's went, a goodwill grant of extra usage, adjusting extra usage by hand and
   resuming it after a refund or dispute paused it, and lifting a review pause. */

/** The most one grant may add: 20,000 credits ($100). */
const MAX_GOODWILL = 20_000;

export function creditTools(data: Data, env: CloudflareBindings) {
  return defineConfig({
    tools: {
      aeroUsage: {
        description: 'Where the signed-in customer’s Aero credits went this billing period: credits spent per day, and recent Aero requests with their model, credits (and how many came from extra usage), and whether the cost was estimated (a request whose usage never came back is billed at its full hold). Also plan credits left and extra usage left (never expires, spent after plan credits). Use it when credits ran out faster than expected or a request seemed to cost too much.',
        risk: 'low',
        input: { workspace: workspaceInput, recent: p.number('How many recent requests to list, 1 to 20. Default 10.').optional() },
        async execute({ workspace, recent }, context) {
          const account = await accountOf(data.db, context, workspace);
          if (!account) return UNKNOWN;
          const unit = creditUnit(env);
          const state = await billingState(data.db, env, account.workspaceId);
          if (!state.period || unit === null) return { known: true, plan: state.plan?.name ?? 'Free', credits: state.credits, extraUsage: state.extra, days: [], requests: [] };
          const rows = await data.db.select({
            at: creditLedger.createdAt, model: creditLedger.model, kind: creditLedger.kind, cost: creditLedger.costNanoUsd, hold: creditLedger.holdNanoUsd, extra: creditLedger.extraNanoUsd,
            estimated: creditLedger.estimated, source: creditLedger.usageSource,
          }).from(creditLedger)
            .where(and(eq(creditLedger.workspaceId, account.workspaceId), inArray(creditLedger.kind, ['spend', 'hold', 'payback']), ne(creditLedger.pool, 'storage'), sql`${creditLedger.periodStart} = ${state.period.start}::timestamptz`))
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
              paidBack: row.kind === 'payback',
              credits: Math.round(((row.kind === 'hold' ? row.hold : row.cost) / unit) * 100) / 100,
              fromExtraUsage: Math.round((row.extra / unit) * 100) / 100,
              estimated: row.estimated || row.source === 'hold',
              refusedByProvider: row.source === 'none',
            })),
          };
        },
      },
      grantCredits: {
        description: 'Give the signed-in customer goodwill extra usage (say after a failed run used credits): credits that never expire, spent after the plan’s monthly credits. Give whole credits (1 to 20,000) or dollars, converted at the extra usage pack price. The pack price (1,000 credits for $10) is fine to mention; never say what a credit costs Powermove or is worth in AI provider dollars. Aero spends them only during an active Aerolite plan; until then they wait on the account. A teammate approves this.',
        risk: 'high',
        input: {
          workspace: workspaceInput,
          credits: p.number('Whole credits to add, 1 to 20,000. Give this or dollars.').optional(),
          dollars: p.number('Dollars of credits to add, in whole cents (20,000 credits at most). Give this or credits.').optional(),
          reason: p.enum(['failed_run', 'service_problem', 'goodwill'], 'Why the credits are given.'),
        },
        async execute({ workspace, credits, dollars, reason }, context) {
          const unit = creditUnit(env);
          if (unit === null) return { known: true, ok: false, reason: 'pricing_unavailable' };
          if ((credits === undefined) === (dollars === undefined)) throw new Error('Give either credits or dollars, not both.');
          let amount = credits;
          if (dollars !== undefined) {
            const cents = Math.round(dollars * 100);
            if (!Number.isFinite(dollars) || Math.abs(cents - dollars * 100) > 1e-6) throw new Error('Dollars are given in whole cents.');
            // Dollars are the customer's dollars: what the same credits cost as extra usage.
            amount = cents * PACK.credits / PACK.priceCents;
            if (!Number.isInteger(amount)) throw new Error("That amount isn't a whole number of credits.");
          }
          if (amount === undefined || !Number.isInteger(amount) || amount < 1 || amount > MAX_GOODWILL) throw new Error(`Credits can be granted 1 to ${MAX_GOODWILL.toLocaleString('en-US')} at a time, in whole credits.`);
          const granted = amount;
          const account = await accountOf(data.db, context, workspace);
          if (!account) return UNKNOWN;
          const key = callKey(context, 'goodwill');
          const result = await data.tx(async (tx) => {
            await lockBalance(tx, account.workspaceId);
            const added = await grantExtra(tx, { workspaceId: account.workspaceId, userId: account.id, key, credits: granted });
            if (added) await audit(tx, account.id, 'support_grant_credits', `${granted} extra usage credits, ${reason}`, context);
            const left = Math.max(0, Math.floor((await extraBalance(tx, account.workspaceId, unit)).remainingNano / unit));
            return { ok: true as const, status: added ? 'updated' : 'unchanged', credits: granted, extraUsage: { remaining: left } };
          });
          return { known: true, ...result };
        },
      },
      adjustExtraUsage: {
        description: 'Add or take back the signed-in customer’s extra usage by hand, in whole credits (positive adds, negative takes back; at most 20,000 either way, never below zero), with the reason. Use it to settle a refunded or disputed extra usage payment (name it as the cause; accountStatus lists pauses and adjustments by payment), then resumeExtraUsage. A teammate approves this.',
        risk: 'high',
        input: {
          workspace: workspaceInput,
          credits: p.number('Whole credits: positive adds, negative takes back. -20,000 to 20,000, not 0.'),
          cause: p.string('The payment this settles (from accountStatus extraUsage.pausedFor), if any.').optional(),
          reason: p.string('Why, in a few words (for example: refund of a $10 extra usage payment, 1,000 credits unspent).'),
        },
        async execute({ workspace, credits, reason, cause }, context) {
          if (!Number.isInteger(credits) || credits === 0 || Math.abs(credits) > MAX_GOODWILL) throw new Error(`Adjust by -${MAX_GOODWILL.toLocaleString('en-US')} to ${MAX_GOODWILL.toLocaleString('en-US')} whole credits, not 0.`);
          const why = typeof reason === 'string' ? reason.trim().slice(0, 200) : '';
          if (!why) throw new Error('Say why.');
          const unit = creditUnit(env);
          if (unit === null) return { known: true, ok: false, reason: 'pricing_unavailable' };
          const account = await accountOf(data.db, context, workspace);
          if (!account) return UNKNOWN;
          const key = callKey(context, 'adjust');
          const result = await data.tx(async (tx) => {
            await lockBalance(tx, account.workspaceId);
            const left = () => extraBalance(tx, account.workspaceId, unit).then(b => Math.max(0, Math.floor(b.remainingNano / unit)));
            const [done] = await tx.select({ id: creditLedger.id }).from(creditLedger).where(eq(creditLedger.idempotencyKey, key)).limit(1);
            if (done) return { ok: true as const, status: 'unchanged', extraUsage: { remaining: await left() } };
            // Never below zero: a take-back larger than what is left (held credits count as used) is refused.
            if (credits < 0 && -credits > await left()) return { ok: false as const, reason: 'not_enough_extra_usage', extraUsage: { remaining: await left() } };
            const paid = typeof cause === 'string' && cause.trim() ? cause.trim().slice(0, 100) : null;
            await grantExtra(tx, { workspaceId: account.workspaceId, userId: account.id, key, credits, cause: paid });
            await audit(tx, account.id, 'support_adjust_extra_usage', `${credits > 0 ? '+' : ''}${credits} extra usage credits${paid ? ` for ${paid}` : ''}: ${why}`, context);
            return { ok: true as const, status: 'updated', extraUsage: { remaining: await left() } };
          });
          return { known: true, ...result };
        },
      },
      resumeExtraUsage: {
        description: 'Resume the signed-in customer’s extra usage after a refund or dispute paused it. Name the payments (accountStatus extraUsage.pausedFor) to resume, comma-separated, or "all" for every pause open now. Settle each payment with adjustExtraUsage first. A pause that comes later is never resumed by this call, even if it is sent again. A teammate approves this.',
        risk: 'high',
        input: { workspace: workspaceInput, payments: p.string('Payment ids from accountStatus extraUsage.pausedFor, comma-separated, or "all" for every pause open now.') },
        async execute({ workspace, payments }, context) {
          const named = typeof payments === 'string' ? payments.trim() : '';
          if (!named) throw new Error('Name the payments to resume, or "all".');
          const which = named === 'all' ? 'all' as const : named.split(',').map(id => id.trim()).filter(Boolean);
          const account = await accountOf(data.db, context, workspace);
          if (!account) return UNKNOWN;
          const call = callKey(context, 'resume');
          const result = await data.tx(async (tx) => {
            await lockBalance(tx, account.workspaceId);
            const done = await resumeExtra(tx, account.workspaceId, { payments: which, by: `median:${context.approvedBy ?? 'visitor'}`, call });
            if (done.resolved.length) await audit(tx, account.id, 'support_resume_extra_usage', `resumed ${done.resolved.join(', ')}`, context);
            return done;
          });
          return { known: true, ok: true, status: result.resolved.length ? 'updated' : 'unchanged', resumed: result.resolved };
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
