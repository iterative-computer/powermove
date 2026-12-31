/* Which environment a script works on. `PM_ENVIRONMENT=staging` is staging: its keys come from a folder on this Mac and from
   nowhere else, never from what the shell happens to have. Without it a script is production's (or a local stack's), given
   DATABASE_URL and the rest by hand as before. Either way the database and the buckets are asked whose they are first
   (src/mark.ts), and a script told one environment never touches the other's. */
import { existsSync, readFileSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
import { S3Client } from 'bun';
import { Client } from 'pg';
import type Stripe from 'stripe';
import { stripeClient } from '../../src/billing/stripe';
import { databaseMark, MARK, MARK_KEY } from '../../src/mark';
import { isLoopback } from '../../src/loopback';

export const cloud = resolve(import.meta.dir, '../..');
export const staging = process.env.PM_ENVIRONMENT === 'staging';
if (process.env.PM_ENVIRONMENT && !staging && process.env.PM_ENVIRONMENT !== 'production') throw new Error('PM_ENVIRONMENT is staging or production.');

/* Staging's folder: one file a value, readable by this user only. */
export const folder = process.env.PM_STAGING_SECRETS ?? resolve(homedir(), 'Developer/pm-durable/secrets/staging');
/** One value of staging's, or null when its file isn't there. */
export function kept(name: string): string | null {
  const file = resolve(folder, name);
  if (!existsSync(file)) return null;
  if (statSync(file).mode & 0o077) throw new Error(`${file} can be read by others: chmod 600 it.`);
  return readFileSync(file, 'utf8').trim() || null;
}
export function key(name: string): string {
  const value = kept(name);
  if (!value) throw new Error(`Staging needs ${resolve(folder, name)}.`);
  return value;
}
export function onlyStaging(): void {
  if (!staging) throw new Error('This is for staging alone: PM_ENVIRONMENT=staging.');
}

/** The server a database is on: Neon has one address for it direct and one pooled. */
export const serverOf = (url: string) => new URL(url).host.toLowerCase().replace(/^([^.]+)-pooler\./, '$1.');
/** Throws when staging's database is on production's server. Its address is in the folder above, and is only compared with. */
export function notProductions(url: string): void {
  const file = resolve(folder, '../cloud-database-url');
  if (!existsSync(file)) throw new Error(`Production's database address isn't in ${file} to compare with. Nothing was done.`);
  if (serverOf(readFileSync(file, 'utf8').trim()) === serverOf(url)) throw new Error('Staging\'s database-url is on production\'s server. Nothing was done.');
}
/** Throws unless the database is this environment's. */
export async function checkDatabase(url: string): Promise<void> {
  if (staging) notProductions(url);
  const client = new Client({ connectionString: url });
  await client.connect();
  try {
    const mark = await databaseMark(async (statement) => (await client.query(statement)).rows);
    if (mark === (staging ? MARK : null)) return;
    throw new Error(staging ? 'This database is not marked as staging\'s. Nothing was done.' : `This database is ${mark}'s, and this script was not told so (PM_ENVIRONMENT=staging). Nothing was done.`);
  } finally { await client.end(); }
}
/** This environment's database, asked whose it is; null when DATABASE_URL isn't set. */
export async function database(): Promise<string | null> {
  const given = process.env.DATABASE_URL;
  if (staging && given) throw new Error(`Staging's database is the one in ${resolve(folder, 'database-url')}: unset DATABASE_URL.`);
  const url = staging ? key('database-url') : given;
  if (!url) return null;
  await checkDatabase(url);
  return url;
}

export interface Config { name: string; account_id: string; vars: Record<string, string>; r2_buckets?: { binding: string; bucket_name: string }[]; [key: string]: unknown }
export const configOf = (file: string): Config => Bun.JSONC.parse(readFileSync(resolve(cloud, file), 'utf8')) as Config;
export const STAGING_CONFIG = 'wrangler.staging.jsonc';

/** One of staging's buckets, over R2's S3 interface, with a key that opens staging's buckets only. */
export function stagingBucket(binding: string): { name: string; client: S3Client } {
  const config = configOf(STAGING_CONFIG), name = config.r2_buckets!.find((one) => one.binding === binding)?.bucket_name;
  if (!name?.startsWith('powermove-staging-')) throw new Error(`${binding} is not one of staging's buckets.`);
  const local = process.env.R2_ENDPOINT;
  if (local && !isLoopback(new URL(local))) throw new Error('R2_ENDPOINT is for a stand-in on this machine.');
  return { name, client: new S3Client({ endpoint: local ?? `https://${config.account_id}.r2.cloudflarestorage.com`, region: 'auto', bucket: name, accessKeyId: key('r2-access-key-id'), secretAccessKey: key('r2-secret-access-key') }) };
}
export async function bucketMark(client: S3Client): Promise<string | null> {
  const file = client.file(MARK_KEY);
  return await file.exists() ? (await file.text()).trim() : null;
}
export async function checkBucket(name: string, client: S3Client): Promise<void> {
  const mark = await bucketMark(client);
  if (mark !== (staging ? MARK : null)) throw new Error(staging ? `The bucket ${name} is not marked as staging's. Nothing was done.` : `The bucket ${name} is ${mark}'s, and this script was not told so. Nothing was done.`);
}
export const stagingBuckets = () => configOf(STAGING_CONFIG).r2_buckets!.map(({ binding }) => stagingBucket(binding));

/** Staging's Stripe, by its key alone: a sandbox's, and the account staging's folder names. */
export async function stagingStripe(): Promise<Stripe> {
  const secret = key('stripe.key'), account = key('stripe-account');
  if (!/^(sk|rk)_test_/.test(secret)) throw new Error('Staging takes a sandbox key alone (sk_test_…). Nothing was done.');
  const stripe = stripeClient({ STRIPE_SECRET_KEY: secret, STRIPE_API_BASE: process.env.STRIPE_API_BASE } as CloudflareBindings);
  if ((await stripe.accounts.retrieveCurrent()).id !== account) throw new Error('stripe.key is another account\'s than the one in stripe-account. Nothing was done.');
  return stripe;
}

/** Staging's addresses on the account's workers.dev host, which its folder names (`something.workers.dev`). */
export function origins(): { app: string; admin: string; review: string } {
  const host = key('host');
  if (!/^[a-z0-9-]+\.workers\.dev$/.test(host)) throw new Error('The file "host" holds the account\'s workers.dev host, like name.workers.dev.');
  return { app: `https://powermove-cloud-staging.${host}`, admin: `https://powermove-admin-staging.${host}`, review: `https://powermove-review-staging.${host}` };
}
