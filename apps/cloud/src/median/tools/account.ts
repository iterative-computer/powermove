import { and, count, eq, gt } from 'drizzle-orm';
import { defineConfig } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { account as accounts, session } from '../../db/auth-schema';
import { aeroBlocks, publishers } from '../../db/schema';
import { createAuth } from '../../auth';
import { type BillingState, billingState, extraAdjustments, extraPauses } from '../../billing/ledger';
import { creditUnit } from '../../aero/pricing';
import { UNKNOWN, accountOf, teamsOf } from '../visitor';

/* The Powermove Account: who is signed in, their plan and credits, and their sign-ins. */

export function accountTools(data: Data, env: CloudflareBindings) {
  const extraUsage = async (workspaceId: string, state: BillingState) => ({
    ...state.extra,
    pausedFor: (await extraPauses(data.db, workspaceId)).map(p => ({ payment: p.payment, event: p.event, reason: p.reason, at: p.at.toISOString() })),
    adjustments: (await extraAdjustments(data.db, workspaceId)).map(a => ({ payment: a.cause, credits: a.credits, at: a.at.toISOString() })),
  });
  return defineConfig({
    tools: {
      accountStatus: {
        description: 'The signed-in customer’s Powermove Account. Call it first for any account, plan, credits or billing question. Email, handle, sign-in methods and devices; plan, status, whether it cancels at period end; this period’s plan credits; extra usage (left, usable now, and which refunded or disputed payments paused it); whether Aero is paused for review. teams: the team workspaces they are in, with the same for those they own. When they ask about a team, give its id to the other tools as workspace.',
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
            extraUsage: await extraUsage(found.workspaceId, state),
            aeroPausedForReview: Boolean(blocked),
            plansForSale: state.plans,
            teams: await Promise.all((await teamsOf(data.db, found.id)).map(async (team) => {
              const its = await billingState(data.db, team.id, creditUnit(env));
              return { ...team, plan: its.plan?.name ?? 'Free', status: its.status, ...(team.role === 'owner' && { cancelAtPeriodEnd: its.cancelAtPeriodEnd, periodEnd: its.period?.end ?? null, credits: its.credits, extraUsage: await extraUsage(team.id, its) }) };
            })),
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

