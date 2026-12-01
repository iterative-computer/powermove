/* Creates the Powermove products and monthly prices in Stripe, once: a price is found by its lookup key and
   created only when missing, so re-running changes nothing. Prints the price ids for STRIPE_PRICE_AEROLITE and
   STRIPE_PRICE_AERO, and the one-time extra usage pack price for STRIPE_PRICE_EXTRA_USAGE, which the Worker needs
   (it takes a plan or the pack only by its exact price id).

   STRIPE_SECRET_KEY=sk_test_… bun run stripe:setup            (a test-mode account)
   STRIPE_SECRET_KEY=… STRIPE_API_BASE=http://localhost:12111 bun run stripe:setup   (the local fake)
   A live key is refused unless --live is passed. */
import { stripeClient } from '../src/billing/stripe';
import { PLANS } from '../src/billing/plans';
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

{
  const existing = (await stripe.prices.list({ lookup_keys: [PACK.lookupKey], active: true, limit: 1 })).data[0];
  if (existing) console.log(`STRIPE_PRICE_EXTRA_USAGE=${existing.id}   (exists: ${PACK.lookupKey})`);
  else {
    const name = `Powermove extra usage: ${PACK.credits.toLocaleString('en-US')} credits`;
    const product = await stripe.products.create({ name, metadata: { pack: 'extra_usage' } }, { idempotencyKey: `powermove-product-${PACK.lookupKey}` });
    const price = await stripe.prices.create({
      product: product.id, currency: 'usd', unit_amount: PACK.priceCents, lookup_key: PACK.lookupKey, tax_behavior: 'exclusive', metadata: { pack: 'extra_usage' },
    }, { idempotencyKey: `powermove-price-${PACK.lookupKey}` });
    console.log(`STRIPE_PRICE_EXTRA_USAGE=${price.id}   (created: ${PACK.lookupKey})`);
  }
}
