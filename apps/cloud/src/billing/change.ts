/* Changing the plan a workspace pays for, by its cardholder. Moving up is charged now and starts a new period today: Stripe
   credits what is left of the old one on the same invoice, the new period has its plan's whole credits, and what was left of
   the old period's ends with it. Moving down, and cancelling, wait for the period's end.

   The exact amount is Stripe's own answer, sealed with who asked. Stripe starts a new period only from this moment, never
   from the one it was asked about, and what is left of the old one is worth a cent less every 45 minutes or so. So Stripe is
   asked again right before the change, which is made for the amount that was shown or not at all. */
import type Stripe from 'stripe';
import { eq } from 'drizzle-orm';
import type { Data, Db } from '../db/client';
import { subscriptions } from '../db/schema';
import { seal, unseal } from '../sealed';
import { usage } from '../storage';
import { V2Error } from '../v2-error';
import { asCardholder, type Payer } from './cardholder';
import { priceFor } from './checkout';
import { currentSubscription, publicStatus } from './ledger';
import { isForSale, isPlanId, planById, type PlanId } from './plans';
import { idOf, stripeClient } from './stripe';
import { requireFits } from './workspace-plan';

const QUOTE_MS = 15 * 60_000;
/** `to`: the plan from then on, or null to end it. */
interface Quote { workspaceId: string; userId: string; subscription: string; to: PlanId; at: number; cents: number; expires: number }

type Sub = NonNullable<Awaited<ReturnType<typeof currentSubscription>>> & { plan: PlanId };
async function paidSubscription(db: Db, workspaceId: string): Promise<Sub> {
  const sub = await currentSubscription(db, workspaceId), status = sub ? publicStatus(sub.status) : null;
  if (!sub || !isPlanId(sub.plan) || (status !== 'active' && status !== 'past_due')) throw new V2Error(409, 'plan_required');
  return { ...sub, plan: sub.plan };
}
const isUp = (from: PlanId, to: PlanId) => planById(to).priceCents > planById(from).priceCents;
/** A new period from now on the other plan, with what is left of this one credited on the invoice that pays for it. */
const move = async (env: CloudflareBindings, subscription: string, to: PlanId) => ({
  items: [{ id: (await stripeClient(env).subscriptions.retrieve(subscription)).items.data[0]!.id, price: priceFor(env, planById(to)) }], billing_cycle_anchor: { type: 'now' as const }, proration_behavior: 'always_invoice' as const,
});

/** What a change costs and does, before anyone says yes to it. */
export async function planQuote(data: Data, env: CloudflareBindings, payer: Payer, to: PlanId | null) {
  return asCardholder(data, env, payer, { suspended: true }, async (tx, customer) => {
    await requireFits(tx, payer.workspaceId, to);
    const sub = await paidSubscription(tx, payer.workspaceId), limit = to ? planById(to).includes.storageBytes : 0;
    const what = { plan: to, monthlyCents: to ? planById(to).priceCents : 0, credits: to ? planById(to).credits : 0, storage: { used: (await usage(tx, payer.workspaceId)).used, limit } };
    if (!to || !isUp(sub.plan, to)) return { ...what, when: 'period_end' as const, at: sub.currentPeriodEnd.toISOString(), dueCents: 0, creditedCents: 0, taxCents: 0, quote: null };
    if (publicStatus(sub.status) !== 'active') throw new V2Error(409, 'payment_failed');
    if (!isForSale(env, to)) throw new V2Error(400, 'invalid_plan');
    const at = Math.floor(Date.now() / 1000), invoice = await previewOf(env, customer!, sub.id, to);
    const due = { cents: invoice.amount_due, tax: invoice.total - invoice.subtotal, credited: -invoice.lines.data.reduce((sum, line) => sum + Math.min(0, line.amount), 0) };
    const quote = await seal(env, 'plan', { workspaceId: payer.workspaceId, userId: payer.userId, subscription: sub.id, to, at, cents: due.cents, expires: Date.now() + QUOTE_MS } satisfies Quote);
    return { ...what, when: 'now' as const, at: new Date(at * 1000).toISOString(), dueCents: due.cents, creditedCents: due.credited, taxCents: due.tax, quote };
  });
}

async function previewOf(env: CloudflareBindings, customer: string, subscription: string, to: PlanId): Promise<Stripe.Invoice> {
  try { return await stripeClient(env).invoices.createPreview({ customer, subscription, subscription_details: await move(env, subscription, to) }); } catch (error) {
    // Its period ended, or it was moved already. Said, since it could be how we ask.
    if ((error as Stripe.errors.StripeError).type === 'StripeInvalidRequestError') { console.error('billing: no preview of a plan', (error as Error).message); throw new V2Error(409, 'changed'); }
    throw error;
  }
}

/** The quote a yes was for: its own workspace's, person's and plan's, still good. */
export async function quoted(env: CloudflareBindings, payer: Payer, to: PlanId, token: string | undefined): Promise<Quote> {
  const quote = await unseal(env, 'plan', token) as Quote | null;
  if (!quote || quote.workspaceId !== payer.workspaceId || quote.userId !== payer.userId || quote.to !== to || quote.expires < Date.now()) throw new V2Error(409, 'changed');
  return quote;
}

