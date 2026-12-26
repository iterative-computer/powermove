import { eq, sql } from 'drizzle-orm';
import type { Data, Db } from '../db/client';
import { billingReversals, checkoutSessions, creditLedger, extraUsageOffers, extraUsagePauses, storageAccounts, storagePayments, stripeCustomers, subscriptions } from '../db/schema';
import { asCardholder, type Payer } from './cardholder';
import { currentSubscription, extraPaused, periodPaid, publicStatus, spendingPeriod } from './ledger';
import { type Plan, planById, type PlanId } from './plans';
import { PACK, packPrice } from './packs';
import { closeCheckout, closeCheckouts, liveSubscriptions, stripeClient, voidStorageInvoices } from './stripe';
import { requireFits } from './workspace-plan';
import { V2Error } from '../v2-error';

/** The return page Checkout and the Portal send the browser back to, on the Worker's own origin (APP_ORIGIN: under
    wrangler dev the request's host is the production route, so it can't come from the request). */
export const returnUrl = (env: CloudflareBindings, fallbackOrigin: string, status: 'success' | 'cancel' | 'portal' | 'extra') =>
  `${env.APP_ORIGIN ?? fallbackOrigin}/v2/billing/return?status=${status}`;

/** The workspace's Stripe customer id if the Worker ever created one. */
export async function existingCustomer(db: Db, workspaceId: string): Promise<string | null> {
  const [row] = await db.select().from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
  return row?.stripeCustomerId ?? null;
}

/** The plan's price: the exact configured price id, never a lookup. */
export function priceFor(env: CloudflareBindings, plan: Plan): string {
  const configured = env[plan.envPrice];
  if (!configured) throw new V2Error(503, 'billing_unavailable');
  return configured;
}

/** Checkout sessions created before this carry older settings (no promotion codes) and are not handed back. */
const CHECKOUT_SETTINGS_SINCE = new Date('2026-11-28T04:28:00Z');

/** A Checkout for `planId`: refused with `has_plan` while a plan is live; one open Checkout per workspace, handed
    back again to whoever opened it for the same plan, instead of a second (two paid Checkouts would be two subscriptions). */
