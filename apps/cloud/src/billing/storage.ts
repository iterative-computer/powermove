/* Storage past the plan, for workspaces on Aero: 2.5 cents for a GB stored for 30 days, paid ahead. The balance is what the
   cardholder's card was charged, less what each day's storage took from it (the ledger's `storage` rows). It always covers
   the next 30 days of everything past the plan: an upload that would leave it short is paid for before it is let in, and
   the scheduled run tops it up as days go by.

   Nobody is charged past what the cardholder agreed to. `limit_bytes` starts at zero, takes a person's signature to raise,
   and is void once they no longer hold the card. It caps what may be added, never what is stored already, which goes on
   being paid for. A guest's upload is never paid for.

   Everything here is under the workspace's storage lock (`lockStorage`); Stripe is asked outside any transaction, by a row
   that says what is being tried, so whatever stops halfway is taken up again under the same idempotency keys. */
import { and, eq, inArray, isNull, sql } from 'drizzle-orm';
import type Stripe from 'stripe';
import type { Data, Db } from '../db/client';
import { rowsOf } from '../db/list';
import { changed } from '../live';
import { creditLedger, storageAccounts, storagePayments, stripeCustomers } from '../db/schema';
import { cloudStored, usage } from '../storage';
import { syncError, V2Error } from '../v2-error';
import { asCardholder, endPayment, type Payer } from './cardholder';
import { currentSubscription } from './ledger';
import { EXTRA_STORAGE, planById } from './plans';
import { idOf, stripeClient } from './stripe';
import { storageLimit, workspacePlan } from './workspace-plan';

