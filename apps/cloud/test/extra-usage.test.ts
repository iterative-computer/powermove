/* Extra usage: the second credit pool, bought in packs or granted by support, that never expires. Spent after the
   plan's credits, only while a paid plan is active; a refund or dispute of it pauses extra spending until a
   teammate resolves it, and takes nothing back by itself. */
import { defaultWorkspace } from '../src/access';
import { expect, test } from 'bun:test';
import { and, eq, ne } from 'drizzle-orm';
import { withData } from './db';
import { billing, buyPack, frames, fxReduce, periodOf, priceId, stack, subscribe, type Stack } from './billing-helpers';
import { creditLedger, extraUsageOffers, extraUsagePauses, subscriptions } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';
import { HOLD_TTL_MS } from '../src/aero/meter';
import { migrateGoodwill, resumeExtra, sweepHolds } from '../src/billing/ledger';
import { FAKE_WEBHOOK_SECRET } from '../scripts/fake-stripe';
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
  await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: `request:${s.user.id}:plan-${++ids}`, credits: 0, costNanoUsd: 1000 * CREDIT_NANO_USD - nano, model: 'openai/gpt-6-luna', ...await current(s) });
}
/** Spends `nano` of extra usage in one request of the current period. */
async function spendExtra(data: Data, s: Stack, nano: number) {
  await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: `request:${s.user.id}:extra-${++ids}`, credits: 0, costNanoUsd: nano, extraNanoUsd: nano, model: 'openai/gpt-6-luna', ...await current(s) });
}
/** A Stripe-Signature for a test's own event. */
async function sign(payload: string, timestamp = Math.floor(Date.now() / 1000)) {
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(FAKE_WEBHOOK_SECRET), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const mac = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(`${timestamp}.${payload}`));
  return `t=${timestamp},v1=${Array.from(new Uint8Array(mac), b => b.toString(16).padStart(2, '0')).join('')}`;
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
      expect((await billing(s)).extraUsagePack).toEqual({ credits: 1000, priceCents: 1000, maxQuantity: 20 });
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
      // The offer is recorded with the session (and named in its metadata, which nothing trusts).
      expect(session.metadata).toEqual({ extra_usage_credits_per_unit: '1000' });
      expect(success).toBe('https://cloud.trypowermove.com/v2/billing/return?status=extra');
      expect(session.cancel_url).toBe('https://cloud.trypowermove.com/v2/billing/return?status=cancel');
      const state = await billing(s);
      expect(state.extra).toEqual({ remaining: 2000, usable: true, paused: false });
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
      expect(state.extra).toEqual({ remaining: Math.floor((1000 * CREDIT_NANO_USD - (LUNA_BILL - 500)) / CREDIT_NANO_USD), usable: true, paused: false });

      // Plan credits gone: the whole request is extra usage.
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'extra-only')));
      expect(await rowFor(data, s, 'extra-only')).toMatchObject({ kind: 'spend', costNanoUsd: LUNA_BILL, extraNanoUsd: LUNA_BILL });
      
      // Both pools empty: 402, and nothing is held.
      await spendExtra(data, s, 1000 * CREDIT_NANO_USD - (LUNA_BILL - 500) - LUNA_BILL);
      state = await billing(s);
      expect(state.extra).toEqual({ remaining: 0, usable: true, paused: false });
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
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'hold', usage: 'inference', idempotencyKey: `request:${s.user.id}:req-extra-stranded`, credits: 0, model: 'openai/gpt-6-luna', holdNanoUsd: 5 * CREDIT_NANO_USD, extraNanoUsd: 3 * CREDIT_NANO_USD, holdExpiresAt: new Date(Date.now() - 1000), ...period });
      expect(await sweepHolds(data.db)).toBe(1);
      expect(await rowFor(data, s, 'stranded')).toMatchObject({ kind: 'spend', costNanoUsd: 5 * CREDIT_NANO_USD, extraNanoUsd: 3 * CREDIT_NANO_USD });
      // A live hold's extra part isn't spent yet: the balance shown stays put.
      const before = (await billing(s)).extra.remaining;
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'hold', usage: 'inference', idempotencyKey: `request:${s.user.id}:req-extra-live`, credits: 0, model: 'openai/gpt-6-luna', holdNanoUsd: 10 * CREDIT_NANO_USD, extraNanoUsd: 10 * CREDIT_NANO_USD, holdExpiresAt: new Date(Date.now() + HOLD_TTL_MS), ...period });
      expect((await billing(s)).extra.remaining).toBe(before);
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
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'grant', pool: 'extra', idempotencyKey: 'goodwill:concurrent', credits });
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
      // A renewal fails a month later, never in the paid event's second (where the paid state wins a tie).
      await Bun.sleep(1100);
      await s.stripe.failRenewal(subscriptionId);
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: false, paused: false });
      const unpaid = await chat(s, 'past-due');
      expect(unpaid.status).toBe(402);
      expect(await unpaid.json() as unknown).toEqual({ error: { code: 'payment_failed' } });
      await s.stripe.end(subscriptionId);
      const state = await billing(s);
      expect(state.plan).toBeNull();
      expect(state.extra).toEqual({ remaining: 1000, usable: false, paused: false });
      expect((await chat(s, 'no-plan')).status).toBe(402);
      // Packs need a plan.
      expect((await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' })).status).toBe(409);

      await subscribe(s);
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: true, paused: false });
      await leavePlan(data, s, 0);
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'resubscribed')));
      expect(await rowFor(data, s, 'resubscribed')).toMatchObject({ costNanoUsd: LUNA_BILL, extraNanoUsd: LUNA_BILL });
    } finally { await s.stop(); }
  }));

