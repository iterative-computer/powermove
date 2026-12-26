import { and, desc, eq, inArray, like } from 'drizzle-orm';
import { defineConfig, p } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { billingReversals, moderationLog, subscriptions } from '../../db/schema';
import { unscheduled } from '../../billing/change';
import { checkoutUrl, existingCustomer, portalUrl } from '../../billing/checkout';
import { idOf, invoiceSubscriptionId, stripeClient } from '../../billing/stripe';
import { V2Error } from '../../v2-error';
import { refundUnspent } from '../../billing/storage';
import { keepLonger } from '../../lapse';
import { UNKNOWN, accountOf, audit, callKey, workspaceInput } from '../visitor';

/* Billing workflows: read the account's invoices, hand over the Portal or a Checkout, and change the subscription
   through Stripe. Stripe's webhooks then update our records, so every write answers with what Stripe now says and
   the agent verifies with accountStatus. */

const LIVE = ['active', 'trialing', 'past_due', 'unpaid', 'paused'];

/** The workspace's live subscription (the one that decides its plan). */
async function liveSubscription(data: Data, workspaceId: string) {
  const [sub] = await data.db.select().from(subscriptions)
    .where(and(eq(subscriptions.workspaceId, workspaceId), inArray(subscriptions.status, LIVE)))
    .orderBy(desc(subscriptions.currentPeriodStart)).limit(1);
  return sub ?? null;
}

const iso = (seconds: number | null | undefined) => (seconds ? new Date(seconds * 1000).toISOString() : null);

/** A billing failure as fields: the code the cloud's own routes answer with. */
function failure(error: unknown): { ok: false; reason: string } {
  if (error instanceof V2Error) return { ok: false, reason: error.code };
  throw error;
}

