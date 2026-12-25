/* Money taken for a plan nobody has: whatever Stripe refuses or whenever it happens, it ends refunded and canceled. */
import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { withData } from './db';
import { billing, buyPack, elsewhere, stack, subscribe, unheard, type Stack } from './billing-helpers';
import { user } from '../src/db/auth-schema';
import { checkoutSessions, stripeCustomers, stripeEvents, subscriptions, workspaces } from '../src/db/schema';
import { forgetBilling } from '../src/billing/checkout';
import { spendingPeriod } from '../src/billing/ledger';
import { workspacePlan } from '../src/billing/workspace-plan';
import { runGc } from '../src/gc';

const open = async (s: Stack) => {
  const r = await s.request('/v2/billing/checkout', { json: { plan: 'aerolite' } });
  return { status: r.status, session: r.status === 200 ? ((await r.json()) as { url: string }).url.split('/').at(-1)! : null };
};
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

    s.stripe.failRequests(/DELETE \/v1\/subscriptions/);
    await s.stripe.pay(await elsewhere(s, customer));
    const lost = subs(s).at(-1)!, now = () => [lost.status, refunded(s, lost.id)];
    // Written down, so Stripe needn't send it again, and nothing is refunded while more can be taken.
    expect([answered(s), ...now()]).toEqual([200, 'active', [false]]);
    s.stripe.failRequests(/POST \/v1\/refunds/);
    await runGc(data, s.env);
    expect(now()).toEqual(['canceled', [false]]);
    s.stripe.failRequests(null);
    await runGc(data, s.env);
    expect(now()).toEqual(['canceled', [true]]);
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
      const undone = () => second.status === 'canceled' && refunded(s, second.id).every(Boolean);
      expect(undone()).toBe(false);
      // Stripe sending everything again doesn't make it forget, nor does a sweep that fails too.
      for (const event of [...s.stripe.state.events]) await s.stripe.redeliver(event.id);
      await runGc(data, s.env);
      expect(undone()).toBe(false);
      s.stripe.failRequests(null);
      await runGc(data, s.env);
      expect([second.status, refunded(s, second.id), subs(s)[0]!.status, refunded(s, subscriptionId)]).toEqual(['canceled', [true], 'active', [false]]);
      const calls = s.stripe.calls.length;
      await runGc(data, s.env);
      expect(s.stripe.calls.length).toBe(calls);
    } finally { await s.stop(); }
  }));
}

const charges = (s: Stack) => [...s.stripe.state.charges.values()];

test('extra usage paid for just as its account is deleted is given back, however often Stripe fails', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const kept = await buyPack(s);
    let intent = '';
    await unheard(s, async () => { intent = (await buyPack(s)).paymentIntent; });
    const paid = s.stripe.state.events.filter(event => event.type === 'checkout.session.completed').at(-1)!;
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    s.stripe.failRequests(/POST \/v1\/refunds/);
    expect(await s.stripe.redeliver(paid.id)).toBe(200);
    const refunds = () => [kept.paymentIntent, intent].map(id => charges(s).find(charge => charge.payment_intent === id)!.refunded);
    expect(refunds()).toEqual([false, false]);
    await runGc(data, s.env);
    expect(refunds()).toEqual([false, false]);
    s.stripe.failRequests(null);
    await runGc(data, s.env);
    // Only the one nobody had anything of.
    expect(refunds()).toEqual([false, true]);
    for (const event of [...s.stripe.state.events]) await s.stripe.redeliver(event.id);
    await runGc(data, s.env);
    expect(refunds()).toEqual([false, true]);
  } finally { await s.stop(); }
}));

test('a second subscription is undone though the first ends meanwhile, and is never the plan in between', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { subscriptionId } = await subscribe(s), extra = await elsewhere(s, subs(s)[0]!.customer);
    await later();
    s.stripe.failRequests(/POST \/v1\/refunds/);
    await s.stripe.pay(extra);
    const second = subs(s)[1]!;
    expect(refunded(s, second.id)).toEqual([false]);
    // The first is what they have, with its credits, whatever Stripe says of the other.
    await s.stripe.emit('customer.subscription.updated', second);
    expect(await billing(s)).toMatchObject({ plan: { id: 'aerolite' }, credits: { included: 1000, remaining: 1000 } });
    expect((await spendingPeriod(data.db, s.user.workspaceId!))?.subscriptionId).toBe(subscriptionId);
    await s.stripe.end(subscriptionId);
    s.stripe.failRequests(null);
    await runGc(data, s.env);
    expect([second.status, refunded(s, second.id), refunded(s, subscriptionId)]).toEqual(['canceled', [true], [false]]);
  } finally { await s.stop(); }
}));

