/* Finds money taken for something nobody has. Reads only: a restricted Stripe key with read access to customers,
   subscriptions, invoices, invoice payments, charges and Checkout Sessions is enough, and the database is read in a
   read-only transaction.

   STRIPE_SECRET_KEY=rk_live_… DATABASE_URL=… STRIPE_PRICE_AEROLITE=price_… bun scripts/lost-payments.ts

   Lists every subscription to our price that still charges a customer no workspace has, that charges beside another of the
   same customer, or that our records call ended; each that is over but was paid beside another, or after its account
   closed, or without anyone here ever having it; each payment of extra usage whose credits were never given; and
   whatever is written down to be undone and isn't yet.
   Exits 1 when there is one. The ids it prints are customers': keep them off the repository. */
import { Pool } from 'pg';
import type Stripe from 'stripe';
import { database, key, staging, stagingStripe } from './lib/environment';
import { idOf, invoiceSubscriptionId, stripeClient } from '../src/billing/stripe';

const { STRIPE_API_BASE } = process.env, STRIPE_SECRET_KEY = staging ? key('stripe.key') : process.env.STRIPE_SECRET_KEY, DATABASE_URL = await database();
const prices = [process.env.STRIPE_PRICE_AEROLITE, process.env.STRIPE_PRICE_AERO].filter((price): price is string => Boolean(price));
if (!DATABASE_URL || !STRIPE_SECRET_KEY || !prices.length) { console.error('Set STRIPE_SECRET_KEY, DATABASE_URL and STRIPE_PRICE_AEROLITE.'); process.exit(2); }
const stripe = staging ? await stagingStripe() : stripeClient({ STRIPE_SECRET_KEY, STRIPE_API_BASE } as CloudflareBindings), over = ['canceled', 'incomplete_expired'];

const pool = new Pool({ connectionString: DATABASE_URL, max: 1 }), db = await pool.connect();
await db.query('begin transaction isolation level repeatable read read only');
const customers = new Set((await db.query('select stripe_customer_id as id from stripe_customers c join workspaces w on w.id = c.workspace_id where w.deleted_at is null')).rows.map(row => row.id as string));
const known = new Map((await db.query('select id, status from subscriptions')).rows.map(row => [row.id as string, row.status as string]));
const granted = new Set((await db.query("select idempotency_key as key from credit_ledger where idempotency_key like 'extra-pack:%'")).rows.map(row => row.key as string));
const owed = (await db.query("select id from stripe_events where type = 'undo' order by id")).rows.map(row => row.id as string);
await db.query('rollback');
db.release();
await pool.end();

const all: Stripe.Subscription[] = [], charging = new Map<string, number>();
for (const price of prices) for await (const sub of stripe.subscriptions.list({ price, status: 'all', limit: 100 })) {
  all.push(sub);
  if (!over.includes(sub.status)) charging.set(idOf(sub.customer)!, (charging.get(idOf(sub.customer)!) ?? 0) + 1);
}

/** What is left of a payment that was never given back, in cents, and when it was made. */
async function left(intent: string): Promise<{ cents: number; at: number }> {
  let cents = 0, at = 0;
  for await (const charge of stripe.charges.list({ payment_intent: intent, limit: 100 })) if (charge.paid) { cents += charge.amount - charge.amount_refunded; at = Math.max(at, charge.created); }
  return { cents, at };
}
/** What a subscription took, from that moment on, and never gave back. */
async function kept(id: string, since = 0): Promise<number> {
  let cents = 0;
  for await (const invoice of stripe.invoices.list({ subscription: id, status: 'paid', limit: 100 })) {
    if (invoiceSubscriptionId(invoice) !== id || !invoice.id || !(invoice.amount_paid > 0) || (invoice.status_transitions?.paid_at ?? invoice.created) < since) continue;
    for await (const { payment } of stripe.invoicePayments.list({ invoice: invoice.id, limit: 100 })) {
      const intent = idOf(payment?.payment_intent);
      if (intent) cents += (await left(intent)).cents;
    }
  }
  return cents;
}

const end = (sub: Stripe.Subscription) => sub.ended_at ?? Infinity;
/** Two of one customer ran at the same time, and the other went on longer: this is the one that ended for it. */
const beside = (sub: Stripe.Subscription) => all.some(other => other.id !== sub.id && idOf(other.customer) === idOf(sub.customer) && other.status !== 'incomplete_expired'
  && other.created < end(sub) && end(other) > sub.created && end(other) >= end(sub));
/** One ended with its account keeps what it was paid until then: that is how an account is closed. */
const closed = (sub: Stripe.Subscription) => sub.cancellation_details?.comment === 'account deleted';

let found = 0;
const say = (id: string, customer: string | null, status: string, at: number, cents: number, why: string) => {
  found++;
  console.log(`${id}  ${customer}  ${status}  ${new Date(at * 1000).toISOString().slice(0, 10)}  kept $${(cents / 100).toFixed(2)}  ${why}`);
};
for (const sub of all) {
  const customer = idOf(sub.customer)!, live = !over.includes(sub.status);
  const why = live && !customers.has(customer) ? 'still charges a customer no workspace has'
    : live && charging.get(customer)! > 1 ? 'one of several that charge the same customer'
    : live && !known.has(sub.id) ? 'still charges, and our records do not have it'
    : live && over.includes(known.get(sub.id)!) ? 'still charges, and our records call it ended'
    : live ? null
    : beside(sub) ? 'ended, and was paid beside another of the same customer'
    : closed(sub) ? 'was paid after its account closed'
    : !known.has(sub.id) ? 'ended without our records having it' : null;
  if (!why) continue;
  const cents = await kept(sub.id, !live && closed(sub) && !beside(sub) ? end(sub) : 0);
  if (live || cents) say(sub.id, customer, sub.status, sub.created, cents, why);
}

/** Before its account closed by more than this, a payment's credits had been given. */
const SURE = 3600;
// Extra usage. The ledger that says its credits were given goes with the account.
for await (const session of stripe.checkout.sessions.list({ status: 'complete', limit: 100 })) {
  const intent = idOf(session.payment_intent), customer = idOf(session.customer);
  if (session.mode !== 'payment' || session.payment_status !== 'paid' || !session.metadata?.extra_usage_credits_per_unit || !intent || granted.has(`extra-pack:${intent}`)) continue;
  const here = customer !== null && customers.has(customer), ends = all.filter(sub => idOf(sub.customer) === customer && closed(sub)).map(end);
  const { cents, at } = await left(intent);
  if (!cents || !here && ends.length && at < Math.max(...ends) - SURE) continue;
  say(intent, customer, 'paid', at, cents, here ? 'extra usage that was paid for and never given' : ends.length ? 'extra usage paid for as its account closed' : 'extra usage of an account that is gone: nothing says whether it was given');
}
for (const id of owed) { found++; console.log(`${id}  written down to be undone, and Stripe has not done all of it yet`); }
console.log(`${all.length} subscriptions looked at, ${found} to look into.`);
process.exit(found ? 1 : 0);