test('a refund (partial or full, once or twice) or a dispute (opened, won or lost) of extra usage takes nothing back: it pauses extra spending only, and plan credits keep working', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const pack = await buyPack(s);
      await s.stripe.refundPayment(pack.sessionId, 100);
      let state = await billing(s);
      expect(state.extra).toEqual({ remaining: 1000, usable: false, paused: true });
      // A second (partial, then the rest) refund and a replay change nothing more: the balance stays, one pause per event.
      await s.stripe.refundPayment(pack.sessionId);
      const refund = s.stripe.state.events.filter(event => event.type === 'charge.refunded').at(-1)!;
      expect(await s.stripe.redeliver(refund.id)).toBe(200);
      const pauses = await data.db.select().from(extraUsagePauses);
      expect(pauses.map(p => [p.paymentIntentId, p.reason, p.resolvedAt])).toEqual([[pack.paymentIntent, 'charge.refunded', null], [pack.paymentIntent, 'charge.refunded', null]]);
      expect((await billing(s)).extra.remaining).toBe(1000);
      expect(await grants(data, s)).toMatchObject([{ credits: 1000 }]);

      // Plan credits keep working, plan only.
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'plan-while-paused')));
      expect(await rowFor(data, s, 'plan-while-paused')).toMatchObject({ kind: 'spend', costNanoUsd: LUNA_BILL, extraNanoUsd: 0 });
      // With the plan's credits gone, the paused extra usage isn't spent: 402 extra_usage_paused.
      await leavePlan(data, s, 0);
      const refused = await chat(s, 'extra-while-paused');
      expect(refused.status).toBe(402);
      expect(await refused.json() as unknown).toEqual({ error: { code: 'extra_usage_paused' } });
      // No new pack while paused.
      const buy = await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' });
      expect(buy.status).toBe(409);
      expect(await buy.json() as unknown).toEqual({ error: { code: 'extra_usage_paused' } });

      // A dispute of another pack, then Stripe closing it won or lost: balances never move.
      await resumeExtra(data.db, await defaultWorkspace(data.db, s.user.id), { payments: 'all', by: 'test', call: 'test-resume-1' });
      const second = await buyPack(s);
      await s.stripe.disputePayment(second.sessionId);
      state = await billing(s);
      expect(state.extra).toEqual({ remaining: 2000, usable: false, paused: true });
      const charge = [...s.stripe.state.charges.values()].find(c => c.payment_intent === second.paymentIntent)!;
      for (const status of ['won', 'lost']) await s.stripe.emit('charge.dispute.closed', { id: 'dp_test', object: 'dispute', charge: charge.id, payment_intent: second.paymentIntent, status });
      expect((await billing(s)).extra).toEqual({ remaining: 2000, usable: false, paused: true });
      expect(s.stripe.deliveries.every(delivery => delivery.status === 200)).toBe(true);
    } finally { await s.stop(); }
  }));

