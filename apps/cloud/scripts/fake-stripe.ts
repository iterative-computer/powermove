/* A small local Stripe for development and tests. The `emulate` package's Stripe has no subscriptions, invoices,
   Customer Portal or webhooks, so this covers the part of Stripe the Worker uses:
   - the REST calls (customers, prices and products by lookup key, Checkout Sessions, Billing Portal Sessions,
     subscription reads), form-encoded the way the Stripe SDK sends them;
   - a hosted Checkout page with a Pay button, and a Portal page (cancel at period end, resume, switch plan);
   - signed webhooks (`Stripe-Signature: t=…,v1=…`) posted to the Worker, in the current API's object shapes;
   - development controls: POST /_fake/subscriptions/:id/renew (a new period starts now, its invoice is paid),
     /fail-renewal (the renewal payment fails), /end (a subscription set to cancel at period end ends);
   - `failRequests(/pattern/)`: REST calls whose `METHOD /path` matches answer 500 (a Stripe outage), until reset;
   - the card a subscription's Checkout saves on its customer (listed, and detached);
   - payments: every paid invoice has a payment intent and a charge (invoice payments list them), refunds
     (charge.refunded), and controls for a dispute (charge.dispute.created), a voided or uncollectible invoice;
   - one-time payments (Checkout in `payment` mode, extra usage): Pay makes a payment intent and its charge, line
     items list the session's prices and quantities (`setQuantity` is the page's adjustable quantity), and `refundPayment` / `disputePayment` act on that charge;
   - a plan changed partway: an update that starts a new period now credits what is left of the old one on the same
     invoice (`create_preview` says the same beforehand), and waits as a `pending_update` while its payment doesn't go
     through; a subscription schedule changes the price at the period's end;
   - invoices made by hand (invoice items, finalize, pay, void), and cards that are declined or need the bank (`setCard`).

   bun scripts/fake-stripe.ts [--port 12111] [--webhook http://localhost:8787/v2/stripe/webhook]
   Worker env: STRIPE_API_BASE=http://localhost:12111 STRIPE_SECRET_KEY=sk_test_fake STRIPE_WEBHOOK_SECRET=whsec_fake */

export const FAKE_SECRET_KEY = 'sk_test_powermove_local_fake';
export const FAKE_WEBHOOK_SECRET = 'whsec_powermove_local_fake';

type Obj = Record<string, any>;
export interface FakeStripe {
  url: string;
  /** Every webhook delivered, with the Worker's status. */
  deliveries: Array<{ type: string; id: string; status: number }>;
  state: { customers: Map<string, Obj>; prices: Map<string, Obj>; products: Map<string, Obj>; sessions: Map<string, Obj>; subscriptions: Map<string, Obj>; invoices: Map<string, Obj>; charges: Map<string, Obj>; paymentMethods: Map<string, Obj>; schedules: Map<string, Obj>; events: Obj[]; /** Tax on top of every made-by-hand or prorated invoice, in percent. */ tax: number };
  /** Completes a Checkout Session as if the Pay button was pressed. Returns the success URL. */
  pay(sessionId: string, backdateDays?: number): Promise<string>;
  /** Its invoice is paid by the time anything is sent. `asStripe`: the period begins first, with a draft (`setCard` counts). */
  renew(subscriptionId: string, asStripe?: boolean): Promise<void>;
  failRenewal(subscriptionId: string): Promise<void>;
  /** The portal's actions, without the page. */
  setCancelAtPeriodEnd(subscriptionId: string, value: boolean): Promise<void>;
  switchPlan(subscriptionId: string, lookupKey: string): Promise<void>;
  /** What the customer's card does from now on: pays, is declined, or needs its bank's confirmation each time. */
  setCard(customerId: string, does: 'pays' | 'declines' | 'asks'): void;
  /** Pays an open invoice on its hosted page, as its person would. */
  payInvoice(invoiceId: string): Promise<void>;
  /** An update that waited for its payment is given up, and its invoice voided (after 23 hours). */
  expireUpdate(subscriptionId: string): Promise<void>;
  /** The bank decides a dispute of an invoice's payment. */
  closeDispute(invoiceId: string, status: 'won' | 'lost'): Promise<void>;
  end(subscriptionId: string): Promise<void>;
  /** Refunds an invoice's payment (as the Dashboard or the API would). */
  refund(invoiceId: string, amount?: number): Promise<void>;
  /** The customer's bank disputes an invoice's payment. */
  dispute(invoiceId: string): Promise<void>;
  /** An open invoice voided, or marked uncollectible. */
  voidInvoice(invoiceId: string): Promise<void>;
  markUncollectible(invoiceId: string): Promise<void>;
  /** The quantity a person picks on a Checkout page whose line item is adjustable. */
  setQuantity(sessionId: string, quantity: number): void;
  /** Refunds, or disputes, a paid one-time Checkout's payment. */
  refundPayment(sessionId: string, amount?: number): Promise<void>;
  disputePayment(sessionId: string): Promise<void>;
  /** Sends an event of any shape, signed (a test's own event). */
  emit(type: string, object: Obj): Promise<void>;
  /** REST calls whose `METHOD /path` matches answer 500 (Stripe down), until called with null. */
  failRequests(pattern: RegExp | null): void;
  /** Runs once, just before the next REST call that matches is answered: what someone does at that moment. The call
      waits for it, so one made inside a transaction can't have its webhooks waited for (`void stripe.pay(…)`). */
  before(pattern: RegExp, act: () => Promise<unknown>): void;
  /** Resolves once every webhook a REST call caused is delivered: Stripe answers a call before it sends them. */
  settled(): Promise<void>;
  /** Every REST call made, as `METHOD /path`. */
  calls: string[];
  /** Sends an already-delivered event again (a Stripe retry). */
  redeliver(eventId: string): Promise<number>;
  stop(): Promise<void>;
}

export interface FakeStripeOptions {
  port?: number;
  webhookUrl?: string;
  webhookSecret?: string;
  /** Delivers a signed webhook somewhere other than a URL (tests hand it to the app directly). */
  deliver?: (payload: string, signature: string) => Promise<number>;
  /** Creates the Powermove prices at start, plans and extra usage packs (otherwise `bun run stripe:setup` does). */
  seedPrices?: boolean;
}

const API_VERSION = '2026-11-18.endive';
const id = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll('-', '').slice(0, 24)}`;
const now = () => Math.floor(Date.now() / 1000);
const addMonth = (seconds: number) => { const date = new Date(seconds * 1000); date.setUTCMonth(date.getUTCMonth() + 1); return Math.floor(date.getTime() / 1000); };
const escape = (text: string) => text.replace(/[&<>"']/g, ch => `&#${ch.charCodeAt(0)};`);