export function billingTools(data: Data, env: CloudflareBindings, origin: string) {
  return defineConfig({
    tools: {
      billingHistory: {
        description: 'The signed-in customer’s recent Powermove invoices from Stripe: date, amount, currency, status (paid, open, void, uncollectible), whether it was refunded, and the hosted invoice link where they can view, download or pay it. Use it for receipts, charges they don’t recognise, or a failed payment.',
        risk: 'low',
        input: { workspace: workspaceInput, limit: p.number('How many recent invoices, 1 to 12. Default 6.').optional() },
        async execute({ workspace, limit }, context) {
          const account = await accountOf(data.db, context, workspace, true);
          if (!account) return UNKNOWN;
          const customer = await existingCustomer(data.db, account.workspaceId);
          if (!customer) return { known: true, hasBillingAccount: false, invoices: [] };
          const count = Math.min(12, Math.max(1, Math.round(limit ?? 6)));
          const listed = await stripeClient(env).invoices.list({ customer, limit: count });
          const ids = listed.data.map(invoice => invoice.id).filter((id): id is string => Boolean(id));
          const reversed = ids.length ? await data.db.select({ id: billingReversals.invoiceId, reason: billingReversals.reason }).from(billingReversals).where(inArray(billingReversals.invoiceId, ids)) : [];
          const reasons = new Map(reversed.map(row => [row.id, row.reason]));
          return {
            known: true,
            hasBillingAccount: true,
            invoices: listed.data.filter(invoice => idOf(invoice.customer) === customer).map(invoice => ({
              id: invoice.id,
              number: invoice.number ?? null,
              date: iso(invoice.created),
              amountDue: (invoice.amount_due ?? 0) / 100,
              amountPaid: (invoice.amount_paid ?? 0) / 100,
              currency: invoice.currency,
              status: invoice.status,
              reason: invoice.billing_reason ?? null,
              reversed: invoice.id ? reasons.get(invoice.id) ?? null : null,
              hostedInvoiceUrl: invoice.hosted_invoice_url ?? null,
            })),
          };
        },
      },
      billingPortalLink: {
        description: 'Create a Stripe Customer Portal link for the signed-in customer, where they update their card, see every invoice, change billing details or tax ID, and cancel or resume Aerolite. The link signs them in to their own billing, so offer it and get their yes first.',
        risk: 'medium',
        input: { workspace: workspaceInput },
        async execute({ workspace }, context) {
          const account = await accountOf(data.db, context, workspace);
          if (!account) return UNKNOWN;
          try {
            return { known: true, ok: true, url: await portalUrl(data, env, { workspaceId: account.workspaceId, userId: account.id }, origin) };
          } catch (error) { return { known: true, ...failure(error) }; }
        },
      },
      startCheckout: {
        description: 'Create a Stripe Checkout link to subscribe the signed-in customer to Aerolite ($9.99 a month, 1,000 credits a month), for someone who wants to subscribe or whose earlier checkout didn’t finish. Nothing is charged until they pay on Stripe’s page. reason has_plan means they already have a plan. Get their yes first.',
        risk: 'medium',
        input: {},
        async execute(_input, context) {
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          try {
            return { known: true, ok: true, plan: 'aerolite', url: await checkoutUrl(data, env, { workspaceId: account.workspaceId, userId: account.id }, 'aerolite', origin) };
          } catch (error) { return { known: true, ...failure(error) }; }
        },
      },
      resumeSubscription: {
        description: 'Undo a scheduled cancellation: Aerolite keeps renewing instead of ending at the period end. Only for a subscription that is set to cancel at period end. Get the customer’s yes first, then check accountStatus.',
        risk: 'medium',
        input: { workspace: workspaceInput },
        async execute({ workspace }, context) {
          const account = await accountOf(data.db, context, workspace, true);
          if (!account) return UNKNOWN;
          const sub = await liveSubscription(data, account.workspaceId);
          if (!sub) return { known: true, ok: false, reason: 'no_subscription' };
          const stripe = stripeClient(env);
          const current = await stripe.subscriptions.retrieve(sub.id);
          if (!current.cancel_at_period_end && current.cancel_at == null) return { known: true, ok: true, status: 'unchanged', cancelAtPeriodEnd: false };
          const updated = await stripe.subscriptions.update(sub.id, { cancel_at_period_end: false }, { idempotencyKey: callKey(context, 'median-resume') });
          return { known: true, ok: true, status: 'updated', cancelAtPeriodEnd: updated.cancel_at_period_end || updated.cancel_at != null, subscriptionStatus: updated.status };
        },
      },
      cancelSubscription: {
        description: 'Cancel the signed-in customer’s Aerolite at the end of the current period: they keep their plan and this period’s credits until then, and are not charged again. Nothing is refunded. A teammate approves this. Check accountStatus afterwards.',
        risk: 'high',
        input: { workspace: workspaceInput, reason: p.enum(['too_expensive', 'not_using', 'switching', 'problem', 'other'], 'Why they want to cancel, in one word.') },
        async execute({ workspace, reason }, context) {
          const account = await accountOf(data.db, context, workspace, true);
          if (!account) return UNKNOWN;
          const sub = await liveSubscription(data, account.workspaceId);
          if (!sub) return { known: true, ok: false, reason: 'no_subscription' };
          const stripe = stripeClient(env);
          const current = await stripe.subscriptions.retrieve(sub.id);
          if (current.cancel_at_period_end || current.cancel_at != null) return { known: true, ok: true, status: 'unchanged', cancelAtPeriodEnd: true };
          await unscheduled(stripe, sub.id);
          const updated = await stripe.subscriptions.update(sub.id, { cancel_at_period_end: true, cancellation_details: { comment: `support: ${reason}` } }, { idempotencyKey: callKey(context, 'median-cancel') });
          await audit(data.db, account.id, 'support_cancel_subscription', reason, context);
          return { known: true, ok: true, status: 'updated', cancelAtPeriodEnd: updated.cancel_at_period_end || updated.cancel_at != null, subscriptionStatus: updated.status };
        },
      },
      refundInvoice: {
        description: 'Refund one of the signed-in customer’s paid Powermove invoices through Stripe (id from billingHistory). A plan’s: in full, and that period’s credits are revoked. Extra storage’s: the part not used up; then no more is charged for storage until they set a limit again, and what is past the plan leaves the cloud after a week or more. It doesn’t cancel the plan: use cancelSubscription for that. A teammate approves this.',
        risk: 'high',
        input: { workspace: workspaceInput, invoiceId: p.string('The invoice id from billingHistory, like in_1Abc…') },
        async execute({ workspace, invoiceId }, context) {
          const account = await accountOf(data.db, context, workspace, true);
          if (!account) return UNKNOWN;
          const customer = await existingCustomer(data.db, account.workspaceId);
          if (!customer || !/^in_[A-Za-z0-9]+$/.test(invoiceId)) return { known: true, ok: false, reason: 'not_found' };
          const stripe = stripeClient(env);
          const invoice = await stripe.invoices.retrieve(invoiceId).catch(() => null);
          // Only this customer's own invoice, and only one of a subscription the Worker recorded for this account.
          if (!invoice || idOf(invoice.customer) !== customer) return { known: true, ok: false, reason: 'not_found' };
          const subscriptionId = invoiceSubscriptionId(invoice);
          const [owned] = subscriptionId ? await data.db.select({ id: subscriptions.id }).from(subscriptions).where(and(eq(subscriptions.id, subscriptionId), eq(subscriptions.workspaceId, account.workspaceId))).limit(1) : [];
          if (!owned && !invoice.metadata?.storage_payment) return { known: true, ok: false, reason: 'not_found' };
          const [reversed] = await data.db.select({ reason: billingReversals.reason }).from(billingReversals).where(eq(billingReversals.invoiceId, invoiceId)).limit(1);
          if (reversed) return { known: true, ok: false, reason: 'already_reversed', how: reversed.reason };
          if (invoice.status !== 'paid' || !(invoice.amount_paid > 0)) return { known: true, ok: false, reason: 'not_refundable', status: invoice.status, amountPaid: (invoice.amount_paid ?? 0) / 100 };
          callKey(context, 'median-refund');
          const payments = await stripe.invoicePayments.list({ invoice: invoiceId, limit: 10 });
          const intent = idOf(payments.data.find(payment => payment.payment?.payment_intent)?.payment?.payment_intent as string | { id: string } | undefined);
          if (!intent) return { known: true, ok: false, reason: 'no_payment' };
          const ask = (amount?: number) => stripe.refunds.create({ payment_intent: intent, ...(amount && { amount }), metadata: { invoice: invoiceId, source: 'support' } }, { idempotencyKey: `median-refund:${invoiceId}${amount ? `:${amount}` : ''}` });
          const refund = owned ? await ask() : await refundUnspent(data, account.workspaceId, invoiceId, ask);
          if (!refund || refund === 'used_up') return { known: true, ok: false, reason: refund ?? 'not_found' };
          await audit(data.db, account.id, 'support_refund_invoice', invoiceId, context);
          // charge.refunded reaches the webhook, which records the reversal and revokes the period's credits.
          return { known: true, ok: true, status: refund.status === 'succeeded' ? 'updated' : 'queued', refundId: refund.id, refundStatus: refund.status, amount: (refund.amount ?? invoice.amount_paid) / 100, currency: invoice.currency };
        },
      },
      keepFootageLonger: {
        description: 'Give the signed-in customer’s workspace more days before its footage leaves the cloud (accountStatus storage.footageLeaves says when, and why), for someone sorting out a payment or still downloading. What left in the last two days comes back. It costs them nothing and changes no plan. A teammate approves this.',
        risk: 'high',
        input: { workspace: workspaceInput, days: p.number('How many more days, 1 to 30.') },
        async execute({ workspace, days }, context) {
          if (!Number.isInteger(days) || days < 1 || days > 30) throw new Error('Give 1 to 30 whole days.');
          const account = await accountOf(data.db, context, workspace);
          if (!account) return UNKNOWN;
          const key = callKey(context, 'keep');
          // Once per call, however often it is sent.
          const [done] = await data.db.select({ id: moderationLog.id }).from(moderationLog).where(and(eq(moderationLog.userId, account.id), eq(moderationLog.action, 'support_keep_footage'), like(moderationLog.reason, `%/${key.slice('keep:'.length)})`))).limit(1);
          const until = done ? null : await keepLonger(data, env, account.workspaceId, days);
          if (until) await audit(data.db, account.id, 'support_keep_footage', `${days} more days for ${account.workspaceId}`, context);
          return done || until ? { known: true, ok: true, status: done ? 'unchanged' : 'updated', footageLeaves: until?.toISOString() ?? null } : { known: true, ok: false, reason: 'nothing_leaving' };
        },
      },
    },
  });
}