test('a refund that lands before its pack is fulfilled still pauses, and the fulfillment still credits', async () =>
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
      expect((await billing(s)).extra).toEqual({ remaining: 0, usable: false, paused: true });
      const completed = s.stripe.state.events.filter(event => event.type === 'checkout.session.completed').at(-1)!;
      expect(await s.stripe.redeliver(completed.id)).toBe(200);
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: false, paused: true });
    } finally { await s.stop(); }
  }));

test('a fully refunded plan period unlocks no extra usage, and sells none; the extra usage waits for a paid period', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      await buyPack(s);
      const invoice = [...s.stripe.state.invoices.values()][0]!;
      await s.stripe.refund(invoice.id);
      const state = await billing(s);
      expect(state.status).toBe('active');
      expect(state.credits.remaining).toBe(0);
      expect(state.extra).toEqual({ remaining: 1000, usable: false, paused: false });
      const refused = await chat(s, 'refunded-period');
      expect(refused.status).toBe(402);
      expect(await rowFor(data, s, 'refunded-period')).toBeUndefined();
      expect((await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' })).status).toBe(409);
      // The next paid period spends it again.
      await s.stripe.renew(subscriptionId);
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: true, paused: false });
    } finally { await s.stop(); }
  }));

test('a payment failure delivered after the payment that cleared it leaves the plan paid', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      await s.stripe.renew(subscriptionId);
      const paid = [...s.stripe.state.invoices.values()].at(-1)!;
      // A stale failure of that same invoice (it was retried and paid), sent late: Stripe has it paid and the plan
      // active, so nothing changes.
      await s.stripe.emit('invoice.payment_failed', { ...paid, status: 'open', amount_paid: 0 });
      expect((await billing(s)).status).toBe('active');
      // (The fake's renewal period starts a second ahead.)
      await Bun.sleep(1100);
      s.ai.queue.push(luna);
      expect((await chat(s, 'after-stale-failure')).status).toBe(200);
      // And an older subscription snapshot sent after it doesn't reopen anything either.
      const older = { ...s.stripe.state.subscriptions.get(subscriptionId)!, status: 'past_due' };
      const event = { id: 'evt_old', object: 'event', api_version: '2026-11-18.endive', created: Math.floor(Date.now() / 1000) - 3600, type: 'customer.subscription.updated', livemode: false, data: { object: older } };
      const r = await s.app.request('/v2/stripe/webhook', { method: 'POST', headers: { 'content-type': 'application/json', 'stripe-signature': await sign(JSON.stringify(event)) }, body: JSON.stringify(event) }, s.env);
      expect(r.status).toBe(200);
      expect((await billing(s)).status).toBe('active');
      // A real failure still counts.
      await s.stripe.failRenewal(subscriptionId);
      expect((await billing(s)).status).toBe('past_due');
    } finally { await s.stop(); }
  }));

test('a paid Checkout credits the offer it was opened with, even after the pack price changes', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const r = await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' });
      const sessionId = ((await r.json()) as { url: string }).url.split('/').at(-1)!;
      expect(s.stripe.state.sessions.get(sessionId)!.metadata).toEqual({ extra_usage_credits_per_unit: '1000' });
      expect(await data.db.select().from(extraUsageOffers)).toMatchObject([{ sessionId, userId: s.user.id, creditsPerUnit: 1000 }]);
      // The environment's price is rotated while the page is open.
      s.env.STRIPE_PRICE_EXTRA_USAGE = 'price_rotated';
      s.stripe.setQuantity(sessionId, 3);
      await s.stripe.pay(sessionId);
      expect((await billing(s)).extra.remaining).toBe(3000);
    } finally { await s.stop(); }
  }));

