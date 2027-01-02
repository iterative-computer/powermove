import { sql } from 'drizzle-orm';
import type { Context } from 'hono';
import { ApiError } from '@powermove/registry/wire';
import type { Db } from './db/client';
import { abuseCounters } from './db/schema';
import type { Env } from './env';

export type Scope = 'email_send_addr' | 'email_send_addr_day' | 'email_send_ip' | 'email_send_ip_day' | 'email_send_global' | 'email_lift_addr' | 'email_verify_ip' | 'email_verify_addr_ip' | 'email_verify_addr'
  | 'auth_start_ip' | 'exchange_ip' | 'handle_claim_user' | 'profile_patch_user' | 'publish_user_hour' | 'publish_user_day'
  | 'human_verify_ip' | 'human_result_ip' | 'upload_req_user' | 'missing_req_user' | 'report_ip' | 'report_repo_ip' | 'install_user' | 'admin_write_user'
  | 'billing_user' | 'aero_user' | 'transcribe_user' | 'support_ticket_user' | 'support_site_ip' | 'median_connect_ip' | 'objects_ip' | 'listing_patch_user'
  | 'workspace_create_user' | 'project_create_user' | 'invite_user' | 'invite_addr_day' | 'report_user' | 'person_key_user' | 'person_code_user' | 'person_try_user' | 'person_challenge_user' | 'render_user' | 'avatar_user' | 'picture_user' | 'name_user'
  | 'review_make_user' | 'review_send_user' | 'review_open_ip' | 'review_open_link' | 'review_enter_ip' | 'review_enter_link' | 'review_write_visitor' | 'review_write_ip' | 'review_answer_ip' | 'review_report_ip';
export interface Rule { scope: Scope; limit: number; windowSeconds: number }
export const RULES: Record<Scope, Omit<Rule, 'scope'>> = {
  human_verify_ip: { limit: 30, windowSeconds: 3600 },
  // The app and the admin panel ask for a check's result every 1.5 seconds while its page is open (five minutes at most).
  human_result_ip: { limit: 1200, windowSeconds: 3600 },
  email_send_addr: { limit: 3, windowSeconds: 900 },
  email_send_addr_day: { limit: 5, windowSeconds: 86400 },
  email_send_ip: { limit: 20, windowSeconds: 3600 },
  email_send_ip_day: { limit: 50, windowSeconds: 86400 },
  // A ceiling on what a flood can make us send; EMAIL_DAILY_LIMIT overrides it. A fifth is kept for addresses that have an
  // account: `newAddressLimit` is what the others may take.
  email_send_global: { limit: 5000, windowSeconds: 86400 },
  // Loops lifts 100 blocks in 30 days for all of us together: an address that is blocked again so soon doesn't get another.
  email_lift_addr: { limit: 1, windowSeconds: 30 * 86400 },
  // One caller's guesses at one address are few. The address's own ceiling, across callers, is far looser: a code
  // takes three guesses at most, so it only has to stop a flood.
  email_verify_addr_ip: { limit: 5, windowSeconds: 900 },
  email_verify_addr: { limit: 100, windowSeconds: 900 },
  email_verify_ip: { limit: 30, windowSeconds: 3600 },
  auth_start_ip: { limit: 30, windowSeconds: 3600 },
  exchange_ip: { limit: 30, windowSeconds: 3600 },
  handle_claim_user: { limit: 5, windowSeconds: 86400 },
  // Each edit may store a picture.
  profile_patch_user: { limit: 30, windowSeconds: 3600 },
  publish_user_hour: { limit: 20, windowSeconds: 3600 },
  publish_user_day: { limit: 100, windowSeconds: 86400 },
  upload_req_user: { limit: 600, windowSeconds: 3600 },
  missing_req_user: { limit: 600, windowSeconds: 3600 },
  report_ip: { limit: 10, windowSeconds: 3600 },
  report_repo_ip: { limit: 1, windowSeconds: 86400 },
  install_user: { limit: 600, windowSeconds: 3600 },
  admin_write_user: { limit: 300, windowSeconds: 3600 },
  billing_user: { limit: 30, windowSeconds: 3600 },
  aero_user: { limit: 60, windowSeconds: 60 },
  // Import transcribes a clip at a time, in the background: a burst of short clips stays well inside this.
  transcribe_user: { limit: 120, windowSeconds: 60 },
  support_ticket_user: { limit: 30, windowSeconds: 3600 },
  support_site_ip: { limit: 60, windowSeconds: 3600 },
  // Connecting the tools route with the key happens after a deploy: a few reads, by hand or by the check script.
  median_connect_ip: { limit: 20, windowSeconds: 3600 },
  // A release's objects read costs up to two R2 operations an object. Installs and updates read each release once, and
  // the CDN answers repeats of a public release, so an address that reads this many an hour is not installing.
  objects_ip: { limit: 1200, windowSeconds: 3600 },
  // Each edit of a listing may store an icon.
  listing_patch_user: { limit: 30, windowSeconds: 3600 },
  workspace_create_user: { limit: 10, windowSeconds: 86400 },
  project_create_user: { limit: 200, windowSeconds: 86400 },
  invite_user: { limit: 40, windowSeconds: 86400 },
  // Invite mails one address gets, whoever sends them.
  invite_addr_day: { limit: 5, windowSeconds: 86400 },
  report_user: { limit: 10, windowSeconds: 3600 },
  person_key_user: { limit: 20, windowSeconds: 86400 },
  // Codes that approve a Mac, and guesses at them: a code takes five.
  person_code_user: { limit: 5, windowSeconds: 86400 },
  person_try_user: { limit: 25, windowSeconds: 86400 },
  person_challenge_user: { limit: 300, windowSeconds: 3600 },
  render_user: { limit: 200, windowSeconds: 86400 },
  // Shuffling through the faces, too.
  avatar_user: { limit: 200, windowSeconds: 3600 },
  picture_user: { limit: 600, windowSeconds: 3600 },
  name_user: { limit: 30, windowSeconds: 3600 },
  review_make_user: { limit: 100, windowSeconds: 86400 },
  review_send_user: { limit: 300, windowSeconds: 86400 },
  // At one link, by one address or one visitor. A password has as few guesses from everywhere together: it may be short.
  review_open_ip: { limit: 10, windowSeconds: 900 },
  review_open_link: { limit: 60, windowSeconds: 3600 },
  review_enter_ip: { limit: 30, windowSeconds: 3600 },
  review_enter_link: { limit: 500, windowSeconds: 86400 },
  review_write_visitor: { limit: 120, windowSeconds: 600 },
  review_write_ip: { limit: 600, windowSeconds: 3600 },
  // At one link. Each answer tells everyone who reads it.
  review_answer_ip: { limit: 30, windowSeconds: 3600 },
  review_report_ip: { limit: 5, windowSeconds: 86400 },
};

