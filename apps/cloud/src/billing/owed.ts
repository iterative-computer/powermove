/* What Stripe still has to undo: a subscription nobody has the plan of (its workspace is gone, or it is a second one), or a
   payment nobody got anything for. It is written down with the event that showed it, as a row of `stripe_events` whose id
   is the subscription's, the payment intent's or the invoice's, and outlives the workspace. The row says `undo` until Stripe has confirmed
   all of it, and `undone` from then on; every scheduled run works off what is left.

   A subscription written down is no one's plan, whatever Stripe sends about it later. */
import type Stripe from 'stripe';
import { and, eq, inArray } from 'drizzle-orm';
import type { Data, Db } from '../db/client';
import { stripeEvents } from '../db/schema';
import { idOf, invoiceSubscriptionId, stripeClient } from './stripe';

const UNDO = 'undo', UNDONE = 'undone';

/** Writes down that a subscription (`sub_…`), a payment (`pi_…`) or an invoice without a subscription (`in_…`) is to be undone, again if it was before. */
export async function owe(tx: Db, id: string): Promise<void> {
  console.error('billing: to be undone', id);
  await tx.insert(stripeEvents).values({ id, type: UNDO }).onConflictDoUpdate({ target: stripeEvents.id, set: { type: UNDO, processedAt: new Date() } });
}
export async function isOwed(db: Db, id: string): Promise<boolean> {
  const [row] = await db.select({ id: stripeEvents.id }).from(stripeEvents).where(eq(stripeEvents.id, id)).limit(1);
  return Boolean(row);
}

/** Undoes these, or all that are left. What Stripe can't do now, or hasn't confirmed, stays for the next run. */
export async function payBack(data: Data, env: CloudflareBindings, ids?: string[]): Promise<void> {
  if (ids && !ids.length) return;
  const left = await data.db.select({ id: stripeEvents.id }).from(stripeEvents).where(and(eq(stripeEvents.type, UNDO), ids && inArray(stripeEvents.id, ids)));
  for (const { id } of left) {
    try {
      await (id.startsWith('sub_') ? endAndRefund : id.startsWith('in_') ? refundInvoice : refund)(stripeClient(env), id);
      await data.db.update(stripeEvents).set({ type: UNDONE, processedAt: new Date() }).where(eq(stripeEvents.id, id));
    } catch (error) { console.error('billing: not undone yet', id, (error as Error).name, (error as Stripe.errors.StripeError).code ?? ''); }
  }
}

/** Stops a subscription for good, and only then gives back all it took: nothing more can be paid once the payments are listed. */
async function endAndRefund(stripe: Stripe, id: string): Promise<void> {
  if (!['canceled', 'incomplete_expired'].includes((await stripe.subscriptions.retrieve(id)).status)) await stripe.subscriptions.cancel(id, { prorate: false, invoice_now: false });
  const invoices = async (status: 'open' | 'uncollectible' | 'paid') => (await stripe.invoices.list({ subscription: id, status, limit: 100 }).autoPagingToArray({ limit: 1000 })).filter((invoice) => invoiceSubscriptionId(invoice) === id);
  // Both can still be paid on their own page.
  for (const status of ['open', 'uncollectible'] as const) for (const invoice of await invoices(status)) await stripe.invoices.voidInvoice(invoice.id!);
  for (const invoice of await invoices('paid')) if (invoice.amount_paid > 0) await refundInvoice(stripe, invoice.id!);
}

async function refundInvoice(stripe: Stripe, invoice: string): Promise<void> {
  const intents = (await stripe.invoicePayments.list({ invoice, status: 'paid', limit: 100 })).data.flatMap(({ payment }) => idOf(payment?.payment_intent) ?? []);
  if (!intents.length) throw new Error(`no payment found for ${invoice}`);
  for (const intent of intents) await refund(stripe, intent);
}

/** Refunds what is left of a payment. Throws until the money is on its way back: by our refund, or by the bank's decision. */
async function refund(stripe: Stripe, payment_intent: string): Promise<void> {
  let sure: boolean;
  try { sure = (await stripe.refunds.create({ payment_intent })).status === 'succeeded'; } catch (error) {
    const { code } = error as Stripe.errors.StripeError;
    if (code === 'charge_already_refunded') sure = (await stripe.refunds.list({ payment_intent, limit: 100 })).data.every(({ status }) => status !== 'pending' && status !== 'requires_action');
    else if (code === 'charge_disputed') sure = (await stripe.disputes.list({ payment_intent, limit: 100 })).data.every(({ status }) => status === 'lost');
    else throw error;
  }
  if (!sure) throw new Error(`the refund of ${payment_intent} isn't confirmed`);
}