test('overlapping requests: plan credits a slow request releases repay the extra usage a faster one drew', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      await buyPack(s);
      // 30,000 nano-USD of plan credits left, all of it held by a slow request still running.
      await leavePlan(data, s, 30_000);
      const slow = `request:${s.user.id}:req-extra-slow`;
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'hold', usage: 'inference', idempotencyKey: slow, credits: 0, model: 'openai/gpt-6-luna', holdNanoUsd: 30_000, extraNanoUsd: 0, holdExpiresAt: new Date(Date.now() + HOLD_TTL_MS), ...await current(s) });
      // A fast request meanwhile can only draw extra usage.
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'fast')));
      expect(await rowFor(data, s, 'fast')).toMatchObject({ costNanoUsd: LUNA_BILL, extraNanoUsd: LUNA_BILL });
      // The slow one settles far below its hold, releasing plan credits.
      await data.db.update(creditLedger).set({ kind: 'spend', costNanoUsd: LUNA_BILL }).where(eq(creditLedger.idempotencyKey, slow));
      // The next settlement repays the fast request's extra usage from them: plan first, whatever the order.
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'next')));
      expect(await rowFor(data, s, 'fast')).toMatchObject({ extraNanoUsd: 0 });
      expect(await rowFor(data, s, 'next')).toMatchObject({ extraNanoUsd: 0 });
      expect((await billing(s)).extra.remaining).toBe(1000);
      expect((await billing(s)).credits.used).toBe(1000);
    } finally { await s.stop(); }
  }));

test('Credits This Month counts plan credits only: the days add up to its used, extra usage apart', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      await buyPack(s);
      await leavePlan(data, s, 0);
      await spendExtra(data, s, 50 * CREDIT_NANO_USD);
      const state = await billing(s);
      expect(state.credits).toEqual({ included: 1000, used: 1000, remaining: 0 });
      expect(state.daily.reduce((sum: number, d: { credits: number }) => sum + d.credits, 0)).toBe(1000);
      expect(state.extra.remaining).toBe(950);
    } finally { await s.stop(); }
  }));

