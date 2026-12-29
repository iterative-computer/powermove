/* Creates the Powermove products and monthly prices in Stripe, once: a price is found by its lookup key and
   created only when missing, so re-running changes nothing. Prints the price ids for STRIPE_PRICE_AEROLITE and
   STRIPE_PRICE_AERO, and the one-time prices of an extra usage pack (STRIPE_PRICE_EXTRA_USAGE) and of extra storage
   (STRIPE_PRICE_STORAGE), which the Worker needs (it sells only by exact price id).

   STRIPE_SECRET_KEY=sk_test_… bun run stripe:setup            (a test-mode account)
   STRIPE_SECRET_KEY=… STRIPE_API_BASE=http://localhost:12111 bun run stripe:setup   (the local fake)
   A live key is refused unless --live is passed.

   PM_ENVIRONMENT=staging bun run stripe:setup   sets up staging's sandbox, whose key is in staging's folder: also the webhook,
   the Customer Portal and Stripe Tax, which production has from the dashboard. What the Worker needs of it is written into the
   same folder (stripe.json, stripe-webhook.secret). */
import { chmodSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { stripeClient } from '../src/billing/stripe';
import { EXTRA_STORAGE, PLANS } from '../src/billing/plans';
import { PACK } from '../src/billing/packs';
import { folder, kept, origins, staging, stagingStripe } from './lib/environment';

const key = process.env.STRIPE_SECRET_KEY ?? '';
if (!staging && !key) throw new Error('Set STRIPE_SECRET_KEY.');
if (!staging && /_live_/.test(key) && !process.argv.includes('--live')) throw new Error('A live key: pass --live to set up the live account.');
const ids: Record<string, string> = {}, said = (name: string, id: string, how: string) => { ids[name] = id; console.log(`${name}=${id}   (${how})`); };
const stripe = staging ? await stagingStripe() : stripeClient({ STRIPE_SECRET_KEY: key, STRIPE_API_BASE: process.env.STRIPE_API_BASE } as CloudflareBindings);

for (const plan of PLANS) {
  const existing = (await stripe.prices.list({ lookup_keys: [plan.lookupKey], active: true, limit: 1 })).data[0];
  if (existing) {
    said(plan.envPrice, existing.id, `exists: ${plan.lookupKey}`);
    continue;
  }
  const product = await stripe.products.create({ name: `Powermove ${plan.name}`, metadata: { plan: plan.id } }, { idempotencyKey: `powermove-product-${plan.lookupKey}` });
  const price = await stripe.prices.create({
    product: product.id, currency: 'usd', unit_amount: plan.priceCents, recurring: { interval: 'month' },
    lookup_key: plan.lookupKey, tax_behavior: 'exclusive', metadata: { plan: plan.id },
  }, { idempotencyKey: `powermove-price-${plan.lookupKey}` });
  said(plan.envPrice, price.id, `created: ${plan.lookupKey}`);
}

/** What is sold once, by its own price. */
const ONCE: { env: string; lookupKey: string; cents: number; name: string; metadata: Record<string, string> }[] = [
  { env: 'STRIPE_PRICE_EXTRA_USAGE', lookupKey: PACK.lookupKey, cents: PACK.priceCents, name: `Powermove extra usage: ${PACK.credits.toLocaleString('en-US')} credits`, metadata: { pack: 'extra_usage' } },
  { env: 'STRIPE_PRICE_STORAGE', lookupKey: EXTRA_STORAGE.lookupKey, cents: EXTRA_STORAGE.stepCents, name: 'Powermove extra storage', metadata: { storage: 'extra' } },
];
for (const { env, lookupKey, cents, name, metadata } of ONCE) {
  const existing = (await stripe.prices.list({ lookup_keys: [lookupKey], active: true, limit: 1 })).data[0];
  if (existing) { said(env, existing.id, `exists: ${lookupKey}`); continue; }
  const product = await stripe.products.create({ name, metadata }, { idempotencyKey: `powermove-product-${lookupKey}` });
  const price = await stripe.prices.create({ product: product.id, currency: 'usd', unit_amount: cents, lookup_key: lookupKey, tax_behavior: 'exclusive', metadata }, { idempotencyKey: `powermove-price-${lookupKey}` });
  said(env, price.id, `created: ${lookupKey}`);
}

/** What the Worker listens to (src/billing/webhook.ts). */
export const EVENTS = [
  'checkout.session.completed', 'checkout.session.async_payment_succeeded', 'checkout.session.expired',
  'customer.subscription.created', 'customer.subscription.updated', 'customer.subscription.deleted',
  'invoice.paid', 'invoice.payment_failed', 'invoice.payment_action_required', 'invoice.voided', 'invoice.marked_uncollectible',
  'charge.refunded', 'charge.dispute.created', 'charge.dispute.closed',
] as const;
if (staging) {
  const keep = (name: string, value: string) => { const file = resolve(folder, name); writeFileSync(file, value, { mode: 0o600 }); chmodSync(file, 0o600); };
  const url = `${origins().app}/v2/stripe/webhook`, SECRET = 'stripe-webhook.secret';
  const there = (await stripe.webhookEndpoints.list({ limit: 100 })).data.filter((endpoint) => endpoint.url === url);
  // Its signing secret is said once, when it is made: without it here, that one is no use to anyone.
  const [current] = kept(SECRET) ? there : [];
  for (const old of there) if (old !== current) await stripe.webhookEndpoints.del(old.id);
  if (current) await stripe.webhookEndpoints.update(current.id, { enabled_events: [...EVENTS], disabled: false });
  else keep(SECRET, (await stripe.webhookEndpoints.create({ url, enabled_events: [...EVENTS], metadata: { powermove: 'staging' } })).secret!);
  console.log(`webhook ${current ? 'exists' : `created, its secret is in ${SECRET}`}: ${url}`);

  const portal = (await stripe.billingPortal.configurations.list({ active: true, limit: 100 })).data.find((one) => one.metadata?.powermove === 'staging');
  const made = portal ?? await stripe.billingPortal.configurations.create({
    metadata: { powermove: 'staging' }, business_profile: { headline: 'Powermove Staging' },
    // As production's: the plan is changed in the app, and here it only ends, when its period does.
    features: { invoice_history: { enabled: true }, payment_method_update: { enabled: true }, customer_update: { enabled: true, allowed_updates: ['email', 'name', 'address', 'tax_id'] }, subscription_cancel: { enabled: true, mode: 'at_period_end' } },
  });
  said('STRIPE_PORTAL', made.id, portal ? 'exists' : 'created');

  // Checkout works tax out, which needs an address to be from. Any will do in a sandbox.
  if ((await stripe.tax.settings.retrieve()).status !== 'active') {
    await stripe.tax.settings.update({ defaults: { tax_behavior: 'exclusive', tax_code: 'txcd_10103001' }, head_office: { address: { country: 'US', state: 'CA', city: 'South San Francisco', postal_code: '94080', line1: '354 Oyster Point Blvd' } } });
    console.log('tax: an address was set');
  }
  keep('stripe.json', `${JSON.stringify(ids, null, 2)}\n`);
}
