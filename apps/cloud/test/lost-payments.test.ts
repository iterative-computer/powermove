/* Money taken for a plan nobody has: whatever Stripe refuses or whenever it happens, it ends refunded and canceled. */
import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { withData } from './db';
import { buyPack, priceId, stack, subscribe, type Stack } from './billing-helpers';
import { user } from '../src/db/auth-schema';
import { checkoutSessions, stripeCustomers, subscriptions, workspaces } from '../src/db/schema';
import { forgetBilling } from '../src/billing/checkout';
import { runGc } from '../src/gc';

const open = async (s: Stack) => {
  const r = await s.request('/v2/billing/checkout', { json: { plan: 'aerolite' } });
  return { status: r.status, session: r.status === 200 ? ((await r.json()) as { url: string }).url.split('/').at(-1)! : null };
};
/** A Checkout of the same customer that the Worker's records know nothing of. */
const elsewhere = async (s: Stack, customer: string) => ((await (await fetch(`${s.stripe.url}/v1/checkout/sessions`, {
  method: 'POST', headers: { authorization: `Bearer ${s.env.STRIPE_SECRET_KEY}`, 'content-type': 'application/x-www-form-urlencoded' },
  body: new URLSearchParams({ mode: 'subscription', customer, 'line_items[0][price]': priceId(s.stripe, 'powermove_aerolite_monthly'), 'line_items[0][quantity]': '1', success_url: 'https://x/s', cancel_url: 'https://x/c' }),
})).json()) as { id: string }).id;
const subs = (s: Stack) => [...s.stripe.state.subscriptions.values()];
const refunded = (s: Stack, subscriptionId: string) => [...s.stripe.state.invoices.values()].filter(invoice => invoice.parent.subscription_details.subscription === subscriptionId).map(invoice => s.stripe.state.charges.get(invoice.charge)!.refunded as boolean);
const lastPaid = (s: Stack) => s.stripe.state.events.filter(event => event.type === 'invoice.paid').at(-1)!;
/** What the Worker answered to the last paid invoice. */
const answered = (s: Stack) => s.stripe.deliveries.filter(delivery => delivery.type === 'invoice.paid').at(-1)!.status;
const later = () => new Promise(resolve => setTimeout(resolve, 1100));

test('a Checkout paid while its account is being deleted leaves no subscription behind', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { session } = await open(s);
    s.stripe.before(/^POST \/v1\/checkout\/sessions\/\w+\/expire/, async () => { void s.stripe.pay(session!); });
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    expect(subs(s).map(sub => sub.status)).toEqual(['canceled']);
  } finally { await s.stop(); }
}));

test('a Checkout Stripe can\'t close refuses the delete', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { session } = await open(s);
    s.stripe.failRequests(/expire/);
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(503);
    expect(await data.db.select().from(user).where(eq(user.id, s.user.id))).toHaveLength(1);
    s.stripe.failRequests(null);
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    expect(s.stripe.state.sessions.get(session!)!.status).toBe('expired');
  } finally { await s.stop(); }
}));

test('a plan paid for an account that is gone is refunded and canceled, however often Stripe fails first', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const customer = subs(s)[0]!.customer as string;
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    const [old] = subs(s);
    // What was paid before the account closed is a teammate's to refund: a late event of it changes nothing.
    await s.stripe.redeliver(s.stripe.state.events.find(event => event.type === 'invoice.paid')!.id);
    await data.db.execute(sql`delete from stripe_events`);
    for (const event of [...s.stripe.state.events]) expect(await s.stripe.redeliver(event.id)).toBe(200);
    expect([old!.status, refunded(s, old!.id)]).toEqual(['canceled', [false]]);

    s.stripe.failRequests(/POST \/v1\/refunds/);
    await s.stripe.pay(await elsewhere(s, customer));
    const lost = subs(s).at(-1)!, paid = lastPaid(s);
    expect(answered(s)).toBe(500);
    s.stripe.failRequests(/DELETE \/v1\/subscriptions/);
    expect(await s.stripe.redeliver(paid.id)).toBe(500);
    expect([lost.status, refunded(s, lost.id)]).toEqual(['active', [true]]);
    s.stripe.failRequests(null);
    expect(await s.stripe.redeliver(paid.id)).toBe(200);
    expect([lost.status, refunded(s, lost.id)]).toEqual(['canceled', [true]]);
    expect(refunded(s, old!.id)).toEqual([false]);
  } finally { await s.stop(); }
}));

