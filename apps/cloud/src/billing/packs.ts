/* Extra usage is bought in packs of credits that never expire, at the plan's rate (1 credit = $0.005): one Stripe
   price, 1,000 credits for $5, and Checkout lets the person take 1 to 20 of it (1,000 to 20,000 credits). The pack
   is sold only by its exact price id (STRIPE_PRICE_EXTRA_USAGE, set per environment, never in code); without one,
   extra usage isn't sold. */
export const PACK = { credits: 1000, priceCents: 500, lookupKey: 'powermove_extra_usage_1000', maxQuantity: 20 } as const;

const priceOf = (env: CloudflareBindings) => env.STRIPE_PRICE_EXTRA_USAGE || null;

/** The pack as the app shows it, or null when this environment doesn't sell it. */
export const packForSale = (env: CloudflareBindings) => priceOf(env) ? { credits: PACK.credits, priceCents: PACK.priceCents, maxQuantity: PACK.maxQuantity } : null;

/** The pack's configured price id, if any. */
export const packPrice = priceOf;

/** Whether a Stripe price is the pack: only its exact configured price id. */
export function isPackPrice(env: CloudflareBindings, price: { id: string } | string | null | undefined): boolean {
  const id = typeof price === 'string' ? price : price?.id;
  const configured = priceOf(env);
  return configured !== null && id === configured;
}
