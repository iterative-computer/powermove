import { eq, sql } from 'drizzle-orm';
import type Stripe from 'stripe';
import type { Data, Db } from '../db/client';
import { user } from '../db/auth-schema';
import { billingReversals, checkoutSessions, creditLedger, extraUsageOffers, extraUsagePauses, stripeCustomers, subscriptions } from '../db/schema';
import { holdCard, stillHolds, type Payer } from './cardholder';
import { currentSubscription, extraPaused, lockBalance, periodPaid, publicStatus, spendingPeriod } from './ledger';
import { type Plan, planById, type PlanId } from './plans';
import { PACK, packPrice } from './packs';
import { idOf, stripeClient } from './stripe';
import { V2Error } from '../v2-error';

/** The return page Checkout and the Portal send the browser back to, on the Worker's own origin (APP_ORIGIN: under
    wrangler dev the request's host is the production route, so it can't come from the request). */
export const returnUrl = (env: CloudflareBindings, fallbackOrigin: string, status: 'success' | 'cancel' | 'portal' | 'extra') =>
  `${env.APP_ORIGIN ?? fallbackOrigin}/v2/billing/return?status=${status}`;

/** The workspace's Stripe customer, created once and keyed to it, with `payer` as its cardholder. */
export async function customerFor(data: Data, env: CloudflareBindings, payer: Payer, starting: boolean): Promise<string> {
  const { workspaceId, userId } = payer, db = data.db;
  const existing = await holdCard(data, env, payer, starting);
  if (existing) return existing;
  const [account] = await db.select({ email: user.email, name: user.name }).from(user).where(eq(user.id, userId)).limit(1);
  if (!account) throw new V2Error(401, 'unauthorized');
  await data.tx(async (tx) => {
    // Two owners starting at once make one customer: the second finds the first's.
    await lockBalance(tx, workspaceId);
    if (await existingCustomer(tx, workspaceId)) return;
    const customer = await stripeClient(env).customers.create({ email: account.email, name: account.name, metadata: { userId, workspaceId } }, { idempotencyKey: `customer:ws:${workspaceId}` });
    await tx.insert(stripeCustomers).values({ workspaceId, userId, stripeCustomerId: customer.id });
  });
  return (await holdCard(data, env, payer, starting))!;
}

/** The workspace's Stripe customer id if the Worker ever created one. */
export async function existingCustomer(db: Db, workspaceId: string): Promise<string | null> {
  const [row] = await db.select().from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
  return row?.stripeCustomerId ?? null;
}

/** The plan's price: the exact configured price id, never a lookup. */
function priceFor(env: CloudflareBindings, plan: Plan): string {
  const configured = env[plan.envPrice];
  if (!configured) throw new V2Error(503, 'billing_unavailable');
  return configured;
}

/** Checkout sessions created before this carry older settings (no promotion codes) and are not handed back. */
const CHECKOUT_SETTINGS_SINCE = new Date('2026-11-28T04:28:00Z');

/** A Checkout for `planId`: refused with `has_plan` while a plan is live; one open Checkout per workspace, handed
    back again to whoever opened it, under its lock, instead of a second (two paid Checkouts would be two
    subscriptions). */
export async function checkoutUrl(data: Data, env: CloudflareBindings, payer: Payer, planId: PlanId, fallbackOrigin: string): Promise<string> {
  const { workspaceId, userId } = payer;
  const sub = await currentSubscription(data.db, workspaceId);
  const status = sub ? publicStatus(sub.status) : null;
  if (status === 'active' || status === 'past_due') throw new V2Error(409, 'has_plan');
  const plan = planById(planId);
  const stripe = stripeClient(env);
  const customer = await customerFor(data, env, payer, true);
  const price = priceFor(env, plan);
  return data.tx(async (tx) => {
    await lockBalance(tx, workspaceId);
    await stillHolds(tx, payer);
    const [open] = await tx.select({ sessionId: checkoutSessions.sessionId, userId: checkoutSessions.userId, url: checkoutSessions.url, createdAt: checkoutSessions.createdAt, fresh: sql<boolean>`${checkoutSessions.expiresAt} > now() + interval '5 minutes'` })
      .from(checkoutSessions).where(eq(checkoutSessions.workspaceId, workspaceId)).limit(1);
    // One made before Checkout's current settings (promotion codes, 2026-11-28), or by whoever held the card before, is
    // replaced, not reused.
    if (open?.fresh && open.userId === userId && open.createdAt >= CHECKOUT_SETTINGS_SINCE) return open.url;
    // The one it replaces can't be paid any more, or was paid just now: then that is the plan.
    if (open && await closeCheckout(stripe, open.sessionId)) throw new V2Error(409, 'has_plan');
    const session = await stripe.checkout.sessions.create({
      mode: 'subscription',
      customer,
      line_items: [{ price, quantity: 1 }],
      automatic_tax: { enabled: true },
      allow_promotion_codes: true,
      billing_address_collection: 'required',
      tax_id_collection: { enabled: true },
      customer_update: { address: 'auto', name: 'auto' },
      success_url: returnUrl(env, fallbackOrigin, 'success'),
      cancel_url: returnUrl(env, fallbackOrigin, 'cancel'),
    }, { idempotencyKey: `checkout:${workspaceId}:${crypto.randomUUID()}` });
    if (!session.url) throw new V2Error(502, 'billing_unavailable');
    const expiresAt = new Date((session.expires_at ?? Math.floor(Date.now() / 1000) + 86_400) * 1000);
    await tx.insert(checkoutSessions).values({ workspaceId, userId, sessionId: session.id, url: session.url, expiresAt })
      .onConflictDoUpdate({ target: checkoutSessions.workspaceId, set: { userId, sessionId: session.id, url: session.url, expiresAt, createdAt: new Date() } });
    return session.url;
  });
}

