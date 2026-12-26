import type Stripe from 'stripe';
import { and, asc, eq, inArray, isNull, sql } from 'drizzle-orm';
import type { Data, Db } from '../db/client';
import { user } from '../db/auth-schema';
import { billingReversals, checkoutSessions, extraUsageOffers, storagePayments, stripeCustomers, stripeEvents, subscriptions, workspaces } from '../db/schema';
import { currentSubscription, everPaused, grantExtra, grantedFor, lockBalance, packKey, paidSince, pauseExtra, recordGrant, restoreInvoice, reverseInvoice } from './ledger';
import { isOwed, owe, payBack } from './owed';
import { recordPaid, recordUnpaid, takeBack } from './storage';
import { isForSale, planForPrice, type Plan } from './plans';
import { idOf, invoiceSubscriptionId, liveSubscriptions, stripeClient, subscriptionPeriod } from './stripe';
import { storageLimit } from './workspace-plan';
import type { Emit } from '../telemetry';
import { putBack } from '../lapse';
import { changed } from '../live';

/* Trust: a workspace owns a Stripe customer only through the `stripe_customers` row the Worker wrote when it created
   that customer. client_reference_id, metadata and lookup keys are never trusted for ownership or plans. A plan is
   only ever the exact configured price id. Records that disagree (a subscription of another customer, an invoice
   of another subscription) are ignored. */
export const HANDLED = new Set([
  'checkout.session.completed', 'checkout.session.expired', 'checkout.session.async_payment_succeeded',
  'customer.subscription.created', 'customer.subscription.updated', 'customer.subscription.deleted',
  'invoice.paid', 'invoice.payment_failed', 'invoice.payment_action_required', 'invoice.voided', 'invoice.marked_uncollectible',
  'charge.refunded', 'charge.dispute.created', 'charge.dispute.closed',
]);
const LIVE = ['active', 'trialing', 'past_due', 'unpaid', 'paused'];

/** The DB changes one event makes, worked out before the transaction (Stripe reads happen here, never inside it).
    It returns the workspace it touched, or what Stripe is to undo (owed.ts). */
type Apply = (tx: Db) => Promise<string | { undo: string } | null | void>;

/** Analytics events an event's changes produce, sent only once its transaction has committed. */
type Pending = Array<{ event: string; who: string; properties: Record<string, unknown> }>;

/** Processes a verified event once. Returns false for a replay of an event already processed. `asked`: it is no event, but what
    Stripe answered (`askStripe`), and may be heard again. */
export async function processEvent(data: Data, env: CloudflareBindings, event: Stripe.Event, emit?: Emit, asked = false): Promise<boolean> {
  const pending: Pending = [];
  const apply = HANDLED.has(event.type) ? await prepare(env, data.db, event, pending) : null;
  const result = await data.tx(async (tx) => {
    const fresh = asked || (await tx.insert(stripeEvents).values({ id: event.id, type: event.type }).onConflictDoNothing().returning({ id: stripeEvents.id })).length > 0;
    if (!fresh) return { processed: false, workspaceId: null, owed: [] };
    const done = apply ? await apply(tx) : null;
    if (done && typeof done === 'object') { await owe(tx, done.undo); return { processed: true, workspaceId: null, owed: [done.undo] }; }
    return { processed: true, workspaceId: done ?? null, owed: done ? await undoSeconds(tx, env, done) : [] };
  });
  if (result.processed) for (const item of pending) emit?.(item.event, item.who, item.properties);
  if (result.workspaceId) changed({ workspace: result.workspaceId });
  await payBack(data, env, result.owed);
  if (result.workspaceId && event.type === 'customer.subscription.updated') await payRenewal(data.db, env, event);
  // What Stripe is asked is heard piece by piece, and is only true once all of it is: the run that asks looks then.
  if (result.workspaceId && !asked) await putBack(data, env, result.workspaceId);
  return result.processed;
}

/** Pays for a plan's next period now. Stripe leaves a renewal's invoice a draft for about an hour, in which the new period has
    begun and has no credits. What goes wrong here Stripe does by itself after that hour. */
