/* Extra usage: the second credit pool, bought in packs or granted by support, that never expires. Spent after the
   plan's credits, only while a plan is active; a refund or dispute takes back what is left of a pack. */
import { expect, test } from 'bun:test';
import { and, eq, ne } from 'drizzle-orm';
import { withData } from './db';
import { billing, buyPack, frames, fxReduce, periodOf, priceId, stack, subscribe, type Stack } from './billing-helpers';
import { aeroBlocks, creditLedger } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';
import { HOLD_TTL_MS } from '../src/aero/meter';
import { migrateGoodwill, sweepHolds } from '../src/billing/ledger';
import type { Data } from '../src/db/client';

const LUNA_BILL = 4 * 100 + 3 * 10 + 1 * 500;
const luna = { usage: { input_tokens: 7, input_tokens_details: { cached_tokens: 3 }, output_tokens: 1, output_tokens_details: { reasoning_tokens: 0 }, total_tokens: 8 } };
let ids = 0;
const chat = (s: Stack, id = `${++ids}`, body: Record<string, unknown> = {}) =>
  s.request('/v2/aero/chat/completions', { json: { stream: true, stream_options: { include_usage: true }, model: 'openai/gpt-6-luna', messages: [{ role: 'user', content: 'Hello' }], ...body } }, { ...s.user.headers, 'X-Powermove-Request-Id': `req-extra-${id}` });
const rowFor = async (data: Data, s: Stack, id: string) => (await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `request:${s.user.id}:req-extra-${id}`)))[0]!;
/** The period the account spends in now, as the billing route reports it. */
async function current(s: Stack) {
  const { period } = await billing(s);
  return { periodStart: new Date(period.start), periodEnd: new Date(period.end) };
}
/** Leaves exactly `nano` of the period's plan credits, with one plan spend. */
async function leavePlan(data: Data, s: Stack, nano: number) {
  await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'spend', idempotencyKey: `request:${s.user.id}:plan-${++ids}`, credits: 0, costNanoUsd: 1000 * CREDIT_NANO_USD - nano, model: 'openai/gpt-6-luna', ...await current(s) });
}
/** Spends `nano` of extra usage in one request of the current period. */
async function spendExtra(data: Data, s: Stack, nano: number) {
  await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'spend', idempotencyKey: `request:${s.user.id}:extra-${++ids}`, credits: 0, costNanoUsd: nano, extraNanoUsd: nano, model: 'openai/gpt-6-luna', ...await current(s) });
}
const grants = (data: Data, s: Stack) => data.db.select().from(creditLedger).where(and(eq(creditLedger.userId, s.user.id), eq(creditLedger.kind, 'grant'), eq(creditLedger.pool, 'extra')));

