import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { withData } from './db';
import { billing, periodOf, stack, subscribe } from './billing-helpers';
import { planById } from '../src/billing/plans';
import { creditLedger, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';

test('what is not AI is paid from the same credits, and is neither AI in the breakdown nor in AI\'s own limits', () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const period = await periodOf(data, s.user.id);
    const used = (id: string, credits: number, row: Partial<typeof creditLedger.$inferInsert>) => ({ userId: s.user.id, kind: 'spend' as const, idempotencyKey: id, credits: 0, costNanoUsd: credits * CREDIT_NANO_USD, ...period, ...row });
    await data.db.insert(creditLedger).values([
      used('a', 10, { usage: 'inference', model: 'openai/gpt-6-luna' }), used('b', 5, { usage: 'transcription', model: 'transcribe/scribe-v3' }),
      used('c', 20, { usage: 'storage' }), used('d', 40, { usage: 'render' }),
      ...[1, 2, 3].map(i => used(`e${i}`, 0, { kind: 'hold', usage: 'render', holdNanoUsd: 1e6, holdExpiresAt: new Date(Date.now() + 60_000) })),
    ]);
    const state = await billing(s);
    expect(state.credits.used).toBe(75);
    expect(state.usage).toEqual({ inference: 10, transcription: 5 });
    // Three renders under way are not three requests under way, and what storage and render cost is no AI spend.
    const env = { ...s.env, AERO_GLOBAL_DAILY_USD: String((15 * CREDIT_NANO_USD) / 1e9 + 0.05) } as CloudflareBindings;
    s.calls.env = () => env;
    const r = await s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', max_tokens: 100, stream: true, messages: [{ role: 'user', content: 'hi' }] } });
    expect(r.status).toBe(200);
    await r.text();
  } finally { await s.stop(); }
}));

/** Aero as it will be once it is sold. */
async function selling(run: () => Promise<void>) {
  const aero = planById('aero');
  aero.forSale = true;
  try { await run(); } finally { aero.forSale = false; }
}

test('a team\'s plan is no second plan of its owner\'s: subscribing personally cancels and refunds nothing of the team\'s', () => withData(async (data) => {
  const s = await stack(data);
  try {
    const [team] = await data.db.insert(workspaces).values({ name: 'Studio' }).returning();
    await data.db.insert(workspaceMembers).values({ workspaceId: team!.id, userId: s.user.id, role: 'owner' });
    const start = new Date(Date.now() - 86_400_000), end = new Date(Date.now() + 86_400_000);
    await data.db.insert(subscriptions).values({ id: 'sub_team', workspaceId: team!.id, userId: s.user.id, stripeCustomerId: 'cus_team', stripePriceId: 'p', plan: 'aero', status: 'active', currentPeriodStart: start, currentPeriodEnd: end, stripeUpdatedAt: start, createdAt: start });
    const { subscriptionId } = await subscribe(s);
    expect((await billing(s)).credits.included).toBe(1000);
    expect(s.stripe.state.subscriptions.get(subscriptionId)!.status).toBe('active');
    expect(s.stripe.calls.filter(call => /^DELETE|refunds/.test(call))).toEqual([]);
    expect((await data.db.select().from(subscriptions).where(eq(subscriptions.id, 'sub_team')))[0]!.status).toBe('active');
  } finally { await s.stop(); }
}));

test('once Aero is sold its paid period grants its 2,000 credits, and switching to it tops the period up to them', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      expect((await billing(s)).credits.included).toBe(1000);
      await s.stripe.switchPlan(subscriptionId, 'powermove_aero_monthly');
      expect((await billing(s)).credits.included).toBe(2000);
      await new Promise(resolve => setTimeout(resolve, 1100));
      await s.stripe.renew(subscriptionId);
      expect((await billing(s)).credits).toEqual({ included: 2000, used: 0, remaining: 2000 });
    } finally { await s.stop(); }
  });
}));