test('credits paid for as their account closes are refunded, once, and those it had already are not', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const had = await buyPack(s);
    const { url } = await (await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' })).json() as { url: string }, late = url.split('/').at(-1)!;
    s.stripe.failRequests(/checkout\/sessions$/);
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(503);
    s.stripe.failRequests(null);
    s.stripe.before(/expire/, async () => { void s.stripe.pay(late); });
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    for (const event of [...s.stripe.state.events]) expect(await s.stripe.redeliver(event.id)).toBe(200);
    const back = (intent: string) => [...s.stripe.state.charges.values()].find(charge => charge.payment_intent === intent)!.refunded;
    expect([back(had.paymentIntent), back(s.stripe.state.sessions.get(late)!.payment_intent)]).toEqual([false, true]);
  } finally { await s.stop(); }
}));

test('an account that closes while its payment is being recorded has it sent again and undone', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { subscriptionId } = await subscribe(s);
    await later();
    // Between the look and the transaction: the invoice is read for a coupon there.
    s.env.COMP_COUPONS = 'powermove-comp';
    const sub = subs(s)[0]!, price = sub.items.data[0].price;
    price.unit_amount = 0;
    s.stripe.before(/^GET \/v1\/invoices\/in_/, async () => {
      await forgetBilling(data.db, s.user.workspaceId);
      await data.db.update(workspaces).set({ deletedAt: new Date() }).where(eq(workspaces.id, s.user.workspaceId));
      await data.db.delete(user).where(eq(user.id, s.user.id));
    });
    await s.stripe.renew(subscriptionId);
    const paid = lastPaid(s);
    expect(answered(s)).toBe(500);
    expect(await s.stripe.redeliver(paid.id)).toBe(200);
    expect(sub.status).toBe('canceled');
  } finally { await s.stop(); }
}));

test('a customer the Worker did not make, or whose account is still there, is never refunded or canceled', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { subscriptionId } = await subscribe(s), sub = subs(s)[0]!;
    await data.db.delete(subscriptions); await data.db.delete(stripeCustomers);
    await later();
    await s.stripe.renew(subscriptionId);
    expect(answered(s)).toBe(500);
    s.stripe.state.customers.get(sub.customer)!.metadata = {};
    await later();
    await s.stripe.renew(subscriptionId);
    expect(answered(s)).toBe(200);
    expect([sub.status, refunded(s, sub.id)]).toEqual(['active', [false, false, false]]);
  } finally { await s.stop(); }
}));

test('a Checkout about to run out is closed before another opens, and one paid by then is the plan', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const first = await open(s);
    await data.db.update(checkoutSessions).set({ expiresAt: new Date(Date.now() + 120_000) });
    const second = await open(s);
    expect([s.stripe.state.sessions.get(first.session!)!.status, second.status]).toEqual(['expired', 200]);
    expect(second.session).not.toBe(first.session);
    // Stripe can't close it: no other is opened.
    await data.db.update(checkoutSessions).set({ expiresAt: new Date(Date.now() + 120_000) });
    s.stripe.failRequests(/expire/);
    expect((await open(s)).status).toBeGreaterThanOrEqual(500);
    s.stripe.failRequests(null);
    s.stripe.before(/expire/, async () => { s.stripe.state.sessions.get(second.session!)!.status = 'open'; Object.assign(s.stripe.state.sessions.get(second.session!)!, { status: 'complete', subscription: 'sub_paid0001' }); s.stripe.state.subscriptions.set('sub_paid0001', { id: 'sub_paid0001', object: 'subscription', status: 'active', customer: 'x', items: { data: [] } }); });
    expect((await open(s)).status).toBe(409);
  } finally { await s.stop(); }
}));

for (const [what, pattern] of [['the cancel', /DELETE \/v1\/subscriptions/], ['the list of invoices', /GET \/v1\/invoices$/], ['the payments of an invoice', /GET \/v1\/invoice_payments/], ['the refund', /POST \/v1\/refunds/]] as const) {
  test(`a second subscription is undone even when Stripe fails ${what} at first`, async () => withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s), extra = await elsewhere(s, subs(s)[0]!.customer);
      await later();
      s.stripe.failRequests(pattern);
      await s.stripe.pay(extra);
      const second = subs(s)[1]!;
      expect(second.status).toBe('active');
      // Stripe sending everything again doesn't make it forget, nor does a sweep that fails too.
      for (const event of [...s.stripe.state.events]) await s.stripe.redeliver(event.id);
      await runGc(data, s.env);
      expect(second.status).toBe('active');
      s.stripe.failRequests(null);
      await runGc(data, s.env);
      expect([second.status, refunded(s, second.id), subs(s)[0]!.status, refunded(s, subscriptionId)]).toEqual(['canceled', [true], 'active', [false]]);
      const calls = s.stripe.calls.length;
      await runGc(data, s.env);
      expect(s.stripe.calls.length).toBe(calls);
    } finally { await s.stop(); }
  }));
}