test('nothing can be paid for a second subscription once its refunds are listed', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const extra = await elsewhere(s, subs(s)[0]!.customer);
    await later();
    // It renews, and that is paid, at the last moment it can.
    s.stripe.before(/^DELETE \/v1\/subscriptions/, () => unheard(s, () => s.stripe.renew(subs(s)[1]!.id)));
    await s.stripe.pay(extra);
    await runGc(data, s.env);
    const second = subs(s)[1]!;
    expect([second.status, refunded(s, second.id)]).toEqual(['canceled', [true, true]]);
  } finally { await s.stop(); }
}));

test('an invoice nobody paid yet can\'t be paid once its subscription is undone', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const extra = await elsewhere(s, subs(s)[0]!.customer);
    await later();
    s.stripe.failRequests(/DELETE \/v1\/subscriptions/);
    await s.stripe.pay(extra);
    const second = subs(s)[1]!;
    await s.stripe.failRenewal(second.id);
    s.stripe.failRequests(null);
    await runGc(data, s.env);
    expect([...s.stripe.state.invoices.values()].filter(invoice => invoice.parent.subscription_details.subscription === second.id).map(({ status }) => status)).toEqual(['paid', 'void']);
    expect(second.status).toBe('canceled');
  } finally { await s.stop(); }
}));

test('a second subscription is the plan when the first turns out to have ended at Stripe', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { subscriptionId } = await subscribe(s), extra = await elsewhere(s, subs(s)[0]!.customer);
    await unheard(s, () => s.stripe.end(subscriptionId));
    await later();
    await s.stripe.pay(extra);
    const second = subs(s)[1]!;
    await runGc(data, s.env);
    expect([second.status, refunded(s, second.id)]).toEqual(['active', [false]]);
    expect((await spendingPeriod(data.db, s.user.workspaceId!))?.subscriptionId).toBe(second.id);
    expect(await billing(s)).toMatchObject({ credits: { remaining: 1000 } });
  } finally { await s.stop(); }
}));

test('a disputed payment stays owed until the bank has decided', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const extra = await elsewhere(s, subs(s)[0]!.customer);
    await later();
    s.stripe.failRequests(/POST \/v1\/refunds/);
    await s.stripe.pay(extra);
    const second = subs(s)[1]!, invoice = [...s.stripe.state.invoices.values()].at(-1)!, owed = async () => (await data.db.select().from(stripeEvents).where(eq(stripeEvents.id, second.id)))[0]!.type;
    s.stripe.failRequests(null);
    await s.stripe.dispute(invoice.id);
    await runGc(data, s.env);
    expect([await owed(), second.status]).toEqual(['undo', 'canceled']);
    // Won: it is ours again, and so still to be given back.
    const dispute = s.stripe.state.events.at(-1)!.data.object;
    s.stripe.state.charges.get(invoice.charge)!.disputed = false;
    await s.stripe.emit('charge.dispute.closed', { ...dispute, status: 'won' });
    await runGc(data, s.env);
    expect([await owed(), refunded(s, second.id)]).toEqual(['undone', [true]]);
  } finally { await s.stop(); }
}));

test('a subscription that was the plan until an earlier one was paid takes only its own credits with it', async () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { subscriptionId } = await subscribe(s), customer = subs(s)[0]!.customer, of = eq(subscriptions.id, subscriptionId);
    const [was] = await data.db.select().from(subscriptions).where(of);
    await data.db.update(subscriptions).set({ status: 'incomplete' }).where(of);
    await s.stripe.pay(await elsewhere(s, customer));
    const later = subs(s).at(-1)!.id;
    expect((await spendingPeriod(data.db, s.user.workspaceId!))?.subscriptionId).toBe(later);
    await data.db.update(subscriptions).set({ status: was!.status }).where(of);
    await s.stripe.emit('customer.subscription.updated', s.stripe.state.subscriptions.get(subscriptionId)!);
    expect([subs(s).map((sub) => sub.status), refunded(s, later), refunded(s, subscriptionId)]).toEqual([['active', 'canceled'], [true], [false]]);
    expect(await workspacePlan(data.db, s.user.workspaceId!)).toBe('aerolite');
    expect((await billing(s)).credits).toEqual({ included: 1000, used: 0, remaining: 1000 });
  } finally { await s.stop(); }
}));