/** Stripe's form encoding (`a[b][0][c]=d`) back into objects and arrays. */
export function parseForm(text: string): Obj {
  const root: Obj = {};
  for (const [rawKey, value] of new URLSearchParams(text)) {
    const keys = rawKey.split(/\[|\]\[|\]/).filter(Boolean);
    let node: any = root;
    keys.forEach((key, index) => {
      const last = index === keys.length - 1;
      if (last) { if (Array.isArray(node)) node.push(value); else node[key] = value; return; }
      const nextIsIndex = /^\d+$/.test(keys[index + 1]!);
      node[key] ??= nextIsIndex ? [] : {};
      node = node[key];
    });
  }
  // Arrays came in as objects keyed by index; normalise.
  const normalise = (value: any): any => {
    if (Array.isArray(value)) return value.map(normalise);
    if (value && typeof value === 'object') {
      const keys = Object.keys(value);
      if (keys.length && keys.every(key => /^\d+$/.test(key))) return keys.sort((a, b) => Number(a) - Number(b)).map(key => normalise(value[key]));
      return Object.fromEntries(keys.map(key => [key, normalise(value[key])]));
    }
    return value;
  };
  return normalise(root);
}

async function sign(secret: string, payload: string, timestamp = now()): Promise<string> {
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const mac = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(`${timestamp}.${payload}`));
  return `t=${timestamp},v1=${Array.from(new Uint8Array(mac), byte => byte.toString(16).padStart(2, '0')).join('')}`;
}