test('old goodwill grants move their unspent part into extra usage, once; accounts with a running request wait for a rerun; plan invoice grants stay', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const period = await periodOf(data, s.user.id);
      const old = { periodStart: new Date(period.periodStart.getTime() - 30 * 86_400_000), periodEnd: period.periodStart };
      // Last period: 1,000 plan + 300 goodwill, 1,100 spent, so 200 of the goodwill was left when it ended.
      await data.db.insert(creditLedger).values([
        { workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'grant', idempotencyKey: 'invoice:in_old', credits: 1000, ...old },
        { workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'grant', idempotencyKey: 'goodwill:old-call', credits: 300, ...old },
        { workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: `request:${s.user.id}:old`, credits: 0, costNanoUsd: 1_100 * CREDIT_NANO_USD, ...old },
        // This period: 10,000 goodwill on top of the plan's 1,000, with 400 spent: all of the goodwill is unspent.
        { workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'grant', idempotencyKey: 'goodwill:big-call', credits: 10_000, ...period },
        { workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: `request:${s.user.id}:now`, credits: 0, costNanoUsd: 400 * CREDIT_NANO_USD, ...period },
        // A request still running, holding 1,200 credits.
        { workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'hold', usage: 'inference', idempotencyKey: `request:${s.user.id}:running`, credits: 0, holdNanoUsd: 1_200 * CREDIT_NANO_USD, holdExpiresAt: new Date(Date.now() + HOLD_TTL_MS), ...period },
      ]);
      // While it runs, the account is skipped and listed; nothing moves.
      expect(await migrateGoodwill(data, CREDIT_NANO_USD)).toEqual({ moved: [], skipped: [s.user.id] });
      // It settles at nothing: the rerun moves all that is unspent.
      await data.db.update(creditLedger).set({ kind: 'spend', costNanoUsd: 0 }).where(eq(creditLedger.idempotencyKey, `request:${s.user.id}:running`));
      expect((await billing(s)).credits).toEqual({ included: 11_000, used: 400, remaining: 10_600 });
      const { moved, skipped } = await migrateGoodwill(data, CREDIT_NANO_USD);
      expect(skipped).toEqual([]);
      expect(moved.map(row => [row.key, row.moved]).sort()).toEqual([['goodwill:big-call', 10_000], ['goodwill:old-call', 200]]);
      const state = await billing(s);
      expect(state.credits).toEqual({ included: 1000, used: 400, remaining: 600 });
      expect(state.extra).toEqual({ remaining: 10_200, usable: true, paused: false });
      const rows = await data.db.select({ key: creditLedger.idempotencyKey, credits: creditLedger.credits, pool: creditLedger.pool }).from(creditLedger)
        .where(and(eq(creditLedger.userId, s.user.id), eq(creditLedger.kind, 'grant')));
      expect(Object.fromEntries(rows.map(row => [row.key, [row.pool, row.credits]]))).toMatchObject({
        'invoice:in_old': ['plan', 1000], 'goodwill:old-call': ['plan', 100], 'goodwill:big-call': ['plan', 0],
        'extra-from:goodwill:old-call': ['extra', 200], 'extra-from:goodwill:big-call': ['extra', 10_000],
      });
      // Again: nothing moves.
      expect(await migrateGoodwill(data, CREDIT_NANO_USD)).toEqual({ moved: [], skipped: [] });
      expect((await billing(s)).extra.remaining).toBe(10_200);
    } finally { await s.stop(); }
  }));

test('a stalled payment failure, read before a payment stored in the same Stripe second, never makes a paid plan past due', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      const paid = [...s.stripe.state.invoices.values()][0]!;
      // Stripe as a stalled handler saw it: the subscription past due and the invoice open (both since paid).
      const sub = s.stripe.state.subscriptions.get(subscriptionId)!;
      sub.status = 'past_due';
      s.stripe.state.invoices.get(paid.id)!.status = 'open';
      await s.stripe.emit('invoice.payment_failed', { ...paid, status: 'open', amount_paid: 0 });
      expect((await billing(s)).status).toBe('active');
      // A past-due snapshot of the same second loses to the paid state; a newer one wins.
      const send = async (created: number) => {
        const event = { id: `evt_snap_${created}`, object: 'event', api_version: '2026-11-18.endive', created, type: 'customer.subscription.updated', livemode: false, data: { object: { ...sub } } };
        return (await s.app.request('/v2/stripe/webhook', { method: 'POST', headers: { 'content-type': 'application/json', 'stripe-signature': await sign(JSON.stringify(event)) }, body: JSON.stringify(event) }, s.env)).status;
      };
      const [stored] = await data.db.select({ at: subscriptions.stripeUpdatedAt }).from(subscriptions).where(eq(subscriptions.id, subscriptionId));
      expect(await send(Math.floor(stored!.at.getTime() / 1000))).toBe(200);
      expect((await billing(s)).status).toBe('active');
      expect(await send(Math.floor(stored!.at.getTime() / 1000) + 5)).toBe(200);
      expect((await billing(s)).status).toBe('past_due');
    } finally { await s.stop(); }
  }));