test('buying extra usage: a one-time Checkout with tax and an adjustable pack count, for subscribers only; the verified webhook credits it once', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      // No plan: no pack (extra usage is spent only alongside a plan).
      const early = await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' });
      expect(early.status).toBe(409);
      expect(await early.json() as unknown).toEqual({ error: { code: 'plan_required' } });
      await subscribe(s);
      // The pack as the app offers it.
      expect((await billing(s)).extraUsagePack).toEqual({ credits: 1000, priceCents: 500, maxQuantity: 20 });
      expect((await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' }, {})).status).toBe(401);

      const { sessionId, success, paymentIntent } = await buyPack(s, 2);
      const session = s.stripe.state.sessions.get(sessionId)!;
      expect(session.mode).toBe('payment');
      // One pack price; the person took two on Stripe's page (1 to 20 allowed).
      expect(session.line_items).toEqual([{ price: priceId(s.stripe, 'powermove_extra_usage_1000'), quantity: '2', adjustable_quantity: { enabled: 'true', minimum: '1', maximum: '20' } }]);
      expect(() => s.stripe.setQuantity(sessionId, 21)).toThrow();
      expect(session.automatic_tax).toEqual({ enabled: true });
      expect(session.billing_address_collection).toBe('required');
      expect(session.allow_promotion_codes).toBe(false);
      expect(session.metadata).toEqual({});
      expect(success).toBe('https://cloud.trypowermove.com/v2/billing/return?status=extra');
      expect(session.cancel_url).toBe('https://cloud.trypowermove.com/v2/billing/return?status=cancel');
      const state = await billing(s);
      expect(state.extra).toEqual({ remaining: 2000, usable: true });
      // The plan's own credits are untouched.
      expect(state.credits).toEqual({ included: 1000, used: 0, remaining: 1000 });
      expect(await grants(data, s)).toMatchObject([{ credits: 2000, idempotencyKey: `extra-pack:${paymentIntent}`, periodStart: null, periodEnd: null }]);

      // A replay of the event (Stripe retries) and a second completion of the same payment credit nothing.
      const completed = s.stripe.state.events.filter(event => event.type === 'checkout.session.completed').at(-1)!;
      expect(await s.stripe.redeliver(completed.id)).toBe(200);
      await s.stripe.emit('checkout.session.async_payment_succeeded', session);
      expect((await billing(s)).extra.remaining).toBe(2000);

      // An unpaid session, one for a price that isn't a pack, and another customer's payment grant nothing.
      const unpaid = (await (await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' })).json() as any).url.split('/').at(-1);
      await s.stripe.emit('checkout.session.completed', { ...s.stripe.state.sessions.get(unpaid), status: 'complete', payment_status: 'unpaid', payment_intent: 'pi_unpaid' });
      s.stripe.state.sessions.get(unpaid)!.line_items = [{ price: priceId(s.stripe, 'powermove_aerolite_monthly'), quantity: '1' }];
      await s.stripe.emit('checkout.session.completed', { ...s.stripe.state.sessions.get(unpaid), status: 'complete', payment_status: 'paid', payment_intent: 'pi_wrong_price' });
      await s.stripe.emit('checkout.session.completed', { ...session, customer: 'cus_someone_else', payment_intent: 'pi_someone_else' });
      expect((await billing(s)).extra.remaining).toBe(2000);
      expect(await grants(data, s)).toHaveLength(1);
      expect(s.stripe.deliveries.every(delivery => delivery.status === 200)).toBe(true);
    } finally { await s.stop(); }
  }));

test('spend order: plan credits first, a request that crosses into extra usage is split exactly, then extra only, then 402', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      // Plan credits only: nothing from extra usage.
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'plan-only')));
      expect(await rowFor(data, s, 'plan-only')).toMatchObject({ kind: 'spend', costNanoUsd: LUNA_BILL, extraNanoUsd: 0 });
      await data.db.delete(creditLedger).where(and(eq(creditLedger.userId, s.user.id), ne(creditLedger.kind, 'grant')));

      await buyPack(s);
      // 500 nano-USD of plan credits left: the next request's 930 takes those 500 and 430 from extra usage.
      await leavePlan(data, s, 500);
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'crossing')));
      const crossing = await rowFor(data, s, 'crossing');
      expect(crossing).toMatchObject({ kind: 'spend', usageSource: 'reported', costNanoUsd: LUNA_BILL, extraNanoUsd: LUNA_BILL - 500 });
      let state = await billing(s);
      expect(state.credits).toEqual({ included: 1000, used: 1000, remaining: 0 });
      expect(state.extra).toEqual({ remaining: Math.floor((1000 * CREDIT_NANO_USD - (LUNA_BILL - 500)) / CREDIT_NANO_USD), usable: true });

      // Plan credits gone: the whole request is extra usage.
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'extra-only')));
      expect(await rowFor(data, s, 'extra-only')).toMatchObject({ kind: 'spend', costNanoUsd: LUNA_BILL, extraNanoUsd: LUNA_BILL });
      
      // Both pools empty: 402, and nothing is held.
      await spendExtra(data, s, 1000 * CREDIT_NANO_USD - (LUNA_BILL - 500) - LUNA_BILL);
      state = await billing(s);
      expect(state.extra).toEqual({ remaining: 0, usable: true });
      const refused = await chat(s, 'empty');
      expect(refused.status).toBe(402);
      expect(await refused.json() as unknown).toEqual({ error: { code: 'credits_exhausted' } });
      expect(await rowFor(data, s, 'empty')).toBeUndefined();
    } finally { await s.stop(); }
  }));