/** The caller's address as limits key on it. One IPv6 host commonly holds a whole /64, so an IPv6 caller is its /64. */
export const clientIp = (c: Context<Env>): string => addressOf(c.req.header('cf-connecting-ip'));
export function addressOf(ip = 'unknown'): string {
  if (!ip.includes(':') || ip.includes('.')) return ip;
  const [head = '', tail] = ip.split('::');
  const left = head ? head.split(':') : [], right = tail ? tail.split(':') : [];
  const groups = tail === undefined ? left : [...left, ...Array<string>(Math.max(0, 8 - left.length - right.length)).fill('0'), ...right];
  return `${groups.slice(0, 4).map(group => parseInt(group, 16).toString(16)).join(':')}::/64`;
}
export function rateLimited(c: Context<Env>, retryAfterSeconds: number): never {
  c.header('Retry-After', String(retryAfterSeconds));
  throw new ApiError({ error: 'rate_limited' });
}

/** Counts one use of `key` in the scope's current window. An `amount` of 0 counts nothing: it only asks whether one
    more use would fit. */
export async function consume(db: Db, scope: Scope, key: string, now = new Date(), limitOverride?: number, amount: 0 | 1 = 1): Promise<
  { ok: true; remaining: number } | { ok: false; retryAfterSeconds: number }
> {
  const { windowSeconds } = RULES[scope];
  const limit = limitOverride ?? RULES[scope].limit;
  const hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(key))))
    .map(byte => byte.toString(16).padStart(2, '0')).join('').slice(0, 32);
  const windowStart = sql<Date>`to_timestamp(floor(extract(epoch from ${now.toISOString()}::timestamptz) / ${windowSeconds}) * ${windowSeconds})`;
  const [row] = await db.insert(abuseCounters).values({ scope, key: hash, windowStart, count: amount })
    .onConflictDoUpdate({ target: [abuseCounters.scope, abuseCounters.key, abuseCounters.windowStart],
      set: { count: sql`${abuseCounters.count} + ${amount}` } })
    .returning({ count: abuseCounters.count });
  const count = row!.count + 1 - amount;
  if (count <= limit) return { ok: true, remaining: limit - count };
  return { ok: false, retryAfterSeconds: Math.max(1, Math.ceil((windowSeconds * 1000 - (now.getTime() % (windowSeconds * 1000))) / 1000)) };
}

/** A scope's limit as this environment sets it. */
export function limitOf(env: CloudflareBindings, scope: Scope): number {
  if (scope === 'email_send_global') { const n = Number(env.EMAIL_DAILY_LIMIT); if (Number.isInteger(n) && n > 0) return n; }
  return RULES[scope].limit;
}

/** Of `total` messages a day, the most that go to addresses without an account (4,000 of 5,000). */
export const newAddressLimit = (total: number) => Math.floor(total * 4 / 5);

export async function enforce(c: Context<Env>, scope: Scope, key: string): Promise<void> {
  const result = await consume(c.var.data.db, scope, key, new Date(), limitOf(c.env, scope));
  if (!result.ok) rateLimited(c, result.retryAfterSeconds);
}

/** A code check's budgets: the caller's, then the caller's for this address, then the address's. In that order, a
    caller past its own budget never draws on the address's. */
export async function enforceVerify(c: Context<Env>, address: string): Promise<void> {
  await enforce(c, 'email_verify_ip', clientIp(c));
  await enforce(c, 'email_verify_addr_ip', `${address}|${clientIp(c)}`);
  await enforce(c, 'email_verify_addr', address);
}