export type StoragePayment = typeof storagePayments.$inferSelect;
export const lockStorage = (tx: Db, workspaceId: string) => tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`storage:${workspaceId}`}))`);

/** What the plan that sells extra storage includes. */
const INCLUDED = planById('aero').includes.storageBytes;
const NANO = 1e7; // in a cent
const DAYS = 30;
/** What so many bytes cost for so many days, in nano-USD. Divided once, and last: a price that comes out whole is exactly
    that, where a rounded price of a day would put it a nano over, and a whole $5 more on the card. */
const price = (bytes: number, days: number) => bytes * EXTRA_STORAGE.centsPerGb * days / (1e9 / NANO * DAYS);
export const monthNano = (bytes: number) => Math.ceil(price(bytes, DAYS));
/** The month's price of so many bytes past the plan, in cents: what is signed for and shown, so a part of one counts whole.
    The app has the same sum (`collab/paying.rs`). */
export const monthlyCents = (bytes: number) => Math.ceil(bytes * EXTRA_STORAGE.centsPerGb / 1e9);
/** How much further than 30 days a renewal pays, so that a large workspace is charged twice a month and not each day. */
const AHEAD_DAYS = 15;

/** When a balance is used up, with so much stored past the plan: in ten years at most, or a few bytes would have it last
    longer than a date can say. */
export const untilEmpty = (balance: number, past: number) => new Date(Date.now() + Math.min(balance / price(past, 1), 3650) * 86_400_000);
/** What is left of what was paid, in nano-USD. */
export async function storageBalance(db: Db, workspaceId: string): Promise<number> {
  const [row] = rowsOf<{ paid: string; spent: string }>(await db.execute(sql`select
    (select coalesce(sum(cents - taken_cents), 0) from storage_payments where workspace_id = ${workspaceId}::uuid and state = 'paid') as paid,
    (select coalesce(sum(cost_nano_usd), 0) from credit_ledger where workspace_id = ${workspaceId}::uuid and pool = 'storage') as spent`));
  return Number(row!.paid) * NANO - Number(row!.spent);
}

export interface Settled { balance: number; /** What of so many bytes is past the plan, and the balance's to pay for. */ past(used: number): number }
/** Charges the balance for the time since it was last charged, for what is stored now, and says what is left. Under the
    lock, and before anything more is let in: since then storage can only have shrunk, so nobody pays for bytes they no
    longer keep, or for the time before they came. A run that was missed is made up by the next; one repeated finds no
    time has passed. What the balance can't pay isn't owed. */
export async function settleStorage(tx: Db, workspaceId: string, all: number): Promise<Settled> {
  // What is there for renders in the cloud takes room, and goes by itself: it is never paid for as storage.
  const limit = await storageLimit(tx, workspaceId), used = all - await cloudStored(tx, workspaceId);
  const [account] = rowsOf<{ days: string; past: string }>(await tx.execute(sql`update storage_accounts a set metered_at = greatest(was.metered_at, clock_timestamp()), past_bytes = ${limit >= INCLUDED ? sql`${pastPlan(used, limit)}::bigint` : sql`least(was.past_bytes, ${pastPlan(used, limit)}::bigint)`}
    from (select metered_at, past_bytes from storage_accounts where workspace_id = ${workspaceId}::uuid) was where a.workspace_id = ${workspaceId}::uuid returning a.past_bytes as past, extract(epoch from a.metered_at - was.metered_at) / 86400 as days`));
  const past = pastOf(limit, Number(account?.past ?? 0));
  const balance = await storageBalance(tx, workspaceId), cost = Math.min(balance, Math.floor(price(past(used), Number(account?.days ?? 0))));
  if (cost <= 0) return { balance, past };
  const day = new Date().toISOString().slice(0, 10);
  const start = new Date(day);
  await tx.insert(creditLedger).values({ workspaceId, kind: 'spend', usage: 'storage', pool: 'storage', credits: 0, periodStart: start, periodEnd: new Date(start.getTime() + 86_400_000), idempotencyKey: `storage:${workspaceId}:${day}`, costNanoUsd: cost })
    .onConflictDoUpdate({ target: creditLedger.idempotencyKey, set: { costNanoUsd: sql`${creditLedger.costNanoUsd} + excluded.cost_nano_usd` } });
  return { balance: balance - cost, past };
}
const pastPlan = (used: number, limit: number) => Math.max(0, used - limit);
/** Never what the plan of now holds (`limit`). All past it on the plan that sells more; on a smaller one, or none, as much as
    it was when that ended. */
const pastOf = (limit: number, was: number) => (used: number) => Math.min(pastPlan(used, limit), limit >= INCLUDED ? Infinity : was);
/** The days a plan's part had are up, and nothing was past it: what is left of the money pays for all of it from now
    on, if it does for a week. Whether it did. */
export async function keepPaid(tx: Db, workspaceId: string, bytes: number): Promise<boolean> {
  if (await storageBalance(tx, workspaceId) < price(bytes, 7)) return false;
  await tx.update(storageAccounts).set({ pastBytes: bytes }).where(eq(storageAccounts.workspaceId, workspaceId));
  return true;
}
/** Files past the plan went, since nothing was left to pay for them: what is left is what the plan held. */
export async function forgetPast(tx: Db, workspaceId: string, bytes: number): Promise<void> {
  if (await storageBalance(tx, workspaceId) <= 0) await tx.execute(sql`update storage_accounts set past_bytes = greatest(0, past_bytes - ${bytes}::bigint) where workspace_id = ${workspaceId}::uuid`);
}

/** What the cardholder lets the workspace store past its plan, or null: they never said, no longer hold the card, or aren't an
    owner any more, and then nothing is charged. Lowered to none, what is stored already goes on being paid for. */
export async function agreedBytes(db: Db, workspaceId: string): Promise<number | null> {
  const [row] = rowsOf<{ bytes: string }>(await db.execute(sql`select a.limit_bytes as bytes from storage_accounts a join stripe_customers c on c.workspace_id = a.workspace_id and c.user_id = a.limit_by
    join workspace_members m on m.workspace_id = a.workspace_id and m.user_id = a.limit_by and m.role = 'owner' where a.workspace_id = ${workspaceId}::uuid`));
  return row ? Number(row.bytes) : null;
}
/** As much as the card may be charged for now, or null: also when extra storage isn't sold, or the plan that has it is gone. */
const payable = async (db: Db, env: CloudflareBindings, workspaceId: string) => env.STRIPE_PRICE_STORAGE && await workspacePlan(db, workspaceId) === 'aero' ? agreedBytes(db, workspaceId) : null;
/** Whether what is past the plan goes on being paid for by itself. */
export const renews = async (db: Db, env: CloudflareBindings, workspaceId: string) => await payable(db, env, workspaceId) !== null && !(await paymentUnderWay(db, workspaceId))?.trouble && !await storageDisputed(db, workspaceId);

/** A payment that is not through, and any that the bank is asking back. */
export async function paymentUnderWay(db: Db, workspaceId: string): Promise<StoragePayment | null> {
  const [row] = await db.select().from(storagePayments).where(and(eq(storagePayments.workspaceId, workspaceId), inArray(storagePayments.state, ['starting', 'open']))).limit(1);
  return row ?? null;
}
export async function storageDisputed(db: Db, workspaceId: string): Promise<boolean> {
  const [row] = await db.select({ id: storagePayments.id }).from(storagePayments).where(and(eq(storagePayments.workspaceId, workspaceId), eq(storagePayments.dispute, 'open'))).limit(1);
  return Boolean(row);
}

/** An upload that is let in once the balance covers it: `funded` pays, and asks again. */
export class NeedsPayment extends V2Error {
  constructor(readonly workspaceId: string, /** Everything past the plan with it in. */ readonly bytes: number, readonly told: { used: number; limit: number; needed: number }) { super(402, 'payment_needed', undefined, undefined, told); }
}

/** Whether a member may add bytes that leave `used` stored past the plan, `live` of it not held for deletion. What is held
    is paid for like the rest, but takes none of the room agreed to, so a clip can be swapped for another at the limit;
    no more than once over, which bounds what can be charged. What comes for a `render` in the cloud needs that room too, and
    is never paid for. */
export async function admitPastPlan(tx: Db, workspaceId: string, { before, used, live, render }: { before: number; used: number; live: number; render: boolean }, told: { used: number; limit: number; needed: number }): Promise<void> {
  const onAero = await workspacePlan(tx, workspaceId) === 'aero', agreed = onAero ? await agreedBytes(tx, workspaceId) ?? 0 : 0, past = pastPlan(used - await cloudStored(tx, workspaceId), INCLUDED);
  if (!onAero || live > INCLUDED + agreed || used > INCLUDED + 2 * agreed) throw syncError({ code: 'storage_full', ...told, limit: told.limit + agreed });
  if (render) return;
  if ((await settleStorage(tx, workspaceId, before)).balance < monthNano(past)) throw new NeedsPayment(workspaceId, past, told);
  await tx.update(storageAccounts).set({ pastBytes: past }).where(eq(storageAccounts.workspaceId, workspaceId));
}

/** Runs what may need a payment first: pays it, and runs it again. Refuses with `payment_needed` when the card doesn't. */
export async function funded<T>(data: Data, env: CloudflareBindings, act: () => Promise<T>): Promise<T> {
  for (let tries = 0; ; tries++) {
    try { return await act(); } catch (error) {
      if (!(error instanceof NeedsPayment) || tries === 3 || !await topUp(data, env, error.workspaceId, error.bytes, 0)) throw error;
    }
  }
}

const recently = (time: Date | null, ms: number) => time !== null && Date.now() - time.getTime() < ms;
/** One that stopped halfway is taken up again after this long; before Stripe had its invoice, it is given up after a day,
    when its idempotency keys may be forgotten. */
const STALLED_MS = 60_000, GIVE_UP_MS = 20 * 3_600_000;

/** Pays for `bytes` past the plan for 30 days, and `ahead` more, if the balance doesn't: whether it does now. One payment
    at a time; one that is under way in another request is waited for. */
export async function topUp(data: Data, env: CloudflareBindings, workspaceId: string, bytes: number, ahead: number): Promise<boolean> {
  for (let waited = 0; waited < 40; waited++) {
    const next = await data.tx(async (tx): Promise<StoragePayment | boolean | 'wait'> => {
      await lockStorage(tx, workspaceId);
      const { balance } = await settleStorage(tx, workspaceId, (await usage(tx, workspaceId)).used), short = monthNano(bytes) - balance;
      if (short <= 0) return true;
      const busy = await paymentUnderWay(tx, workspaceId);
      if (busy) return busy.trouble ? false : recently(busy.triedAt, STALLED_MS) ? 'wait' : busy;
      const agreed = await payable(tx, env, workspaceId);
      if (agreed === null || await storageDisputed(tx, workspaceId)) return false;
      // Many files at once would be many small charges: each in a day is as large as those before it together, up to what
      // the limit could need.
      const [{ today }] = rowsOf<{ today: string }>(await tx.execute(sql`select coalesce(sum(cents), 0) as today from storage_payments where workspace_id = ${workspaceId}::uuid and state = 'paid' and paid_at > now() - interval '1 day'`)) as [{ today: string }];
      const want = Math.max(short + Math.ceil(price(bytes, ahead)), ahead ? 0 : Math.min(Number(today) * NANO, monthNano(agreed) - balance));
      const [{ holder }] = await tx.select({ holder: stripeCustomers.userId }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)) as [{ holder: string | null }];
      const [made] = await tx.insert(storagePayments).values({ workspaceId, userId: holder, cents: Math.ceil(want / NANO / EXTRA_STORAGE.stepCents) * EXTRA_STORAGE.stepCents, triedAt: new Date() }).returning();
      return made!;
    });
    if (typeof next === 'boolean') return next;
    if (next !== 'wait') { if (!await collect(data, env, next)) return false; } else await new Promise((done) => setTimeout(done, 300));
  }
  return false;
}

/** Makes a payment's invoice and charges the card for it: whether it was paid. Safe to repeat, whatever it got to before. */
export async function collect(data: Data, env: CloudflareBindings, payment: StoragePayment): Promise<boolean> {
  const { id, workspaceId } = payment, stripe = stripeClient(env), key = (step: string) => ({ idempotencyKey: `storage-${step}:${id}` });
  /** Unless it was given up meanwhile (`endPayment`). */
  const update = async (set: Partial<StoragePayment>) => (await data.db.update(storagePayments).set(set).where(and(eq(storagePayments.id, id), inArray(storagePayments.state, ['starting', 'open']))).returning({ id: storagePayments.id })).length > 0;
  let invoiceId = payment.invoiceId;
  if (await payable(data.db, env, workspaceId) === null || !invoiceId && !recently(payment.createdAt, GIVE_UP_MS)) { await giveUp(data, env, payment); return false; }
  if (!await update({ triedAt: new Date() })) return false;
  if (!invoiceId) {
    const [customer] = await data.db.select({ id: stripeCustomers.stripeCustomerId }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
    // Stripe never takes this one up by itself, and nobody is asked to pay it before its id is written down here.
    const invoice = await stripe.invoices.create({ customer: customer!.id, auto_advance: false, automatic_tax: { enabled: true }, discounts: '', pending_invoice_items_behavior: 'exclude', description: 'Powermove extra storage', metadata: { storage_payment: id } }, key('invoice'));
    await stripe.invoiceItems.create({ customer: customer!.id, invoice: invoice.id!, pricing: { price: env.STRIPE_PRICE_STORAGE! }, quantity: payment.cents / EXTRA_STORAGE.stepCents }, key('item'));
    const ready = await stripe.invoices.finalizeInvoice(invoice.id!, { auto_advance: false }, key('finalize'));
    invoiceId = ready.id!;
    if (!await update({ state: 'open', invoiceId, url: ready.hosted_invoice_url ?? null, totalCents: ready.total })) { await giveUp(data, env, { ...payment, invoiceId }); return false; }
  }
  let trouble: StoragePayment['trouble'] = 'card';
  try {
    const paid = await stripe.invoices.pay(invoiceId, { off_session: true, payment_method: await cardOf(stripe, data.db, workspaceId) });
    return Boolean(await data.tx((tx) => recordPaid(tx, paid)));
  } catch (error) {
    const { code, type } = error as Stripe.errors.StripeError;
    if (type !== 'StripeCardError' && type !== 'StripeInvalidRequestError') throw error;
    const now = await stripe.invoices.retrieve(invoiceId);
    if (now.status === 'paid') return Boolean(await data.tx((tx) => recordPaid(tx, now)));
    if (now.status !== 'open') { await update({ state: 'void' }); return false; }
    if (code === 'invoice_payment_intent_requires_action' || code === 'authentication_required') trouble = 'bank';
  }
  await update({ trouble });
  return false;
}

/** Lets go of a payment nobody needs, or may make, any more. One paid by now stays paid: its webhook says so. */
async function giveUp(data: Data, env: CloudflareBindings, { id, invoiceId }: StoragePayment): Promise<void> {
  const stripe = stripeClient(env);
  if (invoiceId) try { await stripe.invoices.voidInvoice(invoiceId); } catch (error) {
    const now = await stripe.invoices.retrieve(invoiceId);
    if (now.status === 'open') throw error;
    if (now.status === 'paid') { await data.tx((tx) => recordPaid(tx, now)); return; }
  }
  await data.db.update(storagePayments).set({ state: 'void' }).where(and(eq(storagePayments.id, id), inArray(storagePayments.state, ['starting', 'open'])));
}

/** The card the plan is paid with: Checkout saves it on the subscription, not as the customer's own. */
async function cardOf(stripe: Stripe, db: Db, workspaceId: string): Promise<string | undefined> {
  const sub = await currentSubscription(db, workspaceId);
  if (!sub) return undefined;
  const { default_payment_method: card } = await stripe.subscriptions.retrieve(sub.id);
  if (card) return idOf(card) ?? undefined;
  const customer = await stripe.customers.retrieve(sub.stripeCustomerId);
  return (!customer.deleted && idOf(customer.invoice_settings?.default_payment_method)) || (await stripe.customers.listPaymentMethods(sub.stripeCustomerId, { limit: 1 })).data[0]?.id;
}

const byInvoice = async (tx: Db, invoiceId: string | null | undefined) => {
  if (!invoiceId) return null;
  const [found] = await tx.select({ workspaceId: storagePayments.workspaceId }).from(storagePayments).where(eq(storagePayments.invoiceId, invoiceId)).limit(1);
  if (!found) return null;
  await lockStorage(tx, found.workspaceId);
  const [row] = await tx.select().from(storagePayments).where(eq(storagePayments.invoiceId, invoiceId)).limit(1);
  return row ?? null;
};

/** A payment's invoice is paid: it counts from now on. By its own invoice only, and once (`known`: it did already). Null when
    it isn't one of ours. */
export async function recordPaid(tx: Db, invoice: Stripe.Invoice): Promise<'paid' | 'known' | null> {
  const row = await byInvoice(tx, invoice.id);
  if (!row || invoice.status !== 'paid' || invoice.subtotal !== row.cents) return null;
  if (row.state === 'paid') return 'known';
  // Paid while it was being given up: Stripe has the last word.
  await tx.update(storagePayments).set({ state: 'paid', trouble: null, url: null, paidAt: new Date(), totalCents: invoice.total }).where(eq(storagePayments.id, row.id));
  return 'paid';
}
/** Its invoice wasn't paid, or can't be any more. False when it isn't one of ours. */
export async function recordUnpaid(tx: Db, invoiceId: string, what: 'bank' | 'card' | 'void'): Promise<boolean> {
  const row = await byInvoice(tx, invoiceId);
  if (row && row.state !== 'paid') await tx.update(storagePayments).set(what === 'void' ? { state: 'void' } : { trouble: what }).where(eq(storagePayments.id, row.id));
  return row !== null;
}

/** A payment went back, by a refund (all that was refunded of it so far) or a dispute (as it stands now): the balance loses
    it, as far as it is still there, and nothing more is charged until the cardholder agrees again. A dispute they lost
    gives it back. False when it isn't one of ours. */
export async function takeBack(tx: Db, invoiceId: string, back: { refundedCents: number } | { dispute: 'open' | 'won' | 'lost' }): Promise<boolean> {
  const row = await byInvoice(tx, invoiceId);
  if (!row) return false;
  /** The part of it that went, of what was charged with the tax on it. */
  const part = (refunded: number) => Math.min(row.cents, Math.round(refunded * row.cents / Math.max(1, row.totalCents ?? row.cents)));
  const set = (values: Partial<StoragePayment>) => tx.update(storagePayments).set(values).where(eq(storagePayments.id, row.id));
  let goes: number;
  if ('dispute' in back) {
    // Events come in any order: one that is decided is never open again.
    if (row.dispute === back.dispute || row.dispute && back.dispute === 'open') return true;
    await set({ dispute: back.dispute });
    if (back.dispute === 'won') { await set({ takenCents: Math.min(row.takenCents, part(row.refundedCents)) }); return true; }
    goes = row.dispute === 'open' ? 0 : row.cents - part(row.refundedCents);
  } else {
    if (back.refundedCents <= row.refundedCents) return true;
    await set({ refundedCents: back.refundedCents });
    goes = row.dispute === 'open' || row.dispute === 'lost' ? 0 : part(back.refundedCents) - part(row.refundedCents);
  }
  // Told of it before we heard it was paid, all of it goes: none is in the balance yet.
  const left = row.state === 'paid' ? Math.floor((await settleStorage(tx, row.workspaceId, (await usage(tx, row.workspaceId)).used)).balance / NANO) : goes;
  await set({ takenCents: row.takenCents + Math.max(0, Math.min(goes, left)) });
  await tx.update(storageAccounts).set({ limitBytes: 0, limitBy: null }).where(eq(storageAccounts.workspaceId, row.workspaceId));
  return true;
}

/** Gives back what no day has used yet of a paid invoice for storage, by `refund`, with its tax. It leaves the balance before
    Stripe is asked, so that nobody gives it back twice, and returns when Stripe refuses. `used_up`: nothing is left of it. Null
    when it isn't this workspace's. */
export async function refundUnspent<T>(data: Data, workspaceId: string, invoiceId: string, refund: (cents: number) => Promise<T>): Promise<T | 'used_up' | null> {
  const was = await data.tx(async (tx) => {
    const row = await byInvoice(tx, invoiceId);
    if (row?.workspaceId !== workspaceId || row.state !== 'paid') return null;
    const left = Math.floor((await settleStorage(tx, workspaceId, (await usage(tx, workspaceId)).used)).balance / NANO);
    const cents = row.dispute || row.refundedCents ? 0 : Math.round(Math.max(0, Math.min(row.cents, left)) * (row.totalCents ?? row.cents) / row.cents);
    const [account] = await tx.select().from(storageAccounts).where(eq(storageAccounts.workspaceId, workspaceId)).limit(1);
    if (cents) await takeBack(tx, invoiceId, { refundedCents: cents });
    return { row, cents, account: account! };
  });
  if (!was?.cents) return was && 'used_up';
  try { return await refund(was.cents); } catch (error) {
    await data.tx(async (tx) => {
      await lockStorage(tx, workspaceId);
      await tx.update(storagePayments).set({ refundedCents: 0, takenCents: was.row.takenCents }).where(eq(storagePayments.id, was.row.id));
      await tx.update(storageAccounts).set({ limitBytes: was.account.limitBytes, limitBy: was.account.limitBy }).where(and(eq(storageAccounts.workspaceId, workspaceId), isNull(storageAccounts.limitBy)));
    });
    throw error;
  }
}

/** The scheduled run: charges every balance for the days gone by, and tops up those that no longer cover 30 more. */
export async function renewStorage(data: Data, env: CloudflareBindings): Promise<void> {
  for (const { workspaceId } of await data.db.select({ workspaceId: storageAccounts.workspaceId }).from(storageAccounts)) {
    try {
      const { past, open } = await data.tx(async (tx) => {
        await lockStorage(tx, workspaceId);
        const { used } = await usage(tx, workspaceId), settled = await settleStorage(tx, workspaceId, used), past = settled.past(used - await cloudStored(tx, workspaceId)), { balance } = settled;
        return { past: balance < monthNano(past) ? past : 0, open: await paymentUnderWay(tx, workspaceId) };
      });
      // One that failed is tried again once a day, while it is still needed.
      if (open?.state === 'open') {
        if (!past) await giveUp(data, env, open);
        else if (!recently(open.triedAt, 86_400_000)) await collect(data, env, open);
      } else if (past) await topUp(data, env, workspaceId, past, (await currentSubscription(data.db, workspaceId))?.cancelAtPeriodEnd ? 0 : AHEAD_DAYS);
    } catch (error) { console.error('storage: renew', workspaceId, (error as Error)?.name); }
  }
}

/** The most a workspace may agree to: a new customer's 1 TB until $25 of storage has been paid for more than 30 days. */
async function mostBytes(db: Db, workspaceId: string): Promise<number> {
  const [row] = rowsOf<{ cents: string }>(await db.execute(sql`select coalesce(sum(cents - taken_cents), 0) as cents from storage_payments where workspace_id = ${workspaceId}::uuid and state = 'paid' and paid_at < now() - interval '30 days'`));
  return Number(row!.cents) >= monthlyCents(EXTRA_STORAGE.newBytes) ? EXTRA_STORAGE.mostBytes : EXTRA_STORAGE.newBytes;
}

/** Sets how much past its plan a workspace may store, by its cardholder. `signed` is asked for when that is more than now. */
export async function setStorageLimit(data: Data, env: CloudflareBindings, payer: Payer, bytes: number, signed: () => Promise<unknown>): Promise<void> {
  const { workspaceId, userId } = payer;
  if (bytes > (await agreedBytes(data.db, workspaceId) ?? 0)) await signed();
  await asCardholder(data, env, payer, {}, async (tx, customer) => {
    await lockStorage(tx, workspaceId);
    if (bytes > 0 && (!customer || await workspacePlan(tx, workspaceId) !== 'aero')) throw new V2Error(409, 'plan_required');
    if (bytes > 0 && !env.STRIPE_PRICE_STORAGE) throw new V2Error(503, 'billing_unavailable');
    if (bytes > 0 && await storageDisputed(tx, workspaceId)) throw new V2Error(409, 'payment_disputed');
    // One under way was for more than they agree to now.
    if (customer && bytes < (await agreedBytes(tx, workspaceId) ?? 0) && await paymentUnderWay(tx, workspaceId)) await endPayment(tx, stripeClient(env), workspaceId, customer);
    const most = await mostBytes(tx, workspaceId);
    if (bytes > most) throw new V2Error(409, 'limit_too_high', undefined, undefined, { most });
    await tx.insert(storageAccounts).values({ workspaceId, limitBytes: bytes, limitBy: userId }).onConflictDoUpdate({ target: storageAccounts.workspaceId, set: { limitBytes: bytes, limitBy: userId } });
    changed({ workspace: workspaceId });
  });
}

/** What of so many bytes is past the plan and paid for, as it stands: `settleStorage` without charging. */
export async function pastOfNow(db: Db, workspaceId: string, used: number): Promise<number> {
  const [account] = await db.select({ was: storageAccounts.pastBytes }).from(storageAccounts).where(eq(storageAccounts.workspaceId, workspaceId)).limit(1);
  return pastOf(await storageLimit(db, workspaceId), account?.was ?? 0)(used);
}

/** Extra storage as the workspace's owners see it. `payment`: one that isn't through, with where its cardholder can make it. */
export async function extraStorage(db: Db, env: CloudflareBindings, workspaceId: string, userId: string, used: number) {
  const [account] = await db.select().from(storageAccounts).where(eq(storageAccounts.workspaceId, workspaceId)).limit(1);
  const [limit, balance, open, most, disputed] = [await agreedBytes(db, workspaceId) ?? 0, await storageBalance(db, workspaceId), await paymentUnderWay(db, workspaceId), await mostBytes(db, workspaceId), await storageDisputed(db, workspaceId)];
  const past = pastOf(await storageLimit(db, workspaceId), account?.pastBytes ?? 0)(used - await cloudStored(db, workspaceId)), left = Math.max(0, balance - (account ? Math.floor(price(past, Math.max(0, Date.now() - account.meteredAt.getTime()) / 86_400_000)) : 0));
  return {
    limit, limitCents: monthlyCents(limit), stored: past, storedCents: monthlyCents(past), balanceCents: Math.round(left / NANO), most, centsPerGb: env.STRIPE_PRICE_STORAGE ? EXTRA_STORAGE.centsPerGb : null,
    paidUntil: past ? untilEmpty(left, past).toISOString() : null, disputed,
    payment: open?.state === 'open' && open.trouble ? { trouble: open.trouble, cents: open.cents, url: open.userId === userId ? open.url : null } : null,
  };
}
