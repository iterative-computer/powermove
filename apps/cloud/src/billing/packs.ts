/* Extra usage packs: one-time purchases of credits that never expire, at the plan's rate (1 credit = $0.005). A pack
   is sold only by the exact price id configured for it (STRIPE_PRICE_EXTRA_*, set per environment, never in code);
   a pack with no configured price isn't offered. */
export type PackId = 'extra_1000' | 'extra_2000' | 'extra_5000';
export interface Pack { id: PackId; credits: number; priceCents: number; lookupKey: string; envPrice: 'STRIPE_PRICE_EXTRA_1000' | 'STRIPE_PRICE_EXTRA_2000' | 'STRIPE_PRICE_EXTRA_5000' }
export const PACKS: readonly Pack[] = [
  { id: 'extra_1000', credits: 1000, priceCents: 500, lookupKey: 'powermove_extra_1000', envPrice: 'STRIPE_PRICE_EXTRA_1000' },
  { id: 'extra_2000', credits: 2000, priceCents: 1000, lookupKey: 'powermove_extra_2000', envPrice: 'STRIPE_PRICE_EXTRA_2000' },
  { id: 'extra_5000', credits: 5000, priceCents: 2500, lookupKey: 'powermove_extra_5000', envPrice: 'STRIPE_PRICE_EXTRA_5000' },
];

const configured = (env: CloudflareBindings, pack: Pack) => env[pack.envPrice] !== undefined && env[pack.envPrice] !== '';

/** The packs this environment sells, as the app lists them. */
export const packsForSale = (env: CloudflareBindings) => PACKS.filter(pack => configured(env, pack)).map(({ id, credits, priceCents }) => ({ id, credits, priceCents }));

export const packById = (env: CloudflareBindings, id: unknown): Pack | null => PACKS.find(pack => pack.id === id && configured(env, pack)) ?? null;

/** The pack a Stripe price sells: only by its exact configured price id. */
export function packForPrice(env: CloudflareBindings, price: { id: string } | string | null | undefined): Pack | null {
  const id = typeof price === 'string' ? price : price?.id;
  return id ? PACKS.find(pack => configured(env, pack) && env[pack.envPrice] === id) ?? null : null;
}
