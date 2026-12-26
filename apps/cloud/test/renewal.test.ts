/* A plan's next period is paid for as it begins. Stripe says that it has begun, and its invoice is a draft for an hour. */
import { expect, spyOn, test } from 'bun:test';
import Stripe from 'stripe';
import { billing, stack, subscribe } from './billing-helpers';
import { withData } from './db';

test('a renewal is paid for as it begins, once, and nothing else about a plan pays for anything', async () => withData(async (data) => {
  const s = await stack(data), error = spyOn(console, 'error').mockImplementation(() => {}), asked: string[] = [];
  const { subscriptionId } = await subscribe(s), sub = () => s.stripe.state.subscriptions.get(subscriptionId)!, first = [...s.stripe.state.invoices.values()].at(-1)!;
  let card = true, up = true;
  // Stripe, whose two calls for a draft are answered here.
  const front = Bun.serve({ port: 0, async fetch(request) {
    const { pathname, search } = new URL(request.url), [, id, what] = /^\/v1\/invoices\/(in_\w+)\/(finalize|pay)$/.exec(pathname) ?? [], invoice = s.stripe.state.invoices.get(id ?? '');
    if (!invoice) return fetch(s.stripe.url + pathname + search, { method: request.method, headers: request.headers, body: request.method === 'GET' ? null : await request.text() });
    asked.push(what!);
    if (!up) return Response.json({ error: { type: 'api_error', message: 'down' } }, { status: 500 });
    if (what === 'finalize') invoice.status = 'open';
    else if (!card) { sub().status = 'past_due'; await s.stripe.emit('invoice.payment_failed', invoice); return Response.json({ error: { type: 'card_error', code: 'card_declined', message: 'declined' } }, { status: 402 }); }
    else { Object.assign(invoice, { status: 'paid', amount_paid: invoice.amount_due }); await s.stripe.emit('invoice.paid', invoice); }
    return Response.json(invoice);
  } });
  try {
    s.env.STRIPE_API_BASE = front.url.origin;
    let events = 0;
    const says = async (previous_attributes: object) => {
      const payload = JSON.stringify({ id: `evt_renewal${++events}`, object: 'event', created: Math.floor(Date.now() / 1000), type: 'customer.subscription.updated', data: { object: sub(), previous_attributes } });
      const signature = await Stripe.webhooks.generateTestHeaderStringAsync({ payload, secret: s.env.STRIPE_WEBHOOK_SECRET! });
      expect((await s.app.request('/v2/stripe/webhook', { method: 'POST', headers: { 'stripe-signature': signature }, body: payload }, s.env)).status).toBe(200);
      return asked.splice(0);
    };
    /** The next period begins, with a draft. */
    const begins = (billing_reason = 'subscription_cycle', draft: object = {}, plan: object = {}) => {
      const item = sub().items.data[0], start = item.current_period_start + 1, end = item.current_period_end + 1, id = `in_draft${++events}`, latest_invoice = sub().latest_invoice ?? first.id;
      const invoice = structuredClone(first);
      Object.assign(invoice, { id, status: 'draft', auto_advance: true, collection_method: 'charge_automatically', amount_paid: 0, billing_reason, ...draft }); invoice.lines.data[0].period = { start, end };
      s.stripe.state.invoices.set(id, invoice); Object.assign(item, { current_period_start: start, current_period_end: end }); Object.assign(sub(), { status: 'active', pause_collection: null, latest_invoice: id }, plan);
      return says({ latest_invoice });
    };
    expect(await begins()).toEqual(['finalize', 'pay']);
    expect((await billing(s)).credits).toEqual({ included: 1000, used: 0, remaining: 1000 });
    // It is paid already, or nothing about its invoice changed, or it is an invoice of another kind.
    expect([await says({ latest_invoice: first.id }), await says({ cancel_at_period_end: true }), await begins('subscription_update')]).toEqual([[], [], []]);
    // Stripe was told to leave this one: payments are paused, or it isn't to go on by itself, or it is sent to someone who pays it.
    expect(await begins('subscription_cycle', { auto_advance: false }, { pause_collection: { behavior: 'keep_as_draft', resumes_at: null } })).toEqual([]);
    expect(await begins('subscription_cycle', {}, { pause_collection: { behavior: 'void', resumes_at: null } })).toEqual([]);
    expect(await begins('subscription_cycle', { auto_advance: false }, { status: 'unpaid' })).toEqual([]);
    expect([await begins('subscription_cycle', { auto_advance: false }), await begins('subscription_cycle', { collection_method: 'send_invoice' })]).toEqual([[], []]);
    // Stripe not answering is no loss: it takes the payment itself, later.
    up = false;
    expect(new Set(await begins())).toEqual(new Set(['finalize']));
    up = true; card = false; await Bun.sleep(1100);
    expect(await begins()).toEqual(['finalize', 'pay']);
    expect((await billing(s)).credits.remaining).toBe(0);
    expect(error.mock.calls.filter(([what]) => what === 'billing: renewal not paid yet').map(([, why]) => why)).toHaveLength(2);
    // A plan of someone we don't know is none of ours to pay for.
    const other = structuredClone(sub()); other.id = 'sub_other'; other.customer = 'cus_other'; s.stripe.state.subscriptions.set(subscriptionId, other);
    expect(await begins()).toEqual([]);
  } finally { error.mockRestore(); await front.stop(true); await s.stop(); }
}));
