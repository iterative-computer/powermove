/* What a deployed Worker must and must not have, by its `ENVIRONMENT`: `production` (wrangler.jsonc), `staging`
   (wrangler.staging.jsonc), or `development` for local stacks (.dev.vars). Production and staging share nothing, and each
   refuses to serve with anything of the other's. What can only be seen by asking the database and the buckets is in
   mark.ts. Names only, never values. */
import { isLoopback } from './loopback';

/** Development-only settings: each one sends mail to a log, trusts a local identity provider, database, Stripe, Loops or
    model provider, or lets a script deliver one-time codes. */
export const DEVELOPMENT_ONLY = ['DEV_LOG_OTP', 'OTP_SENDER', 'GOOGLE_DISCOVERY_URL', 'LOCAL_POSTGRES', 'STRIPE_API_BASE', 'LOOPS_API_BASE', 'AERO_OPENAI_BASE_URL', 'AERO_ANTHROPIC_BASE_URL', 'ELEVENLABS_BASE_URL'] as const;
/** Settings only staging has. */
export const STAGING_ONLY = ['STAGING_PEOPLE', 'UPDATE_KEY', 'STRIPE_PORTAL'] as const;
/** Settings production can't run without. */
export const REQUIRED = ['BETTER_AUTH_SECRET', 'TURNSTILE_SITE_KEY', 'TURNSTILE_SECRET_KEY', 'STRIPE_SECRET_KEY', 'STRIPE_WEBHOOK_SECRET', 'STRIPE_PRICE_AEROLITE', 'LOOPS_API_KEY', 'LOOPS_CODE_TEMPLATE', 'LOOPS_MESSAGE_TEMPLATE'] as const;
/** Settings staging can't run without. Without a Stripe or provider key, what needs it says so and the rest works. */
const REQUIRED_STAGING = ['APP_ORIGIN', 'BETTER_AUTH_SECRET', 'STAGING_PEOPLE'] as const;
/** Product telemetry and support are production's: neither has a staging. */
const NEVER_STAGING = ['POSTHOG_KEY', 'POSTHOG_LOCAL', 'MEDIAN_KEY'] as const;
/** What wrangler.jsonc gives production and staging must never hold (test/staging-config.test.ts keeps this in step). */
export const PRODUCTION = {
  domain: 'trypowermove.com',
  prices: ['price_1UgIimRoSgKdCfjDZKQ3a3Yc', 'price_1UhgWQRoSgKdCfjD93lnD0zj'],
  turnstileSiteKey: '0x4AAAAAAFEFmLgsfY1Hnm3q',
} as const;
/** The most Aero may cost staging in a day. */
export const STAGING_DAILY_USD = 5;
/** Cloudflare's published Turnstile test keys (always pass): never live keys. */
const TEST_TURNSTILE = /^[123]x0{20,}/;
const isLiveStripe = (key: unknown) => typeof key === 'string' && /^(sk|rk)_live_/.test(key);
const isTestStripe = (key: unknown) => typeof key === 'string' && /^(sk|rk)_test_/.test(key);

export const isStaging = (env: CloudflareBindings) => env.ENVIRONMENT === 'staging';

/** Why this environment must not serve; nothing for a development one. */
export function productionProblems(env: CloudflareBindings): string[] {
  if (env.ENVIRONMENT !== 'production' && !isStaging(env)) return [];
  const raw = env as unknown as Record<string, unknown>, set = (name: string) => raw[name] !== undefined && raw[name] !== '';
  const problems: string[] = [], refuse = (names: readonly string[]) => { for (const name of names) if (set(name)) problems.push(`${name} set`); };
  const require = (names: readonly string[]) => { for (const name of names) if (typeof raw[name] !== 'string' || raw[name] === '') problems.push(`${name} missing`); };
  // A staging on this machine, for trying staging itself, runs on the local stand-ins. Nothing deployed answers there.
  const local = isStaging(env) && URL.canParse(env.APP_ORIGIN) && isLoopback(new URL(env.APP_ORIGIN));
  if (!local) {
    refuse(DEVELOPMENT_ONLY);
    for (const name of ['TURNSTILE_SITE_KEY', 'TURNSTILE_SECRET_KEY'] as const) if (typeof raw[name] === 'string' && TEST_TURNSTILE.test(raw[name] as string)) problems.push(`${name} is a test key`);
    if (env.TURNSTILE_ENABLED !== '1') problems.push('TURNSTILE_ENABLED off');
  }
  if (!isStaging(env)) {
    require(REQUIRED);
    refuse(STAGING_ONLY);
    if (set('STRIPE_SECRET_KEY') && !isLiveStripe(env.STRIPE_SECRET_KEY)) problems.push('STRIPE_SECRET_KEY not live');
    return problems;
  }
  require(REQUIRED_STAGING);
  if (!local) require(['TURNSTILE_SITE_KEY', 'TURNSTILE_SECRET_KEY', 'LOOPS_API_KEY', 'LOOPS_CODE_TEMPLATE', 'LOOPS_MESSAGE_TEMPLATE']);
  refuse(NEVER_STAGING);
  if (set('STRIPE_SECRET_KEY') && !isTestStripe(env.STRIPE_SECRET_KEY)) problems.push('STRIPE_SECRET_KEY not a test key');
  if (env.TURNSTILE_SITE_KEY === PRODUCTION.turnstileSiteKey) problems.push("TURNSTILE_SITE_KEY is production's");
  for (const [name, value] of Object.entries(raw)) {
    if (typeof value !== 'string') continue;
    if (name.startsWith('STRIPE_PRICE_') && PRODUCTION.prices.some((price) => price === value)) problems.push(`${name} is live`);
    if (value.toLowerCase().includes(PRODUCTION.domain)) problems.push(`${name} names production`);
  }
  const daily = Number(env.AERO_GLOBAL_DAILY_USD || NaN);
  if (!(daily >= 0 && daily <= STAGING_DAILY_USD)) problems.push(`AERO_GLOBAL_DAILY_USD over ${STAGING_DAILY_USD}`);
  return problems;
}
