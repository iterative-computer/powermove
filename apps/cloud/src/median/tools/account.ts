import { and, count, eq, gt } from 'drizzle-orm';
import { defineConfig } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { account as accounts, session } from '../../db/auth-schema';
import { aeroBlocks, publishers } from '../../db/schema';
import { createAuth } from '../../auth';
import { type BillingState, billingState, extraAdjustments, extraPauses } from '../../billing/ledger';
import { creditUnit } from '../../aero/pricing';
import { extraStorage } from '../../billing/storage';
import { storageLimit } from '../../billing/workspace-plan';
import { endingOf } from '../../lapse';
import { usage } from '../../storage';
import { UNKNOWN, accountOf, otherWorkspaces } from '../visitor';

/* The Powermove Account: who is signed in, their plan and credits, and their sign-ins. */

export function accountTools(data: Data, env: CloudflareBindings) {
  const extraUsage = async (workspaceId: string, state: BillingState) => ({
    ...state.extra,
    pausedFor: (await extraPauses(data.db, workspaceId)).map(p => ({ payment: p.payment, event: p.event, reason: p.reason, at: p.at.toISOString() })),
    adjustments: (await extraAdjustments(data.db, workspaceId)).map(a => ({ payment: a.cause, credits: a.credits, at: a.at.toISOString() })),
  });
  const storage = async (workspaceId: string, userId: string) => {
    const { used, held } = await usage(data.db, workspaceId), extra = await extraStorage(data.db, env, workspaceId, userId, used), gb = (bytes: number) => Math.round(bytes / 1e7) / 100;
    return {
      usedGb: gb(used), heldForDeletionGb: gb(held), planGb: gb(await storageLimit(data.db, workspaceId)),
      extra: { limitGb: gb(extra.limit), storedGb: gb(extra.stored), balance: extra.balanceCents / 100, paidUntil: extra.paidUntil, disputed: extra.disputed, waitingPayment: extra.payment && { trouble: extra.payment.trouble, amount: extra.payment.cents / 100, url: extra.payment.url } },
      footageLeaves: env.STORAGE_REMOVAL === '1' ? await endingOf(data.db, workspaceId) : null,
    };
  };
  return defineConfig({
    tools: {
      accountStatus: {
        description: 'The signed-in customer’s Powermove Account. Call it first for any account, plan, credits, storage or billing question: email, handle, sign-ins; plan, credits, extra usage (what paused it); aeroPausedForReview; storage: kept, allowed, prepaid, and footageLeaves, when footage nobody pays for leaves the cloud (edits stay). That is for workspace, the one meant if none is named. otherWorkspaces: the rest, the same for those they own; pass an id to other tools as workspace. Say workspace, never team.',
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
            workspace: { id: found.workspaceId, name: found.workspace },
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
            storage: await storage(found.workspaceId, found.id),
            aeroPausedForReview: Boolean(blocked),
            plansForSale: state.plans,
            otherWorkspaces: await Promise.all((await otherWorkspaces(data.db, found.id)).map(async (one) => {
              const its = await billingState(data.db, one.id, creditUnit(env));
              return { ...one, plan: its.plan?.name ?? 'Free', status: its.status, ...(one.role === 'owner' && { cancelAtPeriodEnd: its.cancelAtPeriodEnd, periodEnd: its.period?.end ?? null, credits: its.credits, extraUsage: await extraUsage(one.id, its), storage: await storage(one.id, found.id) }) };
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

