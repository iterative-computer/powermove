/* Pays for a plan's next period as it begins. Stripe leaves a renewal's invoice a draft for about an hour, in which the new
   period has begun and has no credits. What goes wrong here Stripe does by itself after that hour. */
import type Stripe from 'stripe';
import { and, eq } from 'drizzle-orm';
import type { Db } from '../db/client';
import { subscriptions } from '../db/schema';
import { isOwed } from './owed';
import { planForPrice } from './plans';
import { idOf, stripeClient } from './stripe';

/** Called with every event once it is processed: only a subscription of ours that has a new invoice is one to pay for. */
export async function payRenewal(db: Db, env: CloudflareBindings, event: Stripe.Event): Promise<void> {
  if (event.type !== 'customer.subscription.updated' || !event.data.previous_attributes?.latest_invoice) return;
  const sub = event.data.object, id = idOf(sub.latest_invoice), customer = idOf(sub.customer);
  if (!id || !customer || !sub.items.data.some(({ price }) => planForPrice(env, price))) return;
  try {
    const [ours] = await db.select({ id: subscriptions.id }).from(subscriptions).where(and(eq(subscriptions.id, sub.id), eq(subscriptions.stripeCustomerId, customer))).limit(1);
    if (!ours || await isOwed(db, sub.id)) return;
    const stripe = stripeClient(env), invoice = await stripe.invoices.retrieve(id);
    if (invoice.status !== 'draft' || invoice.billing_reason !== 'subscription_cycle') return;
    await stripe.invoices.finalizeInvoice(id, {}, { idempotencyKey: `renewal-finalize:${id}` });
    await stripe.invoices.pay(id, {}, { idempotencyKey: `renewal-pay:${id}` });
  } catch (error) { console.error('billing: renewal not paid yet', (error as { code?: string })?.code ?? (error as Error)?.name); }
}
