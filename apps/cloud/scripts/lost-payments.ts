/* Finds money taken for a plan nobody has. Reads only: a restricted Stripe key with read access to customers,
   subscriptions, invoices, invoice payments and charges is enough, and the database is read in a read-only transaction.

   STRIPE_SECRET_KEY=rk_live_… DATABASE_URL=… STRIPE_PRICE_AEROLITE=price_… bun scripts/lost-payments.ts

   Lists every subscription to our price that still charges a customer no workspace has, that charges beside another of the
   same customer, or that our records call ended; and each that is over but was paid beside another, or without anyone here
   ever having it.
   Exits 1 when there is one. The ids it prints are customers': keep them off the repository. */
import { Pool } from 'pg';
import type Stripe from 'stripe';
import { idOf, invoiceSubscriptionId, stripeClient } from '../src/billing/stripe';

const { DATABASE_URL, STRIPE_SECRET_KEY, STRIPE_API_BASE } = process.env;
const prices = [process.env.STRIPE_PRICE_AEROLITE, process.env.STRIPE_PRICE_AERO].filter((price): price is string => Boolean(price));
if (!DATABASE_URL || !STRIPE_SECRET_KEY || !prices.length) { console.error('Set STRIPE_SECRET_KEY, DATABASE_URL and STRIPE_PRICE_AEROLITE.'); process.exit(2); }
const stripe = stripeClient({ STRIPE_SECRET_KEY, STRIPE_API_BASE } as CloudflareBindings), over = ['canceled', 'incomplete_expired'];

const pool = new Pool({ connectionString: DATABASE_URL, max: 1 }), db = await pool.connect();
await db.query('begin transaction isolation level repeatable read read only');
const customers = new Set((await db.query('select stripe_customer_id as id from stripe_customers c join workspaces w on w.id = c.workspace_id where w.deleted_at is null')).rows.map(row => row.id as string));
const known = new Map((await db.query('select id, status from subscriptions')).rows.map(row => [row.id as string, row.status as string]));
await db.query('rollback');
db.release();
await pool.end();

const all: Stripe.Subscription[] = [], charging = new Map<string, number>();
for (const price of prices) for await (const sub of stripe.subscriptions.list({ price, status: 'all', limit: 100 })) {
  all.push(sub);
  if (!over.includes(sub.status)) charging.set(idOf(sub.customer)!, (charging.get(idOf(sub.customer)!) ?? 0) + 1);
}

/** What a subscription took and never gave back, in cents. */
async function kept(id: string): Promise<number> {
  let cents = 0;
  for await (const invoice of stripe.invoices.list({ subscription: id, status: 'paid', limit: 100 })) {
    if (invoiceSubscriptionId(invoice) !== id || !invoice.id || !(invoice.amount_paid > 0)) continue;
    for await (const { payment } of stripe.invoicePayments.list({ invoice: invoice.id, limit: 100 })) {
      const intent = idOf(payment?.payment_intent);
      if (intent) for await (const charge of stripe.charges.list({ payment_intent: intent, limit: 100 })) if (charge.paid) cents += charge.amount - charge.amount_refunded;
    }
  }
  return cents;
}

/** Another subscription of the same customer began first and ran on beside this one: it was a second one. */
const second = (sub: Stripe.Subscription) => all.some(other => other.id !== sub.id && idOf(other.customer) === idOf(sub.customer)
  && other.created <= sub.created && (other.ended_at ?? Infinity) > sub.created && other.status !== 'incomplete_expired');

let found = 0;
for (const sub of all) {
  const customer = idOf(sub.customer)!, live = !over.includes(sub.status);
  // One ended with its account keeps what it was paid: that is how an account is closed.
  const closed = sub.cancellation_details?.comment === 'account deleted';
  const why = live && !customers.has(customer) ? 'still charges a customer no workspace has'
    : live && charging.get(customer)! > 1 ? 'one of several that charge the same customer'
    : live && !known.has(sub.id) ? 'still charges, and our records do not have it'
    : live && over.includes(known.get(sub.id)!) ? 'still charges, and our records call it ended'
    : !live && second(sub) ? 'ended, and was paid beside another of the same customer'
    : !live && !closed && !known.has(sub.id) ? 'ended without our records having it' : null;
  if (!why) continue;
  const cents = await kept(sub.id);
  if (!live && !cents) continue;
  found++;
  console.log(`${sub.id}  ${customer}  ${sub.status}  ${new Date(sub.created * 1000).toISOString().slice(0, 10)}  kept $${(cents / 100).toFixed(2)}  ${why}`);
}
console.log(`${all.length} subscriptions looked at, ${found} to look into.`);
process.exit(found ? 1 : 0);