test('settling a crossing hold: an uncertain bill takes the whole hold with its split, a refused call nothing, an expired hold its split', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      await buyPack(s);
      await leavePlan(data, s, 2_000);
      // A 5xx: the whole hold, plan part first.
      s.ai.queue.push({ fail: 'http500' });
      await (await chat(s, 'ambiguous')).text();
      const ambiguous = await rowFor(data, s, 'ambiguous');
      expect(ambiguous).toMatchObject({ kind: 'spend', usageSource: 'hold', estimated: true });
      expect(ambiguous.costNanoUsd).toBe(ambiguous.holdNanoUsd);
      expect(ambiguous.extraNanoUsd).toBe(ambiguous.holdNanoUsd - 2_000);
      // A definitive refusal: nothing from either pool.
      s.ai.queue.push({ fail: 'http' });
      await (await chat(s, 'refused')).text();
      expect(await rowFor(data, s, 'refused')).toMatchObject({ kind: 'spend', usageSource: 'none', costNanoUsd: 0, extraNanoUsd: 0 });
      // A hold that never settled: swept to its whole hold, keeping its split.
      const period = await current(s);
      await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'hold', idempotencyKey: `request:${s.user.id}:req-extra-stranded`, credits: 0, model: 'openai/gpt-6-luna', holdNanoUsd: 5 * CREDIT_NANO_USD, extraNanoUsd: 3 * CREDIT_NANO_USD, holdExpiresAt: new Date(Date.now() - 1000), ...period });
      expect(await sweepHolds(data.db)).toBe(1);
      expect(await rowFor(data, s, 'stranded')).toMatchObject({ kind: 'spend', costNanoUsd: 5 * CREDIT_NANO_USD, extraNanoUsd: 3 * CREDIT_NANO_USD });
      // A live hold reserves its extra part.
      const before = (await billing(s)).extra.remaining;
      await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'hold', idempotencyKey: `request:${s.user.id}:req-extra-live`, credits: 0, model: 'openai/gpt-6-luna', holdNanoUsd: 10 * CREDIT_NANO_USD, extraNanoUsd: 10 * CREDIT_NANO_USD, holdExpiresAt: new Date(Date.now() + HOLD_TTL_MS), ...period });
      expect((await billing(s)).extra.remaining).toBe(before - 10);
    } finally { await s.stop(); }
  }));

test('concurrent requests across both pools never spend past what the account has', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const body = (n: number) => ({ max_completion_tokens: 2000, messages: [{ role: 'user', content: `Write a lot [slow] ${n}` }] });
      // One request to learn what a request of this shape holds.
      fxReduce(await frames(await chat(s, 'probe', body(0))));
      const hold = (await rowFor(data, s, 'probe')).holdNanoUsd;
      await data.db.delete(creditLedger).where(and(eq(creditLedger.userId, s.user.id), ne(creditLedger.kind, 'grant')));
      // Half a hold of plan credits and one and a half holds of extra usage: room for exactly two requests.
      await leavePlan(data, s, Math.floor(hold / 2));
      const extra = Math.ceil(hold * 1.5) + 1_000, credits = Math.ceil(extra / CREDIT_NANO_USD);
      await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'grant', pool: 'extra', idempotencyKey: 'goodwill:concurrent', credits });
      await spendExtra(data, s, credits * CREDIT_NANO_USD - extra);
      const answers = await Promise.all([1, 2, 3, 4, 5].map(n => chat(s, `parallel-${n}`, body(n))));
      expect(answers.map(r => r.status).sort()).toEqual([200, 200, 402, 402, 402]);
      for (const r of answers) await r.text();
      const requests = (await data.db.select().from(creditLedger).where(eq(creditLedger.userId, s.user.id))).filter(row => row.idempotencyKey.includes('parallel-'));
      expect(requests).toHaveLength(2);
      const planPart = requests.reduce((sum, row) => sum + row.costNanoUsd - row.extraNanoUsd, 0);
      const extraPart = requests.reduce((sum, row) => sum + row.extraNanoUsd, 0);
      expect(planPart).toBeLessThanOrEqual(Math.floor(hold / 2));
      expect(extraPart).toBeLessThanOrEqual(extra);
      for (const row of requests) expect(row.extraNanoUsd).toBeLessThanOrEqual(row.costNanoUsd);
      const state = await billing(s);
      expect(state.credits.remaining).toBeGreaterThanOrEqual(0);
      expect(state.extra.remaining).toBeGreaterThanOrEqual(0);
    } finally { await s.stop(); }
  }));