export function startFakeStripe(options: FakeStripeOptions = {}): FakeStripe {
  const secret = options.webhookSecret ?? FAKE_WEBHOOK_SECRET;
  const state: FakeStripe['state'] = { customers: new Map(), prices: new Map(), products: new Map(), sessions: new Map(), subscriptions: new Map(), invoices: new Map(), charges: new Map(), paymentMethods: new Map(), schedules: new Map(), events: [], tax: 0 };
  const deliveries: FakeStripe['deliveries'] = [];
  const calls: string[] = [];
  let failing: RegExp | null = null;
  let next: { pattern: RegExp; act: () => Promise<unknown> } | null = null;
  let base = '';

  function createProduct(name: string, metadata: Obj = {}) {
    const product = { id: id('prod'), object: 'product', name, active: true, metadata, created: now(), livemode: false };
    state.products.set(product.id, product);
    return product;
  }
  function createPrice(params: Obj) {
    const price = {
      id: id('price'), object: 'price', active: true, currency: params.currency ?? 'usd', unit_amount: Number(params.unit_amount ?? 0),
      product: params.product, lookup_key: params.lookup_key ?? null, metadata: params.metadata ?? {}, type: params.recurring ? 'recurring' : 'one_time',
      recurring: params.recurring ? { interval: params.recurring.interval ?? 'month', interval_count: 1 } : null, tax_behavior: params.tax_behavior ?? 'unspecified', livemode: false, created: now(),
    };
    state.prices.set(price.id, price);
    return price;
  }
  if (options.seedPrices) {
    for (const [name, lookup_key, plan, amount] of [['Powermove Aerolite', 'powermove_aerolite_monthly', 'aerolite', 999], ['Powermove Aero', 'powermove_aero_monthly', 'aero', 1999]] as const) {
      const product = createProduct(name, { plan });
      createPrice({ product: product.id, unit_amount: amount, lookup_key, metadata: { plan }, recurring: { interval: 'month' }, tax_behavior: 'exclusive' });
    }
    const pack = createProduct('Powermove extra usage: 1,000 credits', { pack: 'extra_usage' });
    createPrice({ product: pack.id, unit_amount: 500, lookup_key: 'powermove_extra_usage_1000', metadata: { pack: 'extra_usage' }, tax_behavior: 'exclusive' });
    createPrice({ product: createProduct('Powermove extra storage').id, unit_amount: 500, lookup_key: 'powermove_storage_500', tax_behavior: 'exclusive' });
  }
  const priceByLookup = (key: string) => [...state.prices.values()].find(price => price.lookup_key === key && price.active);

  const sending = new Set<Promise<unknown>>();
  const settled = async () => { while (sending.size) await Promise.all(sending); };
  /** What a REST call sets off: it answers without waiting for it. */
  const inBackground = (work: Promise<unknown>) => { const done = work.then(() => {}, () => {}).finally(() => sending.delete(done)); sending.add(done); };
  /** What someone does: over once everything it sets off is delivered. */
  const action = <A extends unknown[], T>(act: (...args: A) => Promise<T>) => async (...args: A): Promise<T> => { const work = act(...args); inBackground(work); const result = await work; await settled(); return result; };
  const disputes = new Map<string, Obj>();
  async function emit(type: string, object: Obj, previous_attributes?: Obj) {
    if (object.object === 'dispute') disputes.set(object.id, object);
    const event = { id: id('evt'), object: 'event', api_version: API_VERSION, created: now(), type, livemode: false, pending_webhooks: 1, request: { id: null, idempotency_key: null }, data: { object: structuredClone(object), ...(previous_attributes && { previous_attributes }) } };
    state.events.push(event);
    await send(event);
  }
  async function send(event: Obj): Promise<number> {
    const payload = JSON.stringify(event);
    const signature = await sign(secret, payload);
    let status = 0;
    try {
      if (options.deliver) status = await options.deliver(payload, signature);
      else if (options.webhookUrl) status = (await fetch(options.webhookUrl, { method: 'POST', headers: { 'content-type': 'application/json', 'stripe-signature': signature }, body: payload })).status;
    } catch { status = 0; }
    deliveries.push({ type: event.type, id: event.id, status });
    return status;
  }

  function invoiceFor(sub: Obj, reason: string, period: { start: number; end: number }, amount: number, status: 'paid' | 'open' | 'draft') {
    const item = sub.items.data[0];
    const invoice = {
      id: id('in'), object: 'invoice', customer: sub.customer, billing_reason: reason, status, auto_advance: status === 'draft' || status === 'open', collection_method: 'charge_automatically', currency: 'usd', number: `FAKE-${state.invoices.size + 1}`,
      amount_due: amount, amount_paid: status === 'paid' ? amount : 0, created: now(), livemode: false,
      parent: { type: 'subscription_details', subscription_details: { subscription: sub.id, metadata: sub.metadata } },
      lines: { object: 'list', has_more: false, data: [{ id: id('il'), object: 'line_item', amount, currency: 'usd', period, pricing: { type: 'price_details', price_details: { price: item.price.id, product: item.price.product } }, parent: { type: 'subscription_item_details', subscription_item_details: { subscription: sub.id, subscription_item: item.id, proration: false } } }] },
    } as Obj;
    if (status === 'paid') charged(invoice);
    invoice.hosted_invoice_url = `${base}/invoice/${invoice.id}`;
    state.invoices.set(invoice.id, invoice);
    sub.latest_invoice = invoice.id;
    return invoice;
  }
  /** Gives an invoice the payment that paid it. */
  function charged(invoice: Obj) {
    const amount = invoice.amount_due;
    const charge = { id: id('ch'), object: 'charge', amount, amount_refunded: 0, currency: 'usd', customer: invoice.customer, payment_intent: id('pi'), paid: true, refunded: false, disputed: false, livemode: false, created: now() };
    state.charges.set(charge.id, charge);
    Object.assign(invoice, { status: 'paid', amount_paid: amount, payment_intent: charge.payment_intent, charge: charge.id });
  }

  const cardDoes = new Map<string, 'pays' | 'declines' | 'asks'>();
  /** Charges the saved card for an open invoice; what Stripe answers when it doesn't go through. */
  function charge(invoice: Obj, method?: string): { code: string; message: string } | null {
    const card = state.paymentMethods.get(method ?? '');
    const does = card && card.customer === invoice.customer ? cardDoes.get(invoice.customer) ?? 'pays' : 'none';
    if (does === 'pays') { charged(invoice); return null; }
    return does === 'asks' ? { code: 'invoice_payment_intent_requires_action', message: 'This payment needs its bank.' } : does === 'none' ? { code: 'invoice_no_payment_method_types', message: 'No way to pay.' } : { code: 'card_declined', message: 'Your card was declined.' };
  }
  /** Charges for an invoice and tells of it; a plan whose card doesn't pay is past due. */
  function collect(invoice: Obj, method?: string): { failed: ReturnType<typeof charge>; told: Promise<void> } {
    const sub = state.subscriptions.get(invoice.parent?.subscription_details?.subscription), failed = charge(invoice, method ?? sub?.default_payment_method);
    if (failed && sub) sub.status = 'past_due';
    return { failed, told: (async () => { await emit(failed ? failedEvent(failed) : 'invoice.paid', invoice); if (failed && sub) await emit('customer.subscription.updated', sub, { status: 'active' }); })() };
  }
  const failedEvent = (error: { code: string }) => error.code === 'invoice_payment_intent_requires_action' ? 'invoice.payment_action_required' : 'invoice.payment_failed';

  /** The invoice of a price that changes now, with a new period from now: what is left of the old one, less than zero, and
      the whole of the new. */
  function changing(sub: Obj, priceId: string, at: number): Obj {
    const item = sub.items.data[0], price = state.prices.get(priceId)!, end = addMonth(at);
    const left = Math.round(item.price.unit_amount * (item.current_period_end - at) / (item.current_period_end - item.current_period_start));
    const invoice = invoiceFor({ ...sub, items: { data: [{ ...item, price }] } }, 'subscription_update', { start: at, end }, price.unit_amount, 'open');
    const [line] = invoice.lines.data;
    invoice.lines.data.unshift({ ...structuredClone(line), id: id('il'), amount: -left, period: { start: at, end: item.current_period_end }, pricing: { type: 'price_details', price_details: { price: item.price.id, product: item.price.product } }, parent: { type: 'subscription_item_details', subscription_item_details: { subscription: sub.id, subscription_item: item.id, proration: true } } });
    return totalled(invoice);
  }
  function totalled(invoice: Obj): Obj {
    const subtotal = invoice.lines.data.reduce((sum: number, line: Obj) => sum + line.amount, 0), total = subtotal + Math.round(subtotal * state.tax / 100);
    return Object.assign(invoice, { subtotal, total, amount_due: Math.max(0, total) });
  }
  const NO_DATE = 'You cannot specify `proration_date` when `billing_cycle_anchor=now`';
  const MANAGED = 'The subscription is managed by the subscription schedule, and updating any cancelation behavior directly is not allowed. Please update the schedule instead.';
  /** Whether it still has its schedule, which lets go of it only when its last phase is over. */
  function scheduled(sub: Obj): boolean {
    const schedule = state.schedules.get(sub.schedule);
    if (schedule && schedule.phases.length > 1 && Number(schedule.phases.at(-1).end_date) <= now()) { schedule.status = 'released'; sub.schedule = null; }
    return Boolean(sub.schedule);
  }
  const applyUpdate = (sub: Obj, priceId: string, at: number) => {
    Object.assign(sub, { pending_update: null, cancel_at_period_end: false, cancel_at: null });
    Object.assign(sub.items.data[0], { price: state.prices.get(priceId), current_period_start: at, current_period_end: addMonth(at) });
  };
  /** `items[0].price` with `billing_cycle_anchor=now`, `always_invoice` and `pending_if_incomplete`. */
  function changeNow(sub: Obj, form: Obj): Obj {
    const priceId = form.items[0].price, at = now(), invoice = changing(sub, priceId, at), failed = charge(invoice, sub.default_payment_method);
    sub.latest_invoice = invoice.id;
    if (failed) {
      sub.pending_update = { billing_cycle_anchor: at, expires_at: now() + 23 * 3600, subscription_items: [{ price: priceId }] };
      inBackground(emit(failedEvent(failed), invoice));
    } else { applyUpdate(sub, priceId, at); inBackground(emit('invoice.paid', invoice)); }
    inBackground(emit('customer.subscription.updated', sub));
    return { ...sub, latest_invoice: invoice };
  }
  async function payInvoice(invoiceId: string) {
    const invoice = state.invoices.get(invoiceId);
    if (invoice?.status !== 'open') throw new Error('no such open invoice');
    charged(invoice);
    const sub = state.subscriptions.get(invoice.parent?.subscription_details?.subscription);
    if (sub?.pending_update && sub.latest_invoice === invoiceId) { applyUpdate(sub, sub.pending_update.subscription_items[0].price, sub.pending_update.billing_cycle_anchor); await emit('customer.subscription.updated', sub); }
    await emit('invoice.paid', invoice);
  }
  async function expireUpdate(subscriptionId: string) {
    const sub = state.subscriptions.get(subscriptionId);
    if (!sub?.pending_update) throw new Error('nothing pending');
    sub.pending_update = null;
    await emit('customer.subscription.updated', sub);
    await closeInvoice(sub.latest_invoice, 'void');
  }

  /** `backdateDays` starts the period that many days ago (local seed data with a few days of history). */
  async function pay(sessionId: string, backdateDays = 0): Promise<string> {
    const session = state.sessions.get(sessionId);
    if (!session) throw new Error('no such session');
    if (session.status === 'complete') return session.success_url;
    const price = state.prices.get(session.line_items[0].price);
    if (!price) throw new Error('no such price');
    if (session.mode === 'payment') {
      const amount = session.line_items.reduce((total: number, item: Obj) => total + (state.prices.get(item.price)?.unit_amount ?? 0) * Number(item.quantity ?? 1), 0);
      const charge = { id: id('ch'), object: 'charge', amount, amount_refunded: 0, currency: 'usd', customer: session.customer, payment_intent: id('pi'), paid: true, refunded: false, disputed: false, livemode: false, created: now() };
      state.charges.set(charge.id, charge);
      Object.assign(session, { status: 'complete', payment_status: 'paid', payment_intent: charge.payment_intent, amount_total: amount });
      await emit('checkout.session.completed', session);
      return session.success_url;
    }
    const start = now() - Math.round(backdateDays * 86_400), end = addMonth(start);
    const sub = {
      id: id('sub'), object: 'subscription', customer: session.customer, status: 'active', cancel_at_period_end: false, cancel_at: null, canceled_at: null,
      created: start, livemode: false, metadata: session.subscription_data?.metadata ?? {}, automatic_tax: { enabled: true }, default_payment_method: null as string | null,
      items: { object: 'list', has_more: false, data: [{ id: id('si'), object: 'subscription_item', price, quantity: 1, current_period_start: start, current_period_end: end }] },
    };
    state.subscriptions.set(sub.id, sub);
    const card = { id: id('pm'), object: 'payment_method', type: 'card', customer: session.customer };
    state.paymentMethods.set(card.id, card);
    // Checkout saves it on the subscription: the customer has no default, so an invoice of its own needs to be told.
    sub.default_payment_method = card.id;
    Object.assign(session, { status: 'complete', payment_status: 'paid', subscription: sub.id });
    const invoice = invoiceFor(sub, 'subscription_create', { start, end }, price.unit_amount, 'paid');
    // Stripe doesn't order these; the Worker must not depend on it.
    await emit('customer.subscription.created', sub);
    await emit('invoice.paid', invoice);
    await emit('checkout.session.completed', session);
    return session.success_url;
  }

  async function renew(subscriptionId: string, asStripe = false) {
    const sub = state.subscriptions.get(subscriptionId);
    if (!sub) throw new Error('no such subscription');
    const item = sub.items.data[0];
    const start = Math.max(now(), item.current_period_start + 1), end = addMonth(start);
    item.current_period_start = start; item.current_period_end = end;
    sub.status = 'active';
    if (scheduled(sub)) {
      const [, next] = state.schedules.get(sub.schedule)!.phases;
      item.price = state.prices.get(next.items[0].price);
      Object.assign(next, { start_date: start, end_date: next.duration ? end : start + Number(next.end_date) - Number(next.start_date) });
    }
    if (!asStripe) {
      await emit('invoice.paid', invoiceFor(sub, 'subscription_cycle', { start, end }, item.price.unit_amount, 'paid'));
      await emit('customer.subscription.updated', sub);
      return;
    }
    // The period begins with its invoice a draft, which is paid for about an hour later, unless someone does it before.
    const latest_invoice = sub.latest_invoice, invoice = invoiceFor(sub, 'subscription_cycle', { start, end }, item.price.unit_amount, 'draft');
    await emit('customer.subscription.updated', sub, { latest_invoice });
    if (invoice.status === 'draft') { invoice.status = 'open'; await collect(invoice).told; }
  }

  async function failRenewal(subscriptionId: string) {
    const sub = state.subscriptions.get(subscriptionId);
    if (!sub) throw new Error('no such subscription');
    const item = sub.items.data[0];
    const start = Math.max(now(), item.current_period_start + 1), end = addMonth(start);
    item.current_period_start = start; item.current_period_end = end;
    const invoice = invoiceFor(sub, 'subscription_cycle', { start, end }, item.price.unit_amount, 'open');
    // As Stripe: the subscription is past due by the time either event is sent.
    sub.status = 'past_due';
    await emit('invoice.payment_failed', invoice);
    await emit('customer.subscription.updated', sub);
  }

  async function setCancelAtPeriodEnd(subscriptionId: string, value: boolean) {
    const sub = state.subscriptions.get(subscriptionId);
    if (!sub) throw new Error('no such subscription');
    sub.cancel_at_period_end = value;
    sub.cancel_at = value ? sub.items.data[0].current_period_end : null;
    await emit('customer.subscription.updated', sub);
  }

  async function switchPlan(subscriptionId: string, lookupKey: string) {
    const sub = state.subscriptions.get(subscriptionId);
    const price = priceByLookup(lookupKey);
    if (!sub || !price) throw new Error('no such subscription or price');
    const item = sub.items.data[0];
    const upgrade = price.unit_amount > item.price.unit_amount;
    const prorated = Math.round((price.unit_amount - item.price.unit_amount) * (item.current_period_end - now()) / (item.current_period_end - item.current_period_start));
    item.price = price;
    await emit('customer.subscription.updated', sub);
    // An upgrade is invoiced now (Stripe's default proration); a downgrade leaves a credit for the next invoice.
    if (upgrade) await emit('invoice.paid', invoiceFor(sub, 'subscription_update', { start: item.current_period_start, end: item.current_period_end }, prorated, 'paid'));
  }

  const chargeOf = (invoiceId: string) => {
    const invoice = state.invoices.get(invoiceId);
    const charge = invoice?.charge && state.charges.get(invoice.charge);
    if (!charge) throw new Error('no payment for that invoice');
    return charge;
  };
  /** Refunds `amount` cents of a charge (all of what is left by default); Stripe sends charge.refunded for a
      partial refund too, with `refunded` true only once all of it is. */
  async function refundCharge(charge: Obj, amount = charge.amount - charge.amount_refunded) {
    charge.amount_refunded = Math.min(charge.amount, charge.amount_refunded + amount);
    charge.refunded = charge.amount_refunded >= charge.amount;
    await emit('charge.refunded', charge);
  }
  async function refund(invoiceId: string, amount?: number) { await refundCharge(chargeOf(invoiceId), amount); }
  async function disputeCharge(charge: Obj) {
    charge.disputed = true;
    await emit('charge.dispute.created', { id: id('dp'), object: 'dispute', amount: charge.amount, charge: charge.id, payment_intent: charge.payment_intent, status: 'needs_response', reason: 'fraudulent', livemode: false, created: now() });
  }
  async function dispute(invoiceId: string) { await disputeCharge(chargeOf(invoiceId)); }
  async function closeDispute(invoiceId: string, status: 'won' | 'lost') {
    const charge = chargeOf(invoiceId), made = [...disputes.values()].reverse().find(entry => entry.charge === charge.id);
    if (!made) throw new Error('no dispute of that payment');
    if (status === 'won') charge.disputed = false;
    await emit('charge.dispute.closed', Object.assign(made, { status }));
  }
  const paymentOf = (sessionId: string) => {
    const intent = state.sessions.get(sessionId)?.payment_intent;
    const charge = intent && [...state.charges.values()].find(entry => entry.payment_intent === intent);
    if (!charge) throw new Error('no payment for that session');
    return charge;
  };
  async function closeInvoice(invoiceId: string, status: 'void' | 'uncollectible') {
    const invoice = state.invoices.get(invoiceId);
    if (!invoice) throw new Error('no such invoice');
    invoice.status = status;
    await emit(status === 'void' ? 'invoice.voided' : 'invoice.marked_uncollectible', invoice);
  }

  async function end(subscriptionId: string) {
    const sub = state.subscriptions.get(subscriptionId);
    if (!sub) throw new Error('no such subscription');
    Object.assign(sub, { status: 'canceled', canceled_at: now(), ended_at: now() });
    await emit('customer.subscription.deleted', sub);
  }

  const setup = { webhook_endpoints: [] as Obj[], 'billing_portal/configurations': [] as Obj[], tax: { status: 'pending' } as Obj };
  const list = (data: Obj[], url: string) => ({ object: 'list', data, has_more: false, url });
  const error = (status: number, message: string, code?: string) => Response.json({ error: { type: 'invalid_request_error', message, code } }, { status });
  const html = (title: string, body: string) => new Response(`<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escape(title)}</title><style>body{font:15px/1.5 -apple-system,system-ui,sans-serif;max-width:420px;margin:64px auto;padding:0 16px;color:#1b1d23}h1{font-size:20px;font-weight:600}.muted{color:#6b6f78}button,a.button{display:inline-block;margin:6px 6px 0 0;padding:10px 16px;border-radius:6px;border:0;background:#635bff;color:#fff;font:inherit;text-decoration:none}button.secondary,a.secondary{background:#e8e8ee;color:#1b1d23}form{display:inline}.card{border:1px solid #e3e3e8;border-radius:10px;padding:20px;margin:16px 0}</style></head><body><p class="muted">Local fake Stripe · no real payment</p>${body}</body></html>`, { headers: { 'content-type': 'text/html; charset=utf-8' } });

  const server = Bun.serve({
    port: options.port ?? 0,
    async fetch(request) {
      const url = new URL(request.url);
      const path = url.pathname;
      const method = request.method;
      const form = method !== 'GET' ? parseForm(await request.text()) : {};
      let match: RegExpMatchArray | null;

      // Hosted pages (what the browser sees).
      if ((match = path.match(/^\/checkout\/(cs_\w+)$/)) && method === 'GET') {
        const session = state.sessions.get(match[1]!);
        if (!session) return error(404, 'no such session');
        const price = state.prices.get(session.line_items[0].price);
        const product = price && state.products.get(price.product);
        return html('Checkout', `<h1>${escape(product?.name ?? 'Subscription')}</h1><div class="card"><p>$${((price?.unit_amount ?? 0) / 100).toFixed(2)}${session.mode === 'payment' ? ' once' : ' a month'}, plus tax</p><p class="muted">Billing address and tax ID would be collected here.</p><form method="post" action="/checkout/${session.id}/pay"><button type="submit">Pay</button></form><a class="button secondary" href="${escape(session.cancel_url)}">Cancel</a></div>`);
      }
      if ((match = path.match(/^\/checkout\/(cs_\w+)\/pay$/)) && method === 'POST') {
        try { return Response.redirect(await pay(match[1]!), 303); } catch (e) { return error(400, (e as Error).message); }
      }
      if ((match = path.match(/^\/portal\/(bps_\w+)$/)) && method === 'GET') {
        const portal = state.sessions.get(match[1]!);
        if (!portal) return error(404, 'no such portal session');
        const subs = [...state.subscriptions.values()].filter(sub => sub.customer === portal.customer && sub.status !== 'canceled');
        const rows = subs.map(sub => {
          const price = sub.items.data[0].price;
          const other = price.lookup_key === 'powermove_aero_monthly' ? 'powermove_aerolite_monthly' : 'powermove_aero_monthly';
          return `<div class="card"><p><strong>${escape(state.products.get(price.product)?.name ?? price.id)}</strong> · ${escape(sub.status)}${sub.cancel_at_period_end ? ' · cancels at period end' : ''}</p>
            <form method="post" action="/portal/${portal.id}/action?sub=${sub.id}&do=${sub.cancel_at_period_end ? 'resume' : 'cancel'}"><button class="secondary">${sub.cancel_at_period_end ? 'Resume' : 'Cancel plan'}</button></form>
            <form method="post" action="/portal/${portal.id}/action?sub=${sub.id}&do=switch&to=${other}"><button class="secondary">Switch plan</button></form></div>`;
        }).join('');
        return html('Billing', `<h1>Billing</h1>${rows || '<p>No active plan.</p>'}<a class="button" href="${escape(portal.return_url)}">Return to Powermove</a>`);
      }
      if ((match = path.match(/^\/portal\/(bps_\w+)\/action$/)) && method === 'POST') {
        const portal = state.sessions.get(match[1]!);
        const sub = state.subscriptions.get(url.searchParams.get('sub') ?? '');
        if (!portal || !sub || sub.customer !== portal.customer) return error(404, 'no such subscription');
        const action = url.searchParams.get('do');
        if (action === 'cancel' || action === 'resume') await setCancelAtPeriodEnd(sub.id, action === 'cancel');
        else if (action === 'switch') await switchPlan(sub.id, url.searchParams.get('to') ?? '');
        return Response.redirect(`${base}/portal/${portal.id}`, 303);
      }
      // Development controls.
      if ((match = path.match(/^\/_fake\/subscriptions\/(sub_\w+)\/(renew|fail-renewal|end|cancel-at-period-end)$/)) && method === 'POST') {
        const [, subId, action] = match;
        try {
          if (action === 'renew') await renew(subId!, true);
          else if (action === 'fail-renewal') await failRenewal(subId!);
          else if (action === 'end') await end(subId!);
          else await setCancelAtPeriodEnd(subId!, true);
        } catch (e) { return error(404, (e as Error).message); }
        return Response.json(state.subscriptions.get(subId!));
      }
      if (path === '/_fake/state' && method === 'GET') {
        return Response.json({ customers: [...state.customers.values()], subscriptions: [...state.subscriptions.values()], deliveries });
      }

      // The REST API.
      if (!path.startsWith('/v1/')) return error(404, 'not found');
      if (!request.headers.get('authorization')?.startsWith('Bearer sk_test_')) return error(401, 'invalid api key');
      calls.push(`${method} ${path}`);
      if (next?.pattern.test(`${method} ${path}`)) { const { act } = next; next = null; await act(); }
      if (failing?.test(`${method} ${path}`)) return Response.json({ error: { type: 'api_error', message: 'fake outage' } }, { status: 500 });
      if (path === '/v1/customers' && method === 'POST') {
        const customer = { id: id('cus'), object: 'customer', email: form.email ?? null, name: form.name ?? null, metadata: form.metadata ?? {}, created: now(), livemode: false };
        state.customers.set(customer.id, customer);
        return Response.json(customer);
      }
      if ((match = path.match(/^\/v1\/customers\/(cus_\w+)$/)) && method === 'POST') {
        const customer = state.customers.get(match[1]!);
        if (!customer) return error(404, 'no such customer');
        return Response.json(Object.assign(customer, form, { metadata: { ...customer.metadata, ...form.metadata } }));
      }
      if ((match = path.match(/^\/v1\/customers\/(cus_\w+)\/payment_methods$/)) && method === 'GET') {
        return Response.json(list([...state.paymentMethods.values()].filter(card => card.customer === match![1]), path));
      }
      if ((match = path.match(/^\/v1\/payment_methods\/(pm_\w+)\/detach$/)) && method === 'POST') {
        const card = state.paymentMethods.get(match[1]!);
        if (!card?.customer) return error(400, 'not attached to a customer');
        return Response.json(Object.assign(card, { customer: null }));
      }
      if ((match = path.match(/^\/v1\/customers\/(cus_\w+)$/)) && method === 'GET') {
        const customer = state.customers.get(match[1]!);
        return customer ? Response.json(customer) : error(404, 'no such customer');
      }
      if (path === '/v1/products' && method === 'POST') return Response.json(createProduct(form.name, form.metadata));
      if (path === '/v1/products' && method === 'GET') return Response.json(list([...state.products.values()], path));
      if (path === '/v1/prices' && method === 'POST') {
        if (form.lookup_key && priceByLookup(form.lookup_key)) return error(400, 'lookup_key in use');
        return Response.json(createPrice(form));
      }
      if (path === '/v1/prices' && method === 'GET') {
        const keys = url.searchParams.getAll('lookup_keys[]').concat(url.searchParams.getAll('lookup_keys[0]'), url.searchParams.getAll('lookup_keys[1]'));
        const data = [...state.prices.values()].filter(price => price.active && (keys.length === 0 || keys.includes(price.lookup_key)));
        return Response.json(list(data, path));
      }
      if (path === '/v1/subscriptions' && method === 'GET') {
        const customer = url.searchParams.get('customer'), price = url.searchParams.get('price'), status = url.searchParams.get('status') ?? 'active';
        const data = [...state.subscriptions.values()].filter(sub => (!customer || sub.customer === customer) && (!price || sub.items.data.some((item: Obj) => item.price.id === price)) && (status === 'all' || sub.status === status));
        return Response.json(list(data, path));
      }
      if ((match = path.match(/^\/v1\/subscriptions\/(sub_\w+)$/)) && method === 'DELETE') {
        const sub = state.subscriptions.get(match[1]!);
        if (!sub) return error(404, 'no such subscription');
        // Stripe refuses to cancel an ended subscription.
        if (sub.status === 'canceled') return error(400, 'subscription already canceled');
        Object.assign(sub, { status: 'canceled', canceled_at: now(), ended_at: now(), cancellation_details: { comment: form.cancellation_details?.comment ?? url.searchParams.get('cancellation_details[comment]') } });
        inBackground(emit('customer.subscription.deleted', sub));
        return Response.json(sub);
      }
      if ((match = path.match(/^\/v1\/subscriptions\/(sub_\w+)$/)) && method === 'POST') {
        const sub = state.subscriptions.get(match[1]!);
        if (!sub) return error(404, 'no such subscription');
        if (form.items) {
          if (sub.status !== 'active' || form.billing_cycle_anchor?.type !== 'now' || form.proration_behavior !== 'always_invoice' || form.payment_behavior !== 'pending_if_incomplete' || !state.prices.has(form.items[0].price)) return error(400, 'the fake changes a plan only this way');
          if (form.proration_date) return error(400, NO_DATE);
          if (form.cancel_at_period_end !== undefined && scheduled(sub)) return error(400, MANAGED);
          return Response.json(changeNow(sub, form));
        }
        if (form.cancel_at_period_end !== undefined) {
          if (scheduled(sub)) return error(400, MANAGED);
          inBackground(setCancelAtPeriodEnd(sub.id, form.cancel_at_period_end === 'true'));
        }
        return Response.json(sub);
      }
      if (path === '/v1/subscription_schedules' && method === 'POST') {
        const sub = state.subscriptions.get(form.from_subscription), item = sub?.items.data[0];
        if (!sub || scheduled(sub)) return error(400, 'no such subscription, or it has a schedule');
        const schedule = { id: id('sub_sched'), object: 'subscription_schedule', subscription: sub.id, status: 'active', end_behavior: 'release', phases: [{ start_date: item.current_period_start, end_date: item.current_period_end, items: [{ price: item.price.id, quantity: 1 }], discounts: [] }] as Obj[] };
        state.schedules.set(schedule.id, schedule); sub.schedule = schedule.id;
        inBackground(emit('customer.subscription.updated', sub));
        return Response.json(schedule);
      }
      if ((match = path.match(/^\/v1\/subscription_schedules\/(sub_sched_\w+)(\/release)?$/)) && method === 'POST') {
        const schedule = state.schedules.get(match[1]!), sub = schedule && state.subscriptions.get(schedule.subscription);
        if (!schedule || !sub || schedule.status !== 'active') return error(400, 'no such schedule, or it is over');
        if (match[2]) { schedule.status = 'released'; sub.schedule = null; inBackground(emit('customer.subscription.updated', sub)); return Response.json(schedule); }
        if (Number(form.phases[0].start_date) !== schedule.phases[0].start_date || Number(form.phases[0].end_date) !== schedule.phases[0].end_date) return error(400, 'the current phase must be sent as it is');
        return Response.json(Object.assign(schedule, { phases: form.phases, end_behavior: form.end_behavior }));
      }
      if (path === '/v1/invoices/create_preview' && method === 'POST') {
        const sub = state.subscriptions.get(form.subscription), details = form.subscription_details;
        if (!sub || details?.billing_cycle_anchor?.type !== 'now' || details.proration_behavior !== 'always_invoice') return error(400, 'the fake previews only a plan changed now');
        if (details.proration_date) return error(400, NO_DATE);
        const invoice = changing(sub, details.items[0].price, now());
        state.invoices.delete(invoice.id);
        return Response.json({ ...invoice, id: undefined });
      }
      if (path === '/v1/invoices' && method === 'POST') {
        if (!state.customers.has(form.customer)) return error(400, 'no such customer');
        const invoice = { id: id('in'), object: 'invoice', customer: form.customer, billing_reason: 'manual', status: 'draft', auto_advance: form.auto_advance === 'true', currency: 'usd', amount_due: 0, amount_paid: 0, created: now(), livemode: false, metadata: form.metadata ?? {}, automatic_tax: { enabled: form.automatic_tax?.enabled === 'true' }, parent: null, lines: { object: 'list', has_more: false, data: [] }, hosted_invoice_url: null };
        state.invoices.set(invoice.id, invoice);
        return Response.json(invoice);
      }
      if (path === '/v1/invoiceitems' && method === 'POST') {
        const invoice = state.invoices.get(form.invoice), price = state.prices.get(form.pricing?.price), quantity = Number(form.quantity ?? 1);
        if (invoice?.status !== 'draft' || !price) return error(400, 'no such draft invoice or price');
        invoice.lines.data.push({ id: id('il'), object: 'line_item', amount: price.unit_amount * quantity, quantity, currency: 'usd', pricing: { type: 'price_details', price_details: { price: price.id, product: price.product } }, parent: { type: 'invoice_item_details' } });
        return Response.json({ id: id('ii'), object: 'invoiceitem', invoice: invoice.id });
      }
      if ((match = path.match(/^\/v1\/invoices\/(in_\w+)\/(finalize|pay|void)$/)) && method === 'POST') {
        const invoice = state.invoices.get(match[1]!);
        if (!invoice) return error(404, 'no such invoice');
        if (match[2] === 'finalize') {
          if (invoice.status !== 'draft') return error(400, 'This invoice is already finalized', 'invoice_not_editable');
          totalled(invoice); Object.assign(invoice, { status: 'open', hosted_invoice_url: `${base}/invoice/${invoice.id}` });
          return Response.json(invoice);
        }
        if (invoice.status !== 'open' && !(match[2] === 'void' && invoice.status === 'uncollectible')) return error(400, `Invoice is ${invoice.status}`, invoice.status === 'paid' ? 'invoice_already_paid' : 'invoice_not_open');
        if (match[2] === 'void') { inBackground(closeInvoice(invoice.id, 'void')); return Response.json(invoice); }
        const { failed, told } = collect(invoice, form.payment_method);
        inBackground(told);
        return failed ? Response.json({ error: { type: 'card_error', ...failed } }, { status: 402 }) : Response.json(invoice);
      }
      if (path === '/v1/charges' && method === 'GET') return Response.json(list([...state.charges.values()].filter(charge => charge.payment_intent === url.searchParams.get('payment_intent')), path));
      if ((match = path.match(/^\/v1\/disputes\/(dp_\w+)$/)) && method === 'GET') {
        const dispute = disputes.get(match[1]!);
        return dispute ? Response.json(dispute) : error(404, 'no such dispute');
      }
      if ((match = path.match(/^\/v1\/charges\/(ch_\w+)$/)) && method === 'GET') {
        const charge = state.charges.get(match[1]!);
        return charge ? Response.json(charge) : error(404, 'no such charge');
      }
      if ((match = path.match(/^\/v1\/invoices\/(in_\w+)$/)) && method === 'GET') {
        const invoice = state.invoices.get(match[1]!) ?? [...state.events].reverse().map(event => (event as Obj).data?.object).find(object => object?.id === match![1]);
        return invoice ? Response.json(invoice) : error(404, 'no such invoice');
      }
      if (path === '/v1/invoices' && method === 'GET') {
        const subscription = url.searchParams.get('subscription'), status = url.searchParams.get('status'), customer = url.searchParams.get('customer');
        const data = [...state.invoices.values()].filter(invoice => (!subscription || invoice.parent?.subscription_details?.subscription === subscription) && (!status || invoice.status === status) && (!customer || invoice.customer === customer))
          .sort((a, b) => b.created - a.created);
        return Response.json(list(data, path));
      }
      if (path === '/v1/invoice_payments' && method === 'GET') {
        const intent = url.searchParams.get('payment[payment_intent]'), invoiceFilter = url.searchParams.get('invoice');
        const data = [...state.invoices.values()].filter(invoice => invoice.payment_intent && (!intent || invoice.payment_intent === intent) && (!invoiceFilter || invoice.id === invoiceFilter))
          .map(invoice => ({ id: id('inpay'), object: 'invoice_payment', invoice: invoice.id, status: 'paid', is_default: true, payment: { type: 'payment_intent', payment_intent: invoice.payment_intent } }));
        return Response.json(list(data, path));
      }
      if (path === '/v1/disputes' && method === 'GET') return Response.json(list([...disputes.values()].reverse().filter(dispute => dispute.payment_intent === url.searchParams.get('payment_intent')), path));
      if (path === '/v1/refunds' && method === 'GET') return Response.json(list([...state.charges.values()].filter(charge => charge.payment_intent === url.searchParams.get('payment_intent') && charge.amount_refunded).map(charge => ({ id: `re_${charge.id}`, object: 'refund', amount: charge.amount_refunded, status: 'succeeded' })), path));
      if (path === '/v1/refunds' && method === 'POST') {
        const charge = [...state.charges.values()].find(entry => entry.payment_intent === form.payment_intent || entry.id === form.charge);
        if (!charge) return error(400, 'no such payment');
        if (charge.refunded) return error(400, 'already refunded', 'charge_already_refunded');
        if (charge.disputed) return error(400, 'disputed', 'charge_disputed');
        const amount = Number(form.amount ?? charge.amount - charge.amount_refunded);
        inBackground(refundCharge(charge, amount));
        return Response.json({ id: id('re'), object: 'refund', amount, charge: charge.id, payment_intent: charge.payment_intent, status: 'succeeded' });
      }
      if ((match = path.match(/^\/v1\/checkout\/sessions\/(cs_\w+)\/expire$/)) && method === 'POST') {
        const session = state.sessions.get(match[1]!);
        if (!session) return error(404, 'no such session');
        if (session.status !== 'open') return error(400, 'session is not open');
        session.status = 'expired';
        inBackground(emit('checkout.session.expired', session));
        return Response.json(session);
      }
      if (path === '/v1/checkout/sessions' && method === 'GET') {
        const intent = url.searchParams.get('payment_intent'), customer = url.searchParams.get('customer'), status = url.searchParams.get('status');
        const data = [...state.sessions.values()].filter(session => session.object === 'checkout.session' && (!intent || session.payment_intent === intent) && (!customer || session.customer === customer) && (!status || session.status === status));
        return Response.json(list(data, path));
      }
      if ((match = path.match(/^\/v1\/checkout\/sessions\/(cs_\w+)\/line_items$/)) && method === 'GET') {
        const session = state.sessions.get(match[1]!);
        if (!session) return error(404, 'no such session');
        const data = session.line_items.map((item: Obj) => {
          const price = state.prices.get(item.price);
          const quantity = Number(item.quantity ?? 1);
          return { id: id('li'), object: 'item', price, quantity, amount_total: (price?.unit_amount ?? 0) * quantity, currency: 'usd', description: state.products.get(price?.product)?.name ?? null };
        });
        return Response.json(list(data, path));
      }
      if ((match = path.match(/^\/v1\/checkout\/sessions\/(cs_\w+)$/)) && method === 'GET') {
        const session = state.sessions.get(match[1]!);
        return session ? Response.json(session) : error(404, 'no such session');
      }
      if ((match = path.match(/^\/v1\/subscriptions\/(sub_\w+)$/)) && method === 'GET') {
        const sub = state.subscriptions.get(match[1]!);
        return sub ? Response.json(sub) : error(404, 'no such subscription');
      }
      if (path === '/v1/checkout/sessions' && method === 'POST') {
        if (!state.customers.has(form.customer)) return error(400, 'no such customer');
        if (!form.line_items?.[0]?.price || !state.prices.has(form.line_items[0].price)) return error(400, 'no such price');
        const sessionId = id('cs');
        const session = {
          id: sessionId, object: 'checkout.session', mode: form.mode, customer: form.customer, client_reference_id: form.client_reference_id ?? null,
          metadata: form.metadata ?? {}, subscription_data: form.subscription_data, line_items: form.line_items, success_url: form.success_url, cancel_url: form.cancel_url,
          automatic_tax: { enabled: form.automatic_tax?.enabled === 'true' }, billing_address_collection: form.billing_address_collection ?? null,
          tax_id_collection: { enabled: form.tax_id_collection?.enabled === 'true' }, status: 'open', payment_status: 'unpaid', subscription: null, payment_intent: null, amount_total: null,
          payment_intent_data: form.payment_intent_data, allow_promotion_codes: form.allow_promotion_codes === 'true',
          url: `${base}/checkout/${sessionId}`, created: now(), expires_at: now() + 86_400, livemode: false,
        };
        state.sessions.set(sessionId, session);
        return Response.json(session);
      }
      if (path === '/v1/billing_portal/sessions' && method === 'POST') {
        if (!state.customers.has(form.customer)) return error(400, 'no such customer');
        const portal = { id: id('bps'), object: 'billing_portal.session', customer: form.customer, return_url: form.return_url, url: '', created: now(), livemode: false };
        portal.url = `${base}/portal/${portal.id}`;
        state.sessions.set(portal.id, portal);
        return Response.json(portal);
      }
      // What stripe:setup makes in staging's sandbox.
      if ((match = path.match(/^\/v1\/(webhook_endpoints|billing_portal\/configurations)(?:\/(\w+))?$/))) {
        const [, kind, which] = match, all = setup[kind as 'webhook_endpoints' | 'billing_portal/configurations'];
        if (method === 'GET' && !which) return Response.json(list(all, path));
        if (method === 'POST' && !which) {
          const made = { id: id(kind === 'webhook_endpoints' ? 'we' : 'bpc'), ...form };
          all.push(made);
          return Response.json(kind === 'webhook_endpoints' ? { ...made, secret: `whsec_${made.id}` } : made);
        }
        const at = all.findIndex((one) => one.id === which);
        if (at < 0) return error(404, 'no such one');
        if (method === 'DELETE') return Response.json({ ...all.splice(at, 1)[0], deleted: true });
        return Response.json(Object.assign(all[at]!, form));
      }
      if (path === '/v1/account') return Response.json({ id: 'acct_fake', object: 'account' });
      if (path === '/v1/tax/settings') {
        if (method === 'POST') setup.tax = { ...form, status: 'active' };
        return Response.json(setup.tax);
      }
      return error(404, `the fake has no ${method} ${path}`);
    },
  });
  base = `http://localhost:${server.port}`;

  return {
    url: base, deliveries, calls, failRequests: (pattern) => { failing = pattern; }, before: (pattern, act) => { next = { pattern, act }; }, state,
    pay: action(pay), renew: action(renew), failRenewal: action(failRenewal), setCancelAtPeriodEnd: action(setCancelAtPeriodEnd), switchPlan: action(switchPlan), end: action(end), refund: action(refund), dispute: action(dispute),
    payInvoice: action(payInvoice), expireUpdate: action(expireUpdate), closeDispute: action(closeDispute), setCard: (customer, does) => { cardDoes.set(customer, does); },
    setQuantity: (sessionId, quantity) => {
      const item = state.sessions.get(sessionId)?.line_items?.[0];
      const range = item?.adjustable_quantity;
      if (!item || range?.enabled !== 'true' || quantity < Number(range.minimum ?? 1) || quantity > Number(range.maximum ?? 99)) throw new Error('quantity not adjustable to that');
      item.quantity = String(quantity);
    },
    refundPayment: action(async (sessionId, amount) => refundCharge(paymentOf(sessionId), amount)), disputePayment: action(async (sessionId) => disputeCharge(paymentOf(sessionId))),
    voidInvoice: action((invoiceId) => closeInvoice(invoiceId, 'void')), markUncollectible: action((invoiceId) => closeInvoice(invoiceId, 'uncollectible')), emit: action(emit),
    redeliver: action(async (eventId) => { const event = state.events.find(entry => entry.id === eventId); if (!event) throw new Error('no such event'); return send(event); }),
    settled, stop: async () => { await settled(); await server.stop(true); },
  };
}

if (import.meta.main) {
  const arg = (name: string) => { const i = process.argv.indexOf(name); return i > 0 ? process.argv[i + 1] : undefined; };
  const fake = startFakeStripe({ port: Number(arg('--port') ?? 12111), webhookUrl: arg('--webhook') ?? 'http://localhost:8787/v2/stripe/webhook', seedPrices: process.argv.includes('--seed-prices') });
  console.log(`Fake Stripe on ${fake.url} (webhooks to ${arg('--webhook') ?? 'http://localhost:8787/v2/stripe/webhook'})`);
  console.log(`STRIPE_API_BASE=${fake.url}`);
}
