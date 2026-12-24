import { and, count, eq, gt } from 'drizzle-orm';
import { defineConfig } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { account as accounts, session } from '../../db/auth-schema';
import { aeroBlocks, publishers } from '../../db/schema';
import { createAuth } from '../../auth';
import { billingState, extraAdjustments, extraPauses } from '../../billing/ledger';
import { creditUnit } from '../../aero/pricing';
import { UNKNOWN, accountOf } from '../visitor';

/* The Powermove Account: who is signed in, their plan and credits, and their sign-ins. */

export function accountTools(data: Data, env: CloudflareBindings) {
  return defineConfig({
    tools: {
      accountStatus: {
        description: 'The signed-in customer’s Powermove Account: email, handle, how they sign in, how many devices are signed in, their plan (Free or Aerolite) and its status (active, past_due, canceled), whether it cancels at period end, the period end date, this period’s plan credits (included, used, remaining), extra usage (left; usable now; paused by a refunded or disputed payment, and which), whether Aero is paused on the account for review. Call it first for any account, plan, credits or billing question.',
        risk: 'low',
        input: {},
        async execute(_input, context) {
          const found = await accountOf(data.db, context);
          if (!found) return UNKNOWN;
          const [publisher] = await data.db.select({ handle: publishers.handle }).from(publishers).where(eq(publishers.userId, found.id)).limit(1);
          const providers = await data.db.select({ provider: accounts.providerId }).from(accounts).where(eq(accounts.userId, found.id));
          const [devices] = await data.db.select({ n: count() }).from(session).where(and(eq(session.userId, found.id), gt(session.expiresAt, new Date())));
          const [blocked] = await data.db.select({ at: aeroBlocks.createdAt }).from(aeroBlocks).where(eq(aeroBlocks.userId, found.id)).limit(1);
          const state = await billingState(data.db, found.workspaceId, creditUnit(env));
          return {
            known: true,
            email: found.email,
            handle: publisher?.handle ?? null,
            signInMethods: [...new Set(['email code', ...providers.map(row => row.provider === 'google' ? 'Google' : 'email code')])],
            signedInDevices: devices?.n ?? 0,
            plan: state.plan?.name ?? 'Free',
            status: state.status,
            cancelAtPeriodEnd: state.cancelAtPeriodEnd,
            periodStart: state.period?.start ?? null,
            periodEnd: state.period?.end ?? null,
            credits: state.credits,
            extraUsage: {
              ...state.extra,
              pausedFor: (await extraPauses(data.db, found.workspaceId)).map(p => ({ payment: p.payment, event: p.event, reason: p.reason, at: p.at.toISOString() })),
              adjustments: (await extraAdjustments(data.db, found.workspaceId)).map(a => ({ payment: a.cause, credits: a.credits, at: a.at.toISOString() })),
            },
            aeroPausedForReview: Boolean(blocked),
            plansForSale: state.plans,
          };
        },
      },
      signOutEverywhere: {
        description: 'Sign the customer’s Powermove Account out on every Mac and browser at once (for a lost or shared Mac, or a sign-in they don’t recognise). Every Powermove app signed in to this account has to sign in again. Get their yes first.',
        risk: 'medium',
        input: {},
        async execute(_input, context) {
          const found = await accountOf(data.db, context);
          if (!found) return UNKNOWN;
          const [before] = await data.db.select({ n: count() }).from(session).where(and(eq(session.userId, found.id), gt(session.expiresAt, new Date())));
          await (await createAuth(data, env).$context).internalAdapter.deleteUserSessions(found.id);
          const [after] = await data.db.select({ n: count() }).from(session).where(eq(session.userId, found.id));
          return { known: true, ok: true, status: (before?.n ?? 0) > 0 ? 'updated' : 'unchanged', signedOut: before?.n ?? 0, remaining: after?.n ?? 0 };
        },
      },
    },
  });
}