async function payRenewal(db: Db, env: CloudflareBindings, event: Stripe.CustomerSubscriptionUpdatedEvent): Promise<void> {
  const sub = event.data.object, id = idOf(sub.latest_invoice);
  if (!id || !event.data.previous_attributes?.latest_invoice) return;
  try {
    const stripe = stripeClient(env), invoice = await stripe.invoices.retrieve(id);
    if (invoice.status !== 'draft' || invoice.billing_reason !== 'subscription_cycle' || !planLine(env, invoice, sub.id)) return;
    if ((await ownerOf(db, idOf(sub.customer)))?.gone ?? true) return;
    if (await isOwed(db, sub.id)) return;
    await stripe.invoices.finalizeInvoice(id, {}, { idempotencyKey: `renewal-finalize:${id}` });
    await stripe.invoices.pay(id, {}, { idempotencyKey: `renewal-pay:${id}` });
  } catch (error) { console.error('billing: renewal not paid yet', (error as { code?: string })?.code ?? (error as Error)?.name); }
}

/** What Stripe has of a workspace now, heard as if its webhooks had just come: any of them can be lost for good. Returns why
    Stripe calls more paid for than our records still do, or null. Throws when it doesn't answer. */
export async function askStripe(data: Data, env: CloudflareBindings, workspaceId: string): Promise<string | null> {
  const { db } = data, now = Math.floor(Date.now() / 1000), [row] = await db.select({ customer: stripeCustomers.stripeCustomerId }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
  if (!row) return null;
  const stripe = stripeClient(env), hear = (type: string, object: object) => processEvent(data, env, { id: 'asked', type, created: now, data: { object } } as Stripe.Event, undefined, true);
  /** An invoice that was paid, and what became of the money. */
  const money = async (invoice: Stripe.Invoice) => {
    await hear('invoice.paid', invoice);
    for (const { payment } of (await stripe.invoicePayments.list({ invoice: invoice.id!, status: 'paid', limit: 100 })).data) {
      const payment_intent = idOf(payment?.payment_intent);
      if (!payment_intent) continue;
      for (const charge of (await stripe.charges.list({ payment_intent, limit: 100 })).data) if (charge.amount_refunded) await hear('charge.refunded', charge);
      // The latest decides.
      for (const dispute of (await stripe.disputes.list({ payment_intent, limit: 100 })).data.reverse()) await hear('charge.dispute.closed', dispute);
    }
  };
  const subs = await liveSubscriptions(stripe, row.customer), storage = await db.select({ id: storagePayments.invoiceId, state: storagePayments.state, dispute: storagePayments.dispute }).from(storagePayments).where(eq(storagePayments.workspaceId, workspaceId));
  for (const sub of subs) await hear('customer.subscription.updated', sub);
  const known = new Set(storage.filter(({ state }) => state === 'paid').map(({ id }) => id));
  for (const invoice of await stripe.invoices.list({ customer: row.customer, status: 'paid', created: { gte: now - 60 * 86_400 }, limit: 100 }).autoPagingToArray({ limit: 1000 }))
    if (invoice.metadata?.storage_payment ? !known.has(invoice.id!) : invoice.lines.data.some(({ period }) => period.end > now)) await money(invoice);
  for (const { id, dispute } of storage) if (dispute === 'open') await money(await stripe.invoices.retrieve(id!));

  const limit = await storageLimit(db, workspaceId);
  for (const sub of subs) {
    const plan = sub.items.data.map(({ price }) => planForPrice(env, price)).find((one) => one !== null), latest = idOf(sub.latest_invoice);
    if (!plan || plan.includes.storageBytes <= limit || sub.status !== 'active' && sub.status !== 'trialing') continue;
    // Active is paid for, unless that money went back.
    const [back] = latest === null ? [] : await db.select({ id: billingReversals.invoiceId }).from(billingReversals).where(eq(billingReversals.invoiceId, latest)).limit(1);
    if (!back) return `${sub.id} is ${plan.name}, and ${sub.status}`;
  }
  return null;
}

/** The workspace a Stripe customer pays for, and its cardholder if it has one, by the Worker's own mapping only. */
interface Owner { workspaceId: string; userId: string | null; /** The workspace is deleted: it has no plan. */ gone: boolean }
async function ownerOf(db: Db, customerId: string | null): Promise<Owner | null> {
  if (!customerId) return null;
  const [row] = await db.select({ workspaceId: stripeCustomers.workspaceId, userId: stripeCustomers.userId, gone: sql<boolean>`${workspaces.deletedAt} is not null` }).from(stripeCustomers)
    .innerJoin(workspaces, eq(workspaces.id, stripeCustomers.workspaceId)).where(eq(stripeCustomers.stripeCustomerId, customerId)).limit(1);
  return row ?? null;
}

/** The line of an invoice that pays for a plan, for this subscription: by its exact price id, nothing else. */
function planLine(env: CloudflareBindings, invoice: Stripe.Invoice, subscriptionId: string | null): { plan: Plan; line: Stripe.InvoiceLineItem } | null {
  let paid: { plan: Plan; line: Stripe.InvoiceLineItem } | null = null;
  for (const line of invoice.lines?.data ?? []) {
    const price = (line as any).pricing?.price_details?.price ?? (line as any).price?.id;
    const lineSub = (line as any).parent?.subscription_item_details?.subscription ?? (line as any).subscription;
    const plan = typeof price === 'string' && lineSub === subscriptionId ? planForPrice(env, price) : null;
    // Leaving a plan partway credits what is left of it, on a line below zero, or of nothing in its last minutes: that pays
    // for nothing. The period paid for is the one that ends last.
    if (plan && !(line.amount < 0) && !(paid && paid.line.period.end >= line.period.end)) paid = { plan, line };
  }
  return paid;
}

/** A $0 invoice zeroed by one of our own comp coupons (COMP_COUPONS: coupon ids, comma-separated). Only we can
    create those coupons, so such an invoice grants like a paid one; any other $0 invoice still grants nothing. */
async function comped(env: CloudflareBindings, invoiceId: string): Promise<boolean> {
  const allowed = (env.COMP_COUPONS ?? '').split(',').map(id => id.trim()).filter(Boolean);
  if (!allowed.length) return false;
  const full = await stripeClient(env).invoices.retrieve(invoiceId, { expand: ['discounts'] });
  return (full.discounts ?? []).some((discount) => {
    const coupon = (discount as any)?.source?.coupon ?? (discount as any)?.coupon;
    const id = typeof coupon === 'string' ? coupon : coupon?.id;
    return typeof id === 'string' && allowed.includes(id);
  });
}

/** The invoice a charge paid, through Stripe's invoice payments. */
async function invoiceOfCharge(env: CloudflareBindings, charge: Stripe.Charge): Promise<string | null> {
  const intent = idOf(charge.payment_intent as string | { id: string } | null);
  if (!intent) return null;
  const payments = await stripeClient(env).invoicePayments.list({ payment: { type: 'payment_intent', payment_intent: intent }, limit: 1 });
  return idOf(payments.data[0]?.invoice as string | { id: string } | undefined);
}

async function prepare(env: CloudflareBindings, db: Db, event: Stripe.Event, pending: Pending): Promise<Apply | null> {
  const at = new Date(event.created * 1000);
  switch (event.type) {
    case 'checkout.session.completed':
    case 'checkout.session.async_payment_succeeded':
    case 'checkout.session.expired': {
      const session = event.data.object;
      const customerId = idOf(session.customer), subscriptionId = idOf(session.subscription);
      const clear = async (tx: Db) => { await tx.delete(checkoutSessions).where(eq(checkoutSessions.sessionId, session.id)); };
      if (session.mode === 'payment') return event.type === 'checkout.session.expired' ? null : preparePack(env, db, session, event, pending);
      if (event.type !== 'checkout.session.completed' || session.mode !== 'subscription' || !customerId || !subscriptionId) return clear;
      // Read the subscription now: Checkout's events can arrive in any order, and this one is enough to go active.
      const sub = await stripeClient(env).subscriptions.retrieve(subscriptionId);
      if (idOf(sub.customer) !== customerId) return clear;
      return async (tx) => { await clear(tx); return (await upsertSubscription(tx, env, sub, at, pending))?.workspaceId; };
    }
    case 'customer.subscription.created':
    case 'customer.subscription.updated':
    case 'customer.subscription.deleted': {
      const sub = event.data.object;
      return async (tx) => (await upsertSubscription(tx, env, sub, at, pending))?.workspaceId;
    }
    case 'invoice.paid': {
      const invoice = event.data.object;
      const subscriptionId = invoiceSubscriptionId(invoice);
      const reason = invoice.billing_reason;
      if (!subscriptionId && invoice.id && invoice.metadata?.storage_payment) return storagePaid(env, db, invoice);
      if (!subscriptionId || !invoice.id || (reason !== 'subscription_create' && reason !== 'subscription_cycle' && reason !== 'subscription_update')) return null;
      const sub = await stripeClient(env).subscriptions.retrieve(subscriptionId);
      if (idOf(sub.customer) !== idOf(invoice.customer)) return null;
      const customerId = idOf(sub.customer), charging = LIVE.includes(sub.status) && sub.items.data.some(item => planForPrice(env, item.price));
      // Nobody has the plan it pays for.
      const buyer = charging ? await ownerOf(db, customerId) : null;
      if (charging && (buyer?.gone ?? true)) return buyer || await ofClosedAccount(env, db, customerId) ? async () => ({ undo: sub.id }) : null;
      const free = invoice.status === 'paid' && invoice.amount_paid === 0 && await comped(env, invoice.id);
      return async (tx) => {
        const owner = await upsertSubscription(tx, env, sub, at, pending);
        // Its account closed just now: not recorded, so that Stripe sends it again and it is undone then.
        if (charging && (owner?.gone ?? !await ownerOf(tx, customerId))) throw new Error('the account of a paid invoice is gone');
        if (!owner) return null;
        // Paid for one that is undone, or was.
        if (await isOwed(tx, sub.id)) return { undo: sub.id };
        const { workspaceId, userId } = owner;
        // A grant only for a paid invoice that took money (or one our comp coupon zeroed), from its line for the
        // exact price of a plan, on this subscription; the credits and the period come from that line, never from the
        // subscription's plan now.
        const paid = planLine(env, invoice, sub.id);
        if (invoice.status !== 'paid' || !(invoice.amount_paid > 0 || free) || !paid || (sub.status !== 'active' && sub.status !== 'trialing')) return workspaceId;
        if ((await seconds(tx, env, workspaceId)).includes(sub.id)) return workspaceId;
        const { plan, line } = paid;
        const period = { start: new Date(line.period.start * 1000), end: new Date(line.period.end * 1000) };
        // Nothing rolls over: a period is granted the plan's credits once (an upgrade line tops it up to them).
        // One that adds none is recorded too: it says the period is paid. A plan not on sale yet has no credits yet.
        const credits = isForSale(env, plan.id) ? Math.max(0, plan.credits - await grantedFor(tx, workspaceId, period.start)) : 0;
        await recordGrant(tx, { workspaceId, userId, key: `invoice:${invoice.id}`, invoiceId: invoice.id, credits, subscriptionId: sub.id, period });
        return workspaceId;
      };
    }
    // Of a plan, `invoice.payment_failed` comes with it.
    case 'invoice.payment_action_required': {
      const invoice = event.data.object;
      return invoiceSubscriptionId(invoice) ? null : async (tx) => { await recordUnpaid(tx, invoice.id!, 'bank'); };
    }
    case 'invoice.payment_failed': {
      const invoice = event.data.object;
      const subscriptionId = invoiceSubscriptionId(invoice), customerId = idOf(invoice.customer);
      if (!subscriptionId && invoice.id) return async (tx) => { await recordUnpaid(tx, invoice.id!, 'card'); };
      if (!subscriptionId || !invoice.id || !customerId) return null;
      const invoiceId = invoice.id;
      const failedFrom = Math.min(...(invoice.lines?.data ?? []).map(line => line.period?.start ?? Infinity));
      // Stripe doesn't order events: a failure can arrive after the retry that paid it, or after the next period's
      // payment, and a handler can stall. So, under the workspace's lock: Stripe is read now (a payment stored before
      // the lock is seen), a period already paid (this invoice's, or a newer one) is never made past due by a
      // failure, and the subscription is stored as of this event, never over a newer one (paid wins a tie).
      return async (tx) => {
        const owner = await ownerOf(tx, customerId);
        if (!owner) return null;
        await lockBalance(tx, owner.workspaceId);
        const stripe = stripeClient(env);
        const [fresh, sub] = await Promise.all([stripe.invoices.retrieve(invoiceId), stripe.subscriptions.retrieve(subscriptionId)]);
        if (idOf(sub.customer) !== customerId) return null;
        const failing = fresh.status !== 'paid';
        if (failing && Number.isFinite(failedFrom) && await paidSince(tx, owner.workspaceId, new Date(failedFrom * 1000))) return owner.workspaceId;
        const stored = await upsertSubscription(tx, env, sub, at, pending);
        if (stored && failing) pending.push({ event: 'payment_failed', who: stored.userId ?? stored.workspaceId, properties: { subscription_id: subscriptionId, amount_due_cents: invoice.amount_due ?? null } });
        return stored?.workspaceId;
      };
    }
    case 'invoice.voided':
    case 'invoice.marked_uncollectible': {
      const invoice = event.data.object;
      // A move to another plan that was never paid: nothing had changed, and the plan it was on is still paid.
      if (!invoice.id || invoice.billing_reason === 'subscription_update' && !(invoice.amount_paid > 0)) return null;
      return async (tx) => await recordUnpaid(tx, invoice.id!, 'void') ? null : reverse(tx, env, invoice, event, pending);
    }
    case 'charge.refunded':
    case 'charge.dispute.created':
    case 'charge.dispute.closed': {
      let charge: Stripe.Charge;
      if (event.type === 'charge.refunded') charge = event.data.object;
      else {
        const chargeId = idOf(event.data.object.charge as string | { id: string });
        if (!chargeId) return null;
        charge = await stripeClient(env).charges.retrieve(chargeId);
      }
      const found = await invoiceOfCharge(env, charge);
      if (found) {
        const invoice = await stripeClient(env).invoices.retrieve(found);
        if (idOf(invoice.customer) !== idOf(charge.customer)) return null;
        // As it stands now: word of its end can come before word of its start.
        const status = event.type === 'charge.refunded' ? null : (await stripeClient(env).disputes.retrieve(event.data.object.id)).status;
        const dispute = status && (status === 'lost' ? 'lost' : ['won', 'warning_closed', 'prevented'].includes(status) ? 'won' : 'open');
        return async (tx) => {
          if (await takeBack(tx, found, dispute ? { dispute } : { refundedCents: charge.amount_refunded })) return null;
          // The bank left us the payment: the period is paid after all.
          if (dispute === 'won') return charge.amount_refunded ? null : unreverse(tx, invoice);
          return reverse(tx, env, invoice, event, pending);
        };
      }
      // One of extra usage that ends stays with whoever looks into it.
      if (event.type === 'charge.dispute.closed') return null;
      // No invoice: a one-time payment. Only one of an extra usage Checkout the Worker recorded (its session's offer)
      // counts: any refund (partial or full) or dispute of it pauses the workspace's extra usage until a teammate
      // resolves it; nothing is taken back automatically. Any other payment is none of extra usage's business.
      const intent = idOf(charge.payment_intent as string | { id: string } | null);
      if (!intent) return null;
      const sessions = await stripeClient(env).checkout.sessions.list({ payment_intent: intent, limit: 1 });
      const sessionId = sessions.data[0]?.id;
      if (!sessionId) return null;
      return async (tx) => pauseFor(tx, intent, sessionId, idOf(charge.customer as string | { id: string } | null), event, pending);
    }
    default:
      return null;
  }
}

/** A payment for storage past the plan. One whose workspace went before we heard of it is given back. */
async function storagePaid(env: CloudflareBindings, db: Db, invoice: Stripe.Invoice): Promise<Apply> {
  const customerId = idOf(invoice.customer), closed = !await ownerOf(db, customerId) && await ofClosedAccount(env, db, customerId);
  return async (tx) => {
    const owner = await ownerOf(tx, customerId), was = await recordPaid(tx, invoice);
    if (owner?.gone ?? closed) return was === 'known' ? null : { undo: invoice.id! };
    if (!was) throw new Error('a payment for storage we did not ask for');
    return owner?.workspaceId;
  };
}

async function unreverse(tx: Db, invoice: Stripe.Invoice) {
  const owner = await ownerOf(tx, idOf(invoice.customer));
  if (!owner) return null;
  await lockBalance(tx, owner.workspaceId);
  await restoreInvoice(tx, invoice.id!);
  return owner.workspaceId;
}

async function reverse(tx: Db, env: CloudflareBindings, invoice: Stripe.Invoice, event: Stripe.Event, pending: Pending) {
  const owner = await ownerOf(tx, idOf(invoice.customer)), invoiceId = invoice.id!;
  if (!owner) return null;
  const { workspaceId, userId } = owner;
  await lockBalance(tx, workspaceId);
  // Its period from the invoice itself: the event that would grant it may come later.
  const subscriptionId = invoiceSubscriptionId(invoice), paidFor = planLine(env, invoice, subscriptionId);
  const beside = subscriptionId !== null && await isOwed(tx, subscriptionId) && (await currentSubscription(tx, workspaceId))?.id !== subscriptionId;
  if (await reverseInvoice(tx, { invoiceId, beside, workspaceId, userId, reason: event.type, eventId: event.id, periodStart: paidFor && new Date(paidFor.line.period.start * 1000) })) pending.push({ event: 'credits_reversed', who: userId ?? workspaceId, properties: { reason: event.type, invoice_id: invoiceId } });
  return null;
}

/** A paid extra usage Checkout: the paid quantity of the price its offer (recorded when the Worker created the
    session) names, at that offer's credits per unit, never the environment's price now; granted once per payment
    intent, whatever refund or dispute came first (those pause extra usage instead). Only a session that took the
    money (payment_status paid) of a customer the Worker created, for that customer's own offer, grants. */
async function preparePack(env: CloudflareBindings, db: Db, session: Stripe.Checkout.Session, event: Stripe.Event, pending: Pending): Promise<Apply | null> {
  const customerId = idOf(session.customer), intent = idOf(session.payment_intent as string | { id: string } | null);
  if (session.payment_status !== 'paid' || !customerId || !intent) return null;
  const buyer = await ownerOf(db, customerId);
  // Paid as its workspace went: nobody has the credits. One paid while it was there was recorded then.
  if (buyer?.gone ?? true) return buyer || await ofClosedAccount(env, db, customerId) ? async () => ({ undo: intent }) : null;
  const items = await stripeClient(env).checkout.sessions.listLineItems(session.id, { limit: 10 });
  return async (tx) => {
    const owner = await ownerOf(tx, customerId);
    if (owner?.gone ?? true) throw new Error('the workspace of a paid pack is gone');
    const { workspaceId, userId } = owner!;
    await lockBalance(tx, workspaceId);
    const [offer] = await tx.select().from(extraUsageOffers).where(and(eq(extraUsageOffers.sessionId, session.id), eq(extraUsageOffers.workspaceId, workspaceId))).limit(1);
    // A paid session with no offer was never one the Worker opened for this account: refuse it loudly (logged, and
    // the event fails, so Stripe retries it and shows the failing webhook) rather than take the money silently.
    if (!offer) { console.error('billing: paid extra usage session without an offer: refusing', session.id); throw new Error('extra usage session without an offer'); }
    const units = items.data.reduce((total, item) => total + (idOf(item.price as { id: string } | null) === offer.priceId ? item.quantity ?? 0 : 0), 0);
    const credits = units * offer.creditsPerUnit;
    if (credits <= 0) return null;
    if (await grantExtra(tx, { workspaceId, userId, key: packKey(intent), credits })) {
      pending.push({ event: 'extra_usage_purchased', who: userId ?? workspaceId, properties: { credits, amount_cents: session.amount_total ?? null } });
      // Its payment was already refunded or disputed (and perhaps resumed before these credits existed): the
      // credits it brings wait for a teammate too.
      if (await everPaused(tx, workspaceId, intent)) await pauseExtra(tx, { eventId: event.id, workspaceId, userId, paymentIntentId: intent, reason: 'fulfilled_after_refund_or_dispute' });
    }
    return null;
  };
}

async function pauseFor(tx: Db, intent: string, sessionId: string, customerId: string | null, event: Stripe.Event, pending: Pending) {
  const owner = await ownerOf(tx, customerId);
  if (!owner) return null;
  const { workspaceId, userId } = owner;
  await lockBalance(tx, workspaceId);
  const [offer] = await tx.select({ id: extraUsageOffers.sessionId }).from(extraUsageOffers).where(and(eq(extraUsageOffers.sessionId, sessionId), eq(extraUsageOffers.workspaceId, workspaceId))).limit(1);
  if (!offer) return null;
  if (await pauseExtra(tx, { eventId: event.id, workspaceId, userId, paymentIntentId: intent, reason: event.type })) {
    pending.push({ event: 'extra_usage_paused', who: userId ?? workspaceId, properties: { reason: event.type, payment_intent: intent } });
  }
  return null;
}

/** One workspace, one subscription; a person may own several workspaces that each have theirs. The ones beside its oldest
    live one (two Checkouts completed). Stripe is asked about that one first: when it ended and we didn't hear of it, the
    next is the plan. */
async function seconds(tx: Db, env: CloudflareBindings, workspaceId: string): Promise<string[]> {
  const live = await tx.select({ id: subscriptions.id }).from(subscriptions).where(and(eq(subscriptions.workspaceId, workspaceId), inArray(subscriptions.status, LIVE)))
    .orderBy(asc(subscriptions.createdAt), asc(subscriptions.currentPeriodStart), asc(subscriptions.id));
  while (live.length > 1 && !LIVE.includes((await stripeClient(env).subscriptions.retrieve(live[0]!.id)).status)) await ended(tx, live.shift()!.id);
  return live.slice(1).map(({ id }) => id);
}
/** Writes them down to be undone; from then on they are nobody's plan. */
async function undoSeconds(tx: Db, env: CloudflareBindings, workspaceId: string): Promise<string[]> {
  const ids = await seconds(tx, env, workspaceId);
  for (const id of ids) { await owe(tx, id); await ended(tx, id); }
  return ids;
}
const ended = (tx: Db, id: string) => tx.update(subscriptions).set({ status: 'canceled', updatedAt: new Date() }).where(eq(subscriptions.id, id));

/** The scheduled run: finds second subscriptions no event has shown, and works off everything still to be undone. */
export async function reconcileAll(data: Data, env: CloudflareBindings): Promise<void> {
  const twice = await data.db.select({ workspaceId: subscriptions.workspaceId }).from(subscriptions).where(inArray(subscriptions.status, LIVE)).groupBy(subscriptions.workspaceId).having(sql`count(*) > 1`);
  for (const { workspaceId } of twice) {
    try { await data.tx(async (tx) => { await lockBalance(tx, workspaceId); await undoSeconds(tx, env, workspaceId); }); } catch (error) { console.error('billing: second subscriptions', (error as Error).name); }
  }
  await payBack(data, env);
}

/** Whether the Worker made this customer for a workspace that is gone (one made before workspaces names its account). One it
    didn't make is none of its business; one whose workspace is still there has lost its row, which someone has to look
    at: Stripe keeps sending what it is told. */
async function ofClosedAccount(env: CloudflareBindings, db: Db, customerId: string | null): Promise<boolean> {
  const customer = customerId ? await stripeClient(env).customers.retrieve(customerId).catch((error) => { if ((error as Stripe.errors.StripeError).statusCode === 404) return null; throw error; }) : null;
  const { workspaceId, userId } = customer && !customer.deleted ? customer.metadata : {};
  if (!workspaceId && !userId) { console.error('billing: a payment of a customer the Worker did not make', customerId); return false; }
  const [there] = workspaceId ? await db.select({ id: workspaces.id }).from(workspaces).where(and(eq(workspaces.id, workspaceId), isNull(workspaces.deletedAt))).limit(1)
    : await db.select({ id: user.id }).from(user).where(eq(user.id, userId!)).limit(1);
  if (there) throw new Error(`the account of ${customerId} has lost its customer`);
  return true;
}

/** Writes Stripe's view of a subscription unless a newer one is already stored. Only a customer the Worker created
    for an account, and only the exact configured prices; anything else is skipped. Returns whose it is. */
async function upsertSubscription(tx: Db, env: CloudflareBindings, sub: Stripe.Subscription, at: Date, pending: Pending): Promise<Owner | null> {
  const customerId = idOf(sub.customer);
  const item = sub.items?.data?.find(entry => planForPrice(env, entry.price));
  const plan = item ? planForPrice(env, item.price) : null;
  const owner = await ownerOf(tx, customerId);
  if (!customerId || !item || !plan || !owner) return null;
  const { workspaceId, userId } = owner;
  // A stored subscription never changes hands.
  const [existing] = await tx.select({ workspaceId: subscriptions.workspaceId, customer: subscriptions.stripeCustomerId, status: subscriptions.status, cancelAtPeriodEnd: subscriptions.cancelAtPeriodEnd, stripeUpdatedAt: subscriptions.stripeUpdatedAt }).from(subscriptions).where(eq(subscriptions.id, sub.id)).limit(1);
  if (existing && (existing.workspaceId !== workspaceId || existing.customer !== customerId)) return null;
  // A period change waits for any request being admitted against the old one (and the other way round).
  await lockBalance(tx, workspaceId);
  if (await isOwed(tx, sub.id)) return owner;
  const period = subscriptionPeriod(sub);
  const values = {
    id: sub.id, workspaceId, userId, stripeCustomerId: customerId, stripePriceId: item.price.id, plan: plan.id, status: sub.status,
    currentPeriodStart: period.start, currentPeriodEnd: period.end, cancelAtPeriodEnd: sub.cancel_at_period_end || sub.cancel_at != null,
    stripeUpdatedAt: at, updatedAt: new Date(),
  };
  // What changed, for analytics (only a change newer than the stored one counts).
  if (!existing || existing.stripeUpdatedAt <= at) {
    const paid = (status: string | undefined) => status === 'active' || status === 'trialing';
    const props = { subscription_id: sub.id, plan: plan.id, status: sub.status };
    if (paid(sub.status) && !paid(existing?.status)) pending.push({ event: 'subscription_started', who: userId ?? workspaceId, properties: { ...props, mrr_cents: plan.priceCents } });
    if (sub.status === 'canceled' && existing && existing.status !== 'canceled') pending.push({ event: 'subscription_canceled', who: userId ?? workspaceId, properties: { ...props, when: 'ended' } });
    else if (values.cancelAtPeriodEnd && existing && !existing.cancelAtPeriodEnd) pending.push({ event: 'subscription_canceled', who: userId ?? workspaceId, properties: { ...props, when: 'at_period_end' } });
  }
  await tx.insert(subscriptions).values(values).onConflictDoUpdate({
    target: subscriptions.id,
    // What it moves down to is known only here, and ends with the period. Nothing else clears it: an event made just
    // before the move can come after it.
    set: { ...values, id: undefined, workspaceId: undefined, userId: undefined, createdAt: undefined, nextPlan: sql`case when ${subscriptions.currentPeriodStart} = excluded.current_period_start then ${subscriptions.nextPlan} end` },
    // Newer wins; on the same Stripe second a paid state is never overwritten by a failed one.
    setWhere: sql`${subscriptions.stripeUpdatedAt} < excluded.stripe_updated_at or (${subscriptions.stripeUpdatedAt} = excluded.stripe_updated_at and not (${subscriptions.status} in ('active', 'trialing') and excluded.status in ('past_due', 'unpaid')))`,
  });
  return owner;
}
