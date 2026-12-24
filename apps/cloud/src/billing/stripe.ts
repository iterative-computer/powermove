import Stripe from 'stripe';
import { isLoopback } from '../loopback';
import { V2Error } from '../v2-error';

/** The Stripe client. `STRIPE_API_BASE` points it at the local fake and is honoured only on a loopback host,
    so a misconfigured deployment can't send the secret key anywhere but Stripe. */
export function stripeClient(env: CloudflareBindings): Stripe {
  if (!env.STRIPE_SECRET_KEY) throw new V2Error(503, 'billing_unavailable');
  const base = env.STRIPE_API_BASE ? new URL(env.STRIPE_API_BASE) : null;
  if (base && !isLoopback(base)) throw new V2Error(503, 'billing_unavailable');
  return new Stripe(env.STRIPE_SECRET_KEY, {
    httpClient: Stripe.createFetchHttpClient(),
    maxNetworkRetries: 2,
    ...(base && { host: base.hostname, port: Number(base.port || 80), protocol: base.protocol === 'https:' ? 'https' : 'http' }),
  });
}

export async function verifiedEvent(env: CloudflareBindings, payload: string, signature: string | undefined): Promise<Stripe.Event> {
  if (!env.STRIPE_WEBHOOK_SECRET || !env.STRIPE_SECRET_KEY) throw new V2Error(503, 'billing_unavailable');
  if (!signature) throw new V2Error(400, 'invalid_signature');
  try {
    return await stripeClient(env).webhooks.constructEventAsync(payload, signature, env.STRIPE_WEBHOOK_SECRET, 300, Stripe.createSubtleCryptoProvider());
  } catch {
    throw new V2Error(400, 'invalid_signature');
  }
}

/** A subscription's period: its items carry it in current API versions, the subscription itself in older ones. */
export function subscriptionPeriod(sub: Stripe.Subscription): { start: Date; end: Date } {
  const legacy = sub as unknown as { current_period_start?: number; current_period_end?: number };
  const items = sub.items?.data ?? [];
  const start = Math.max(...items.map(item => item.current_period_start ?? 0), legacy.current_period_start ?? 0);
  const end = Math.max(...items.map(item => item.current_period_end ?? 0), legacy.current_period_end ?? 0);
  return { start: new Date(start * 1000), end: new Date(end * 1000) };
}

export function invoiceSubscriptionId(invoice: Stripe.Invoice): string | null {
  const fromParent = invoice.parent?.subscription_details?.subscription;
  const legacy = (invoice as unknown as { subscription?: string | { id: string } | null }).subscription;
  const value = fromParent ?? legacy ?? null;
  return typeof value === 'string' ? value : value?.id ?? null;
}

export const idOf = (value: string | { id: string } | null | undefined): string | null => typeof value === 'string' ? value : value?.id ?? null;

const ENDED = ['canceled', 'incomplete_expired'];
/** Closes a Checkout so that nobody can pay it from now on. True when it was paid first and its subscription is live;
    throws when Stripe can't say. */
export async function closeCheckout(stripe: Stripe, sessionId: string): Promise<boolean> {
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
/** As `closeCheckout`, for every Checkout a customer has open: true when any was paid first. */
export async function closeCheckouts(stripe: Stripe, customer: string): Promise<boolean> {
  let paid = false;
  for (const { id } of await stripe.checkout.sessions.list({ customer, status: 'open', limit: 100 }).autoPagingToArray({ limit: 1000 })) paid = await closeCheckout(stripe, id) || paid;
  return paid;
}
/** Nobody pays for more storage with a card that is going: what is open of it is voided. */
export async function voidStorageInvoices(stripe: Stripe, customer: string): Promise<void> {
  for (const invoice of await stripe.invoices.list({ customer, status: 'open', limit: 100 }).autoPagingToArray({ limit: 1000 })) if (invoice.metadata?.storage_payment) await stripe.invoices.voidInvoice(invoice.id!);
}
export const liveSubscriptions = async (stripe: Stripe, customer: string) =>
  (await stripe.subscriptions.list({ customer, status: 'all', limit: 100 }).autoPagingToArray({ limit: 1000 })).filter(sub => !ENDED.includes(sub.status));