/** Closes a Checkout so that nobody can pay it from now on. True when it was paid first and its subscription is live;
    throws when Stripe can't say. */
async function closeCheckout(stripe: Stripe, sessionId: string): Promise<boolean> {
  try {
    await stripe.checkout.sessions.expire(sessionId);
    return false;
  } catch (error) {
    const session = await stripe.checkout.sessions.retrieve(sessionId);
    if (session.status === 'open') throw error;
    const subscriptionId = session.status === 'complete' ? idOf(session.subscription) : null;
    return subscriptionId !== null && !ENDED.includes((await stripe.subscriptions.retrieve(subscriptionId)).status);
  }
}
const ENDED = ['canceled', 'incomplete_expired'];

/** A one-time Checkout for extra usage packs (the person picks how many on Stripe's page), for a workspace with an
    active plan whose period is paid only (`plan_required` otherwise: extra usage is spent only alongside a paid plan),
    and not while its extra usage is paused (`extra_usage_paused`). Every paid Checkout is its own purchase, so none
    is reused; the offer (price, credits per unit) is recorded with the session, and the credits come only from the
    verified webhook. */
export async function extraUsageCheckoutUrl(data: Data, env: CloudflareBindings, payer: Payer, fallbackOrigin: string): Promise<string> {
  const { workspaceId, userId } = payer;
  // The same check as spending: a period live now by the database clock, active, and paid.
  const current = await spendingPeriod(data.db, workspaceId);
  if (!current || !await periodPaid(data.db, workspaceId, current.period)) throw new V2Error(409, 'plan_required');
  if (await extraPaused(data.db, workspaceId)) throw new V2Error(409, 'extra_usage_paused');
  const price = packPrice(env);
  if (!price) throw new V2Error(503, 'billing_unavailable');
  const stripe = stripeClient(env);
  const customer = await customerFor(data, env, payer, false);
  const session = await stripe.checkout.sessions.create({
    mode: 'payment',
    customer,
    line_items: [{ price, quantity: 1, adjustable_quantity: { enabled: true, minimum: 1, maximum: PACK.maxQuantity } }],
    automatic_tax: { enabled: true },
    billing_address_collection: 'required',
    tax_id_collection: { enabled: true },
    customer_update: { address: 'auto', name: 'auto' },
    payment_intent_data: { description: 'Powermove extra usage' },
    metadata: { extra_usage_credits_per_unit: String(PACK.credits) },
    success_url: returnUrl(env, fallbackOrigin, 'extra'),
    cancel_url: returnUrl(env, fallbackOrigin, 'cancel'),
  }, { idempotencyKey: `extra-checkout:${workspaceId}:${crypto.randomUUID()}` });
  if (!session.url) throw new V2Error(502, 'billing_unavailable');
  await data.db.insert(extraUsageOffers).values({ sessionId: session.id, workspaceId, userId, priceId: price, creditsPerUnit: PACK.credits }).onConflictDoNothing();
  return session.url;
}

/** A Stripe Customer Portal session for the workspace's cardholder, or `no_billing_account`. */
export async function portalUrl(data: Data, env: CloudflareBindings, payer: Payer, fallbackOrigin: string): Promise<string> {
  const customer = await holdCard(data, env, payer);
  if (!customer) throw new V2Error(409, 'no_billing_account');
  const session = await stripeClient(env).billingPortal.sessions.create({ customer, return_url: returnUrl(env, fallbackOrigin, 'portal') });
  return session.url;
}

/** Ends every Stripe subscription of a workspace that is being deleted (an account's own goes with it), now: no
    proration and no refund (refunds stay a teammate's call). Stripe stops collecting a cancelled subscription's open invoices. Safe to repeat: ended
    subscriptions are skipped and each cancel carries its own idempotency key. Any Stripe failure throws 503
    `billing_unavailable`, so nothing is deleted while a charge keeps running. */
export async function cancelSubscriptionsNow(data: Data, env: CloudflareBindings, workspaceId: string): Promise<number> {
  const customer = await existingCustomer(data.db, workspaceId);
  if (!customer) return 0;
  const stripe = stripeClient(env);
  try {
    // Open Checkouts first: one paid while this runs has started a subscription by the time they are listed.
    for (const { id } of await stripe.checkout.sessions.list({ customer, status: 'open', limit: 100 }).autoPagingToArray({ limit: 1000 })) await closeCheckout(stripe, id);
    // Stripe's own list, not our rows: a subscription whose webhook hasn't arrived yet is cancelled too.
    const live = (await stripe.subscriptions.list({ customer, status: 'all', limit: 100 }).autoPagingToArray({ limit: 1000 })).filter(sub => !ENDED.includes(sub.status));
    for (const sub of live) {
      await stripe.subscriptions.cancel(sub.id, { prorate: false, invoice_now: false, cancellation_details: { comment: 'account deleted' } }, { idempotencyKey: `account-delete:${sub.id}` });
    }
    return live.length;
  } catch (error) {
    console.error('account delete: cancel subscriptions', (error as Error)?.name);
    throw new V2Error(503, 'billing_unavailable');
  }
}

/** Deletes everything a workspace was billed, in the transaction that deletes the account it belonged to. */
export async function forgetBilling(tx: Db, workspaceId: string): Promise<void> {
  for (const table of [checkoutSessions, extraUsageOffers, extraUsagePauses, billingReversals, creditLedger, subscriptions, stripeCustomers]) await tx.delete(table).where(eq(table.workspaceId, workspaceId));
}