test('a cancelled plan keeps extra usage but can’t spend it; a failed payment blocks it; resubscribing spends it after the new plan credits', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      await buyPack(s);
      await s.stripe.failRenewal(subscriptionId);
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: false });
      const unpaid = await chat(s, 'past-due');
      expect(unpaid.status).toBe(402);
      expect(await unpaid.json() as unknown).toEqual({ error: { code: 'payment_failed' } });
      await s.stripe.end(subscriptionId);
      const state = await billing(s);
      expect(state.plan).toBeNull();
      expect(state.extra).toEqual({ remaining: 1000, usable: false });
      expect((await chat(s, 'no-plan')).status).toBe(402);
      // Packs need a plan.
      expect((await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' })).status).toBe(409);

      await subscribe(s);
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: true });
      await leavePlan(data, s, 0);
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'resubscribed')));
      expect(await rowFor(data, s, 'resubscribed')).toMatchObject({ costNanoUsd: LUNA_BILL, extraNanoUsd: LUNA_BILL });
    } finally { await s.stop(); }
  }));

test('a refund or dispute takes back what is left of its pack, never below zero; spent credits pause the account for review', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      // Refunded unspent: all of it goes, once.
      const first = await buyPack(s);
      await s.stripe.refundPayment(first.sessionId);
      expect((await billing(s)).extra.remaining).toBe(0);
      const refund = s.stripe.state.events.filter(event => event.type === 'charge.refunded').at(-1)!;
      expect(await s.stripe.redeliver(refund.id)).toBe(200);
      expect(await data.db.select().from(aeroBlocks)).toHaveLength(0);

      // Other extra usage covers what was spent: the whole pack still goes, no review.
      await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'grant', pool: 'extra', idempotencyKey: 'goodwill:support-1', credits: 500 });
      const second = await buyPack(s);
      await spendExtra(data, s, 300 * CREDIT_NANO_USD);
      await s.stripe.disputePayment(second.sessionId);
      expect((await billing(s)).extra.remaining).toBe(200);
      expect(await data.db.select().from(aeroBlocks)).toHaveLength(0);

      // Spent past what is left: only the unspent part goes (never below zero) and the account is paused for review.
      const third = await buyPack(s, 2);
      await spendExtra(data, s, 1_500 * CREDIT_NANO_USD);
      expect((await billing(s)).extra.remaining).toBe(700);
      await s.stripe.refundPayment(third.sessionId);
      expect((await billing(s)).extra.remaining).toBe(0);
      const [pack] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `extra-pack:${third.paymentIntent}`));
      expect(pack).toMatchObject({ credits: 2000, reversedCredits: 700 });
      const blocks = await data.db.select().from(aeroBlocks);
      expect(blocks).toHaveLength(1);
      expect(blocks[0]!.reason).toContain('1300');
      expect((await chat(s, 'paused')).status).toBe(403);
    } finally { await s.stop(); }
  }));

