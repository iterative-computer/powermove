/* Production's and staging's wrangler configs, held against each other: the same bindings and vars, and nothing shared. The
   suite asks (test/staging-config.test.ts), and so does every staging deploy of the config it is about to use. */
import type { Config } from './environment';

/** What one of them has and the other doesn't, on purpose. One that isn't so any more is a problem too. */
export const ONLY_STAGING = ['UPDATES', 'STRIPE_PRICE_AERO', 'STRIPE_PRICE_STORAGE', 'STRIPE_PORTAL', 'STORAGE_REMOVAL', 'COMMIT', 'BUILD', 'DEPLOYED_AT'];
export const ONLY_PRODUCTION: string[] = [];
/** Settings that say how, not which: these may be the same in both. */
const SAME = ['TURNSTILE_ENABLED', 'TURNSTILE_CLEARANCE_DAYS', 'STORAGE_REMOVAL', 'AERO_GLOBAL_DAILY_USD', 'EMAIL_DAILY_LIMIT'];
/** Parts of a config that name nothing of the account's. Anything else is an identifier until it is written here. */
const NEUTRAL = ['$schema', 'main', 'workers_dev', 'preview_urls', 'compatibility_date', 'compatibility_flags', 'alias', 'account_id', 'observability', 'triggers', 'placement', 'durable_objects', 'migrations', 'assets', 'build', 'env'];

type Named = { [key: string]: unknown };
/** Every binding by its name, and what it leads to. */
function bindings(config: Config): Map<string, unknown> {
  const all = new Map<string, unknown>(Object.entries(config.vars ?? {}));
  const add = (list: unknown, name: string) => { for (const { [name]: binding, ...rest } of (list as Named[] | undefined) ?? []) all.set(String(binding), rest); };
  add(config.r2_buckets, 'binding'); add(config.services, 'binding'); add(config.send_email, 'name');
  add((config.unsafe as { bindings?: Named[] } | undefined)?.bindings, 'name'); add((config.durable_objects as { bindings?: Named[] } | undefined)?.bindings, 'name');
  if (config.assets) all.set(String((config.assets as Named).binding), {});
  return all;
}
/** Every value of a part that isn't about how it works: numbers of a limit and types say that. */
function values(part: unknown, at = ''): string[] {
  if (part == null || typeof part === 'boolean' || typeof part === 'number') return [];
  if (typeof part === 'string') return ['type', 'binding', 'simple'].includes(at) || part === '' ? [] : [part];
  if (Array.isArray(part)) return part.flatMap((one) => values(one, at));
  return Object.entries(part as Named).flatMap(([key, value]) => key === 'name' && 'type' in (part as Named) || key === 'name' && 'allowed_sender_addresses' in (part as Named) ? [] : values(value, key));
}
const KNOWN = ['name', 'r2_buckets', 'services', 'send_email', 'unsafe', 'vars', 'routes'];

export function differences(production: Config, staging: Config): string[] {
  const problems: string[] = [], theirs = bindings(production), ours = bindings(staging);
  for (const name of theirs.keys()) if (!ours.has(name) && !ONLY_PRODUCTION.includes(name)) problems.push(`${name} is in production's config and not in staging's`);
  for (const name of ours.keys()) if (!theirs.has(name) && !ONLY_STAGING.includes(name)) problems.push(`${name} is in staging's config and not in production's`);
  // What a Durable Object is made of has no name in the account but its Worker's.
  for (const part of ['compatibility_date', 'compatibility_flags', 'main', 'durable_objects', 'migrations'] as const) if (JSON.stringify(production[part]) !== JSON.stringify(staging[part])) problems.push(`${part} differs`);
  for (const config of [production, staging]) for (const part of Object.keys(config)) if (!NEUTRAL.includes(part) && !KNOWN.includes(part)) problems.push(`${part} is new here: say in compare-configs.ts whether it names anything of the account's`);

  const named = (config: Config) => KNOWN.flatMap((part) => part === 'vars'
    ? Object.entries(config.vars ?? {}).filter(([name, value]) => value && !SAME.includes(name)).map(([, value]) => value) : values(config[part]));
  const taken = new Set(named(production).map((one) => one.toLowerCase()));
  for (const one of named(staging)) if (taken.has(one.toLowerCase())) problems.push(`"${one}" is production's too`);
  // Nor any address of production's, inside a longer value: its domain is only ever a sender's.
  const text = JSON.stringify({ ...staging, send_email: undefined, vars: { ...staging.vars, EMAIL_FROM: undefined } }).toLowerCase();
  for (const domain of ['trypowermove.com']) if (text.includes(domain)) problems.push(`staging's config names ${domain}`);
  for (const { bucket_name: bucket } of staging.r2_buckets ?? []) if (!bucket.startsWith('powermove-staging-')) problems.push(`the bucket ${bucket} isn't named as staging's`);
  if (!staging.name.endsWith('-staging')) problems.push(`the Worker ${staging.name} isn't named as staging's`);
  if (staging.routes || staging.route) problems.push('staging has a route');
  return problems;
}
