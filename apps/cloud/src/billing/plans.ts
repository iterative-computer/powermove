/* The plans the website lists (apps/www/src/lib/Pricing.svelte). Free is the absence of a plan: no credits.
   `forSale`: offered and bought now. Aero isn't yet (owner, 2026-11-26); its subscriptions, if any, still resolve. */
import { isStaging } from '../production';

export type PlanId = 'aerolite' | 'aero';
/** `lookupKey` is only what stripe-setup names the price it creates; the Worker never resolves a plan by it. */
export interface Plan { id: PlanId; name: string; priceCents: number; credits: number; lookupKey: string; envPrice: 'STRIPE_PRICE_AEROLITE' | 'STRIPE_PRICE_AERO'; forSale: boolean; includes: Includes }
/** What a plan lets a workspace do in the cloud: share its projects with guests, have members, sync its Library
    between Macs, send videos to clients by review links, and hold this many bytes. Joining someone's project as a guest needs no plan. */
export interface Includes { guests: boolean; members: boolean; librarySync: boolean; reviewLinks: boolean; storageBytes: number }
const GB = 1e9;
export const PLANS: readonly Plan[] = [
  { id: 'aerolite', name: 'Aerolite', priceCents: 999, credits: 1000, lookupKey: 'powermove_aerolite_monthly', envPrice: 'STRIPE_PRICE_AEROLITE', forSale: true, includes: { guests: true, members: false, librarySync: true, reviewLinks: false, storageBytes: 10 * GB } },
  { id: 'aero', name: 'Aero', priceCents: 1999, credits: 2000, lookupKey: 'powermove_aero_monthly', envPrice: 'STRIPE_PRICE_AERO', forSale: false, includes: { guests: true, members: true, librarySync: true, reviewLinks: true, storageBytes: 250 * GB } },
];
/** More storage than Aero includes, prepaid: this many cents for a GB stored for 30 days, paid in steps of at least $5. A new
    customer may add 1 TB; past 10 TB they talk to us. */
export const EXTRA_STORAGE = { centsPerGb: 2.5, stepCents: 500, lookupKey: 'powermove_storage_500', newBytes: 1000 * GB, mostBytes: 10_000 * GB } as const;
export const isPlanId = (value: unknown): value is PlanId => PLANS.some(plan => plan.id === value);
/** What is offered and bought: staging sells every plan, as it will be. */
export const plansForSale = (env: CloudflareBindings) => PLANS.filter(plan => plan.forSale || isStaging(env));
export const isForSale = (env: CloudflareBindings, value: unknown): value is PlanId => plansForSale(env).some(plan => plan.id === value);
export const planById = (id: PlanId): Plan => PLANS.find(plan => plan.id === id)!;

/** The plan a Stripe price sells: only by the exact price id configured for it (STRIPE_PRICE_*). Lookup keys and
    metadata are anyone's to set on a price in the account, so they never decide a plan. */
export function planForPrice(env: CloudflareBindings, price: { id: string } | string): Plan | null {
  const id = typeof price === 'string' ? price : price.id;
  return PLANS.find(plan => env[plan.envPrice] !== undefined && env[plan.envPrice] !== '' && env[plan.envPrice] === id) ?? null;
}