test('a pack refunded before it is fulfilled, resumed meanwhile, is paused again when its credits arrive', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      s.stripe.failRequests(/line_items/);
      const { sessionId, paymentIntent } = await buyPack(s);
      s.stripe.failRequests(null);
      await s.stripe.refundPayment(sessionId);
      // Support resumes before the credits exist (nothing to settle yet).
      expect(await resumeExtra(data.db, await defaultWorkspace(data.db, s.user.id), { payments: 'all', by: 'test', call: 'early' })).toEqual({ resolved: [paymentIntent], replay: false });
      expect((await billing(s)).extra).toEqual({ remaining: 0, usable: true, paused: false });
      const completed = s.stripe.state.events.filter(event => event.type === 'checkout.session.completed').at(-1)!;
      expect(await s.stripe.redeliver(completed.id)).toBe(200);
      // The refunded payment's credits arrive paused.
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: false, paused: true });
    } finally { await s.stop(); }
  }));

test('only a payment of a recorded extra usage Checkout pauses extra usage; another one-time charge refunded does nothing', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      await buyPack(s);
      const customer = [...s.stripe.state.customers.values()][0]!.id;
      s.stripe.state.charges.set('ch_unrelated', { id: 'ch_unrelated', object: 'charge', amount: 2000, amount_refunded: 0, currency: 'usd', customer, payment_intent: 'pi_unrelated', paid: true, refunded: false, livemode: false, created: Math.floor(Date.now() / 1000) });
      await s.stripe.emit('charge.refunded', { ...s.stripe.state.charges.get('ch_unrelated')!, refunded: true, amount_refunded: 2000 });
      await s.stripe.emit('charge.dispute.created', { id: 'dp_unrelated', object: 'dispute', amount: 2000, charge: 'ch_unrelated', payment_intent: 'pi_unrelated', status: 'needs_response' });
      expect((await billing(s)).extra).toEqual({ remaining: 1000, usable: true, paused: false });
      expect(await data.db.select().from(extraUsagePauses)).toEqual([]);
    } finally { await s.stop(); }
  }));

test('no pack is sold once the paid period has ended, before its renewal arrives', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      await data.db.update(subscriptions).set({ currentPeriodEnd: new Date(Date.now() - 1000) }).where(eq(subscriptions.id, subscriptionId));
      const r = await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' });
      expect(r.status).toBe(409);
      expect(await r.json() as unknown).toEqual({ error: { code: 'plan_required' } });
    } finally { await s.stop(); }
  }));

test('a repayment a settlement missed is made at the next balance read and the next request', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      await buyPack(s);
      // A settled request drew extra usage while plan credits are free (its settlement's repayment failed).
      await spendExtra(data, s, 200 * CREDIT_NANO_USD);
      const drawn = `request:${s.user.id}:extra-${ids}`;
      let state = await billing(s);
      expect(state.extra.remaining).toBe(1000);
      expect(state.credits).toEqual({ included: 1000, used: 200, remaining: 800 });
      const [row] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, drawn));
      expect(row!.extraNanoUsd).toBe(0);
      // Again: nothing more moves (it is cumulative, not a delta).
      state = await billing(s);
      expect(state.extra.remaining).toBe(1000);
      // And at a request's reservation.
      await spendExtra(data, s, 100 * CREDIT_NANO_USD);
      const later = `request:${s.user.id}:extra-${ids}`;
      s.ai.queue.push(luna);
      fxReduce(await frames(await chat(s, 'repays')));
      const [repaid] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, later));
      expect(repaid!.extraNanoUsd).toBe(0);
    } finally { await s.stop(); }
  }));

test('a paid extra usage session the Worker never recorded an offer for is refused loudly, never credited', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const customer = [...s.stripe.state.customers.values()][0]!.id;
      const session = { id: 'cs_no_offer', object: 'checkout.session', mode: 'payment', customer, status: 'complete', payment_status: 'paid', payment_intent: 'pi_no_offer', amount_total: 500, metadata: {}, line_items: [{ price: priceId(s.stripe, 'powermove_extra_usage_1000'), quantity: '1' }] };
      s.stripe.state.sessions.set(session.id, session);
      await s.stripe.emit('checkout.session.completed', session);
      expect(s.stripe.deliveries.at(-1)).toMatchObject({ type: 'checkout.session.completed', status: 500 });
      expect((await billing(s)).extra.remaining).toBe(0);
    } finally { await s.stop(); }
  }));