test('a refund that lands before its pack’s grant: the grant never comes', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      // The completion's webhook fails (its line items can't be read), so Stripe will retry it later.
      s.stripe.failRequests(/line_items/);
      const { sessionId } = await buyPack(s);
      expect(s.stripe.deliveries.at(-1)).toMatchObject({ type: 'checkout.session.completed', status: 500 });
      s.stripe.failRequests(null);
      await s.stripe.refundPayment(sessionId);
      const completed = s.stripe.state.events.filter(event => event.type === 'checkout.session.completed').at(-1)!;
      expect(await s.stripe.redeliver(completed.id)).toBe(200);
      expect((await billing(s)).extra.remaining).toBe(0);
      expect(await grants(data, s)).toHaveLength(0);
    } finally { await s.stop(); }
  }));

test('refunding a plan invoice revokes that period’s plan credits only, never extra usage', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      await buyPack(s);
      const invoice = [...s.stripe.state.invoices.values()][0]!;
      await s.stripe.refund(invoice.id);
      const state = await billing(s);
      expect(state.credits.remaining).toBe(0);
      expect(state.extra).toEqual({ remaining: 1000, usable: true });
    } finally { await s.stop(); }
  }));

test('old goodwill grants move their unspent part into extra usage, once; plan invoice grants stay', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const period = await periodOf(data, s.user.id);
      const old = { periodStart: new Date(period.periodStart.getTime() - 30 * 86_400_000), periodEnd: period.periodStart };
      // Last period: 1,000 plan + 300 goodwill, 1,100 spent, so 200 of the goodwill was left when it ended.
      await data.db.insert(creditLedger).values([
        { userId: s.user.id, kind: 'grant', idempotencyKey: 'invoice:in_old', credits: 1000, ...old },
        { userId: s.user.id, kind: 'grant', idempotencyKey: 'goodwill:old-call', credits: 300, ...old },
        { userId: s.user.id, kind: 'spend', idempotencyKey: `request:${s.user.id}:old`, credits: 0, costNanoUsd: 1_100 * CREDIT_NANO_USD, ...old },
        // This period: 10,000 goodwill on top of the plan's 1,000, with 400 spent: all of the goodwill is unspent.
        { userId: s.user.id, kind: 'grant', idempotencyKey: 'goodwill:big-call', credits: 10_000, ...period },
        { userId: s.user.id, kind: 'spend', idempotencyKey: `request:${s.user.id}:now`, credits: 0, costNanoUsd: 400 * CREDIT_NANO_USD, ...period },
      ]);
      expect((await billing(s)).credits).toEqual({ included: 11_000, used: 400, remaining: 10_600 });
      const moved = await migrateGoodwill(data, CREDIT_NANO_USD);
      expect(moved.map(row => [row.key, row.moved]).sort()).toEqual([['goodwill:big-call', 10_000], ['goodwill:old-call', 200]]);
      const state = await billing(s);
      expect(state.credits).toEqual({ included: 1000, used: 400, remaining: 600 });
      expect(state.extra).toEqual({ remaining: 10_200, usable: true });
      const rows = await data.db.select({ key: creditLedger.idempotencyKey, credits: creditLedger.credits, pool: creditLedger.pool }).from(creditLedger)
        .where(and(eq(creditLedger.userId, s.user.id), eq(creditLedger.kind, 'grant')));
      expect(Object.fromEntries(rows.map(row => [row.key, [row.pool, row.credits]]))).toMatchObject({
        'invoice:in_old': ['plan', 1000], 'goodwill:old-call': ['plan', 100], 'goodwill:big-call': ['plan', 0],
        'extra-from:goodwill:old-call': ['extra', 200], 'extra-from:goodwill:big-call': ['extra', 10_000],
      });
      // Again: nothing moves.
      expect(await migrateGoodwill(data, CREDIT_NANO_USD)).toEqual([]);
      expect((await billing(s)).extra.remaining).toBe(10_200);
    } finally { await s.stop(); }
  }));
