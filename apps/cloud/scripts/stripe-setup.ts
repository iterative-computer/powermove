/* Creates the Powermove products and monthly prices in Stripe, once: a price is found by its lookup key and
   created only when missing, so re-running changes nothing. Prints the price ids for STRIPE_PRICE_AEROLITE and
   STRIPE_PRICE_AERO, and the one-time prices of an extra usage pack (STRIPE_PRICE_EXTRA_USAGE) and of extra storage
   (STRIPE_PRICE_STORAGE), which the Worker needs (it sells only by exact price id).

   STRIPE_SECRET_KEY=sk_test_… bun run stripe:setup            (a test-mode account)
   STRIPE_SECRET_KEY=… STRIPE_API_BASE=http://localhost:12111 bun run stripe:setup   (the local fake)
   A live key is refused unless --live is passed. */
import { stripeClient } from '../src/billing/stripe';
import { EXTRA_STORAGE, PLANS } from '../src/billing/plans';
import { PACK } from '../src/billing/packs';

const key = process.env.STRIPE_SECRET_KEY;
if (!key) throw new Error('Set STRIPE_SECRET_KEY.');
if (key.startsWith('sk_live_') && !process.argv.includes('--live')) throw new Error('A live key: pass --live to set up the live account.');
const stripe = stripeClient({ STRIPE_SECRET_KEY: key, STRIPE_API_BASE: process.env.STRIPE_API_BASE } as CloudflareBindings);

for (const plan of PLANS) {
  const existing = (await stripe.prices.list({ lookup_keys: [plan.lookupKey], active: true, limit: 1 })).data[0];
  if (existing) {
    console.log(`${plan.envPrice}=${existing.id}   (exists: ${plan.lookupKey})`);
    continue;
  }
  const product = await stripe.products.create({ name: `Powermove ${plan.name}`, metadata: { plan: plan.id } }, { idempotencyKey: `powermove-product-${plan.lookupKey}` });
  const price = await stripe.prices.create({
    product: product.id, currency: 'usd', unit_amount: plan.priceCents, recurring: { interval: 'month' },
    lookup_key: plan.lookupKey, tax_behavior: 'exclusive', metadata: { plan: plan.id },
  }, { idempotencyKey: `powermove-price-${plan.lookupKey}` });
  console.log(`${plan.envPrice}=${price.id}   (created: ${plan.lookupKey})`);
}

/** What is sold once, by its own price. */
const ONCE: { env: string; lookupKey: string; cents: number; name: string; metadata: Record<string, string> }[] = [
  { env: 'STRIPE_PRICE_EXTRA_USAGE', lookupKey: PACK.lookupKey, cents: PACK.priceCents, name: `Powermove extra usage: ${PACK.credits.toLocaleString('en-US')} credits`, metadata: { pack: 'extra_usage' } },
  { env: 'STRIPE_PRICE_STORAGE', lookupKey: EXTRA_STORAGE.lookupKey, cents: EXTRA_STORAGE.stepCents, name: 'Powermove extra storage', metadata: { storage: 'extra' } },
];
for (const { env, lookupKey, cents, name, metadata } of ONCE) {
  const existing = (await stripe.prices.list({ lookup_keys: [lookupKey], active: true, limit: 1 })).data[0];
  if (existing) { console.log(`${env}=${existing.id}   (exists: ${lookupKey})`); continue; }
  const product = await stripe.products.create({ name, metadata }, { idempotencyKey: `powermove-product-${lookupKey}` });
  const price = await stripe.prices.create({ product: product.id, currency: 'usd', unit_amount: cents, lookup_key: lookupKey, tax_behavior: 'exclusive', metadata }, { idempotencyKey: `powermove-price-${lookupKey}` });
  console.log(`${env}=${price.id}   (created: ${lookupKey})`);
}