export async function checkoutUrl(data: Data, env: CloudflareBindings, payer: Payer, planId: PlanId, fallbackOrigin: string): Promise<string> {
  const { workspaceId, userId } = payer, stripe = stripeClient(env), price = priceFor(env, planById(planId));
  return asCardholder(data, env, payer, { starting: true }, async (tx, customer) => {
    const [open] = await tx.select({ sessionId: checkoutSessions.sessionId, userId: checkoutSessions.userId, plan: checkoutSessions.plan, url: checkoutSessions.url, createdAt: checkoutSessions.createdAt, fresh: sql<boolean>`${checkoutSessions.expiresAt} > now() + interval '5 minutes'` })
      .from(checkoutSessions).where(eq(checkoutSessions.workspaceId, workspaceId)).limit(1);
    // One for another plan, made before Checkout's current settings (promotion codes, 2026-11-28), or by whoever held the
    // card before, is replaced, not reused.
    if (open?.fresh && open.plan === planId && open.userId === userId && open.createdAt >= CHECKOUT_SETTINGS_SINCE) return open.url;
    // The one it replaces can't be paid any more, or was paid just now: then that is the plan.
    if (open && await closeCheckout(stripe, open.sessionId)) throw new V2Error(409, 'has_plan');
    const session = await stripe.checkout.sessions.create({
      mode: 'subscription',
      customer: customer!,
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
    await tx.insert(checkoutSessions).values({ workspaceId, userId, sessionId: session.id, plan: planId, url: session.url, expiresAt })
      .onConflictDoUpdate({ target: checkoutSessions.workspaceId, set: { userId, sessionId: session.id, plan: planId, url: session.url, expiresAt, createdAt: new Date() } });
    return session.url;
  }, async (tx) => {
    const status = publicStatus((await currentSubscription(tx, workspaceId))?.status ?? '');
    if (status === 'active' || status === 'past_due') throw new V2Error(409, 'has_plan');
    await requireFits(tx, workspaceId, planId);
  });
}

/** A one-time Checkout for extra usage packs (the person picks how many on Stripe's page), for a workspace with an
    active plan whose period is paid only (`plan_required` otherwise: extra usage is spent only alongside a paid plan),
    and not while its extra usage is paused (`extra_usage_paused`). Every paid Checkout is its own purchase, so none
    is reused; the offer (price, credits per unit) is recorded with the session, and the credits come only from the
    verified webhook. */
export async function extraUsageCheckoutUrl(data: Data, env: CloudflareBindings, payer: Payer, fallbackOrigin: string): Promise<string> {
  const { workspaceId, userId } = payer;
  return asCardholder(data, env, payer, {}, async (tx, customer) => {
    const price = packPrice(env);
    if (!price || !customer) throw new V2Error(503, 'billing_unavailable');
    const session = await stripeClient(env).checkout.sessions.create({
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
    await tx.insert(extraUsageOffers).values({ sessionId: session.id, workspaceId, userId, priceId: price, creditsPerUnit: PACK.credits }).onConflictDoNothing();
    return session.url;
  }, async (tx) => {
    // The same check as spending: a period live now by the database clock, active, and paid.
    const current = await spendingPeriod(tx, workspaceId);
    if (!current || !await periodPaid(tx, workspaceId, current.period)) throw new V2Error(409, 'plan_required');
    if (await extraPaused(tx, workspaceId)) throw new V2Error(409, 'extra_usage_paused');
  });
}

/** A Stripe Customer Portal session for the workspace's cardholder, or `no_billing_account`. */
export async function portalUrl(data: Data, env: CloudflareBindings, payer: Payer, fallbackOrigin: string): Promise<string> {
  return asCardholder(data, env, payer, { suspended: true }, async (_tx, customer) => {
    if (!customer) throw new V2Error(409, 'no_billing_account');
    return (await stripeClient(env).billingPortal.sessions.create({ customer, return_url: returnUrl(env, fallbackOrigin, 'portal'), ...(env.STRIPE_PORTAL && { configuration: env.STRIPE_PORTAL }) })).url;
  });
}

/** Ends what a Stripe customer pays for, now, when its workspace is deleted: no proration and no refund (refunds stay a
    teammate's call). Stripe stops collecting a cancelled subscription's open invoices. The last thing in the
    transaction that deletes it, when nothing here can refuse any more; whatever Stripe can't do throws 503
    `billing_unavailable`, and nothing is deleted while a charge keeps running. Safe to repeat. */
export async function endPlan(env: CloudflareBindings, customer: string | null): Promise<void> {
  if (!customer) return;
  await orUnavailable(async () => {
    const stripe = stripeClient(env);
    // Open Checkouts first: one paid while this runs has started a subscription by the time they are listed.
    await closeCheckouts(stripe, customer);
    await voidStorageInvoices(stripe, customer);
    // Stripe's own list, not our rows: a subscription whose webhook hasn't arrived yet is cancelled too.
    for (const sub of await liveSubscriptions(stripe, customer)) {
      await stripe.subscriptions.cancel(sub.id, { prorate: false, invoice_now: false, cancellation_details: { comment: 'account deleted' } }, { idempotencyKey: `account-delete:${sub.id}` });
    }
  });
}
export async function orUnavailable<T>(act: () => Promise<T>): Promise<T> {
  try { return await act(); } catch (error) {
    console.error('billing: Stripe while deleting', (error as Error)?.name);
    throw new V2Error(503, 'billing_unavailable');
  }
}

/** Deletes everything a workspace was billed, in the transaction that deletes the account of its last owner. */
export async function forgetBilling(tx: Db, workspaceId: string): Promise<void> {
  for (const table of [checkoutSessions, extraUsageOffers, extraUsagePauses, billingReversals, storagePayments, storageAccounts, creditLedger, subscriptions, stripeCustomers]) await tx.delete(table).where(eq(table.workspaceId, workspaceId));
}