/** Moves up, for exactly what the quote says. `confirm`: the payment didn't go through by itself, and the plan stays as it
    was until it is made on Stripe's page; Stripe gives up on it after 23 hours. */
export async function moveUp(data: Data, env: CloudflareBindings, payer: Payer, quote: Quote): Promise<{ state: 'done' } | { state: 'confirm'; url: string }> {
  return asCardholder(data, env, payer, {}, async (tx, customer) => {
    const sub = await paidSubscription(tx, payer.workspaceId);
    if (sub.id !== quote.subscription || !isUp(sub.plan, quote.to) || publicStatus(sub.status) !== 'active' || quote.at * 1000 < Math.floor(sub.currentPeriodStart.getTime() / 1000) * 1000) throw new V2Error(409, 'changed');
    const stripe = stripeClient(env);
    // An hour more used, another discount or another tax is another amount.
    if ((await previewOf(env, customer!, sub.id, quote.to)).amount_due !== quote.cents) throw new V2Error(409, 'changed');
    const changed = await stripe.subscriptions.update(sub.id, {
      ...await move(env, sub.id, quote.to), payment_behavior: 'pending_if_incomplete', cancel_at_period_end: false, expand: ['latest_invoice'],
    }, { idempotencyKey: `plan:${sub.id}:${quote.to}:${quote.at}` });
    if (!changed.pending_update) return { state: 'done' };
    const url = (changed.latest_invoice as Stripe.Invoice | null)?.hosted_invoice_url;
    if (!url) throw new V2Error(502, 'billing_unavailable');
    return { state: 'confirm', url };
  });
}

/** Moves down to `to`, or ends the plan (null), when its period does; asked for the plan it is on, it stays on it. Each
    undoes the one before. Ending it is never stopped, by a failed payment or a suspension. */
export async function atPeriodEnd(data: Data, env: CloudflareBindings, payer: Payer, to: PlanId | null): Promise<void> {
  await asCardholder(data, env, payer, { suspended: true }, async (tx) => {
    const sub = await paidSubscription(tx, payer.workspaceId);
    if (to && isUp(sub.plan, to)) throw new V2Error(409, 'changed');
    await requireFits(tx, payer.workspaceId, to);
    if (to && to !== sub.plan && !isForSale(env, to)) throw new V2Error(400, 'invalid_plan');
    if (to && to !== sub.plan && publicStatus(sub.status) !== 'active') throw new V2Error(409, 'payment_failed');
    const before = (await stripeClient(env).subscriptions.retrieve(sub.id)).cancel_at_period_end ? null : isPlanId(sub.nextPlan) ? sub.nextPlan : sub.plan;
    try { await arrange(env, sub, to); } catch (error) {
      // Half of it may be done. What they chose before stays, above all an end: nobody is charged for a plan they ended.
      await arrange(env, sub, before).catch((again) => console.error('billing: the end of a plan is not as it was chosen', sub.id, (again as Error).name));
      throw error;
    }
    await tx.update(subscriptions).set({ nextPlan: to && to !== sub.plan ? to : null }).where(eq(subscriptions.id, sub.id));
  });
}
/** A subscription that does nothing else when its period ends: Stripe lets nobody end one, or keep it, while it has a schedule. */
export async function unscheduled(stripe: Stripe, id: string): Promise<Stripe.Subscription> {
  const sub = await stripe.subscriptions.retrieve(id), schedule = idOf(sub.schedule as string | { id: string } | null);
  if (schedule) await stripe.subscriptionSchedules.release(schedule);
  return sub;
}
/** Has Stripe do that when the period ends, whatever it was to do until now. */
async function arrange(env: CloudflareBindings, sub: Sub, to: PlanId | null): Promise<void> {
  const stripe = stripeClient(env), now = await unscheduled(stripe, sub.id);
  if (now.cancel_at_period_end !== (to === null)) await stripe.subscriptions.update(sub.id, { cancel_at_period_end: to === null });
  if (to && to !== sub.plan) {
    const made = await stripe.subscriptionSchedules.create({ from_subscription: sub.id }), [phase] = made.phases;
    const discounts = (phase!.discounts ?? []).flatMap(({ coupon, discount, promotion_code }) => discount ? { discount: idOf(discount)! } : coupon ? { coupon: idOf(coupon)! } : promotion_code ? { promotion_code: idOf(promotion_code)! } : []);
    const kept = { ...(discounts.length && { discounts }), proration_behavior: 'none' as const };
    // The smaller plan's part is over in a minute, and with it the schedule. The plan goes on by itself, and can be changed.
    await stripe.subscriptionSchedules.update(made.id, {
      end_behavior: 'release', proration_behavior: 'none',
      phases: [{ ...kept, items: [{ price: idOf(phase!.items[0]!.price)!, quantity: 1 }], start_date: phase!.start_date, end_date: phase!.end_date }, { ...kept, items: [{ price: priceFor(env, planById(to)), quantity: 1 }], start_date: phase!.end_date, end_date: phase!.end_date + 60 }],
    });
  }
}
