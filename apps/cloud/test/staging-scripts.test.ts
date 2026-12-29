/* The scripts ask a database and a bucket whose they are before they do anything to them. They need a real Postgres
   (TEST_DATABASE_URL, as in the README); the buckets are a stand-in in this process. */
import { afterAll, beforeAll, expect, test } from 'bun:test';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { Client } from 'pg';
import { MARK_KEY } from '../src/mark';
import { startFakeStripe } from '../scripts/fake-stripe';
import { migrate } from '../scripts/lib/migrate';

const url = process.env.TEST_DATABASE_URL, real = test.skipIf(!url), at = (name: string) => Object.assign(new URL(url!), { pathname: `/${name}` }).toString();
const PRODUCTION = `prod_${process.pid}`, STAGING = `staging_${process.pid}`, keys = mkdtempSync(join(tmpdir(), 'keys-')), folder = join(keys, 'staging');
const buckets = new Map<string, Map<string, string>>();
const s3 = Bun.serve({
  port: 0, hostname: '127.0.0.1',
  async fetch(request) {
    const { pathname, searchParams } = new URL(request.url), [, name, ...rest] = pathname.split('/'), key = decodeURIComponent(rest.join('/')), bucket = buckets.get(name!) ?? new Map<string, string>();
    buckets.set(name!, bucket);
    if (!key) return new Response(`<?xml version="1.0"?><ListBucketResult><Name>${name}</Name><IsTruncated>false</IsTruncated>${[...bucket.keys()].slice(0, Number(searchParams.get('max-keys') ?? 1000)).map((one) => `<Contents><Key>${one}</Key><Size>1</Size></Contents>`).join('')}</ListBucketResult>`, { headers: { 'content-type': 'application/xml' } });
    if (request.method === 'PUT') { bucket.set(key, await request.text()); return new Response(null, { headers: { etag: '"x"' } }); }
    if (request.method === 'DELETE') { bucket.delete(key); return new Response(null, { status: 204 }); }
    return bucket.has(key) ? new Response(request.method === 'HEAD' ? null : bucket.get(key), { headers: { 'content-length': String(bucket.get(key)!.length) } }) : new Response(null, { status: 404 });
  },
});
const keep = (name: string, value: string) => { writeFileSync(join(folder, name), value, { mode: 0o600 }); };
async function run(script: string, env: Record<string, string> = {}, args: string[] = [], typed = '') {
  const { DATABASE_URL: _url, PM_ENVIRONMENT: _environment, ...inherited } = process.env;
  const child = Bun.spawn(['bun', resolve(import.meta.dir, `../scripts/${script}.ts`), ...args], { env: { ...inherited, PM_STAGING_SECRETS: folder, R2_ENDPOINT: `http://127.0.0.1:${s3.port}`, ...env }, stdin: new Blob([typed]), stdout: 'pipe', stderr: 'pipe' });
  const [out, err] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text()]);
  return { code: await child.exited, text: out + err };
}
const staging = { PM_ENVIRONMENT: 'staging' };
const ask = async (name: string, statement: string) => { const db = new Client({ connectionString: at(name) }); await db.connect(); try { return (await db.query(statement)).rows; } finally { await db.end(); } };
const people = (name: string) => ask(name, 'select count(*)::int as n from "user"').then(([row]) => row.n as number);

let admin: Client;
beforeAll(async () => {
  mkdirSync(folder);
  // Production's address is only ever compared with.
  writeFileSync(join(keys, 'cloud-database-url'), 'postgresql://x:y@ep-production-one-pooler.example.neon.tech/db');
  for (const [name, value] of [['stripe-account', 'acct_fake'], ['r2-access-key-id', 'x'], ['r2-secret-access-key', 'x'], ['host', 'example.workers.dev'], ['stripe.key', 'sk_test_x']] as const) keep(name, value);
  if (!url) return;
  admin = new Client({ connectionString: url });
  await admin.connect();
  for (const name of [PRODUCTION, STAGING]) await admin.query(`create database ${name}`);
  await migrate(at(PRODUCTION));
  await ask(PRODUCTION, `insert into "user" (id, name, email, email_verified) values ('a', 'A', 'a@example.com', true)`);
  keep('database-url', at(STAGING));
});
afterAll(async () => {
  s3.stop(true);
  rmSync(keys, { recursive: true });
  if (url) { for (const name of [PRODUCTION, STAGING]) await admin.query(`drop database if exists ${name} with (force)`); await admin.end(); }
});

real('a mark is made once, on what is empty; then no script told one environment touches the other’s', async () => {
  // Not marked yet: staging's scripts do nothing to it.
  expect((await run('migrate', staging)).text).toContain("not marked as staging's");
  // Pointed at production's by mistake, whoever does it.
  keep('database-url', at(PRODUCTION));
  await Promise.all(['staging-mark', 'migrate', 'billing-check', 'staging-reset'].map(async (script) => expect([script, (await run(script, staging, [], 'staging\n')).code]).toEqual([script, 1])));
  expect((await run('staging-billing', staging, ['a@example.com', 'renew'])).text).toContain("not marked as staging's");
  expect((await run('grant-admin', staging, ['a@example.com'])).text).toContain("not marked as staging's");
  expect((await ask(PRODUCTION, `select to_regclass('powermove_environment.mark') as mark`))[0].mark).toBeNull();
  expect(await people(PRODUCTION)).toBe(1);
  keep('database-url', at(STAGING));

  // Production's own server, by its direct or its pooled address, before anything connects to it; nor can it go unasked.
  for (const host of ['ep-production-one', 'EP-production-one-pooler']) {
    keep('database-url', `postgresql://x:y@${host}.example.neon.tech/db`);
    for (const script of ['staging-mark', 'migrate']) { const { code, text } = await run(script, staging); expect([script, code, text.includes("production's server"), text.includes('neon.tech')]).toEqual([script, 1, true, false]); }
  }
  keep('database-url', at(STAGING));
  renameSync(join(keys, 'cloud-database-url'), join(keys, 'away'));
  expect((await run('staging-mark', staging)).text).toContain('to compare with');
  renameSync(join(keys, 'away'), join(keys, 'cloud-database-url'));

  // A bucket that holds something is not a new one, and then nothing at all is marked.
  buckets.set('powermove-staging-media', new Map([['theirs', 'x']]));
  expect((await run('staging-mark', staging)).text).toContain("powermove-staging-media isn't empty");
  expect((await ask(STAGING, `select to_regclass('powermove_environment.mark') as mark`))[0].mark).toBeNull();
  buckets.get('powermove-staging-media')!.clear();
  expect((await run('staging-mark')).code).toBe(1);
  expect((await run('staging-mark', staging)).code).toBe(0);
  expect((await run('staging-mark', staging)).text).toContain('database: already');
  expect([...buckets.values()].every((bucket) => bucket.get(MARK_KEY) === 'staging')).toBe(true);

  // Told nothing, or production: staging's is refused, by every script that takes a database.
  const others: [script: string, args?: string[], env?: Record<string, string>][] = [['migrate'], ['billing-check'], ['grant-admin', ['a@example.com']], ['revoke-admin', ['a@example.com']], ['migrate-goodwill', [], { AERO_PRICING: readFileSync(resolve(import.meta.dir, 'fixtures/pricing.json'), 'utf8') }],
    ['lost-payments', [], { STRIPE_SECRET_KEY: 'sk_test_x', STRIPE_PRICE_AEROLITE: 'price_x' }], ['release-closure', [], { R2_ACCESS_KEY_ID: 'x', R2_SECRET_ACCESS_KEY: 'x' }]];
  for (const environment of [{}, { PM_ENVIRONMENT: 'production' }]) await Promise.all(others.map(async ([script, args, more]) => {
    const { code, text } = await run(script, { ...environment, ...more, DATABASE_URL: at(STAGING) } as Record<string, string>, args);
    expect([script, code !== 0, text.includes("staging's")]).toEqual([script, true, true]);
  }));
  // Staging's own is never the shell's.
  expect((await run('migrate', { ...staging, DATABASE_URL: at(PRODUCTION) })).text).toContain('unset DATABASE_URL');
  expect((await run('migrate', { PM_ENVIRONMENT: 'stagin' })).code).not.toBe(0);
  // And each works on its own.
  expect((await run('migrate', staging)).text).toContain('Up to date.');
  expect((await run('migrate', { DATABASE_URL: at(PRODUCTION) })).text).toContain('Up to date.');
}, 60_000);

real('a reset empties staging alone, when someone says so, and leaves the marks and the app’s updates', async () => {
  await ask(STAGING, `insert into "user" (id, name, email, email_verified) values ('b', 'B', 'b@example.com', true)`);
  for (const name of ['objects', 'media', 'updates']) buckets.get(`powermove-staging-${name}`)!.set('one', 'x');
  expect((await run('staging-reset', staging, [], 'yes\n')).code).toBe(1);
  expect(await people(STAGING)).toBe(1);
  // One bucket without a mark, and nothing is emptied.
  buckets.get('powermove-staging-icons')!.delete(MARK_KEY);
  expect((await run('staging-reset', staging, [], 'staging\n')).text).toContain('powermove-staging-icons is not marked');
  expect(await people(STAGING)).toBe(1);
  buckets.get('powermove-staging-icons')!.set(MARK_KEY, 'staging');
  const { code, text } = await run('staging-reset', staging, [], 'staging\n');
  expect([code, text.includes('database: empty')]).toEqual([0, true]);
  expect([await people(STAGING), await people(PRODUCTION)]).toEqual([0, 1]);
  expect([...buckets].map(([name, bucket]) => [name, [...bucket.keys()]])).toEqual([...buckets.keys()].map((name) => [name, name.endsWith('-updates') ? [MARK_KEY, 'one'] : [MARK_KEY]]));
  expect((await run('migrate', staging)).text).toContain('Up to date.');
}, 60_000);

test('stripe:setup sets the sandbox up once, and staging never takes a live key', async () => {
  const stripe = startFakeStripe({ deliver: async () => 200 }), env = { ...staging, STRIPE_API_BASE: stripe.url };
  try {
    for (const live of ['sk_live_x', 'rk_live_x']) {
      keep('stripe.key', live);
      expect((await run('stripe-setup', env)).text).toContain('sandbox key alone');
      expect((await run('stripe-setup', env, ['--live'])).code).toBe(1);
      expect((await run('stripe-setup', { STRIPE_API_BASE: stripe.url, STRIPE_SECRET_KEY: live })).text).toContain('A live key');
    }
    expect(stripe.calls).toEqual([]);
    // A test key of any other account's.
    keep('stripe.key', 'sk_test_x');
    keep('stripe-account', 'acct_other');
    expect((await run('stripe-setup', env)).text).toContain("another account's");
    expect(stripe.calls).toEqual(['GET /v1/account']);
    keep('stripe-account', 'acct_fake');
    const first = await run('stripe-setup', env);
    expect([first.code, first.text]).toEqual([0, expect.stringContaining('created: powermove_aero_monthly')]);
    const ids = readFileSync(join(folder, 'stripe.json'), 'utf8'), secret = readFileSync(join(folder, 'stripe-webhook.secret'), 'utf8');
    expect(Object.keys(JSON.parse(ids))).toEqual(['STRIPE_PRICE_AEROLITE', 'STRIPE_PRICE_AERO', 'STRIPE_PRICE_EXTRA_USAGE', 'STRIPE_PRICE_STORAGE', 'STRIPE_PORTAL']);
    expect(first.text).not.toContain(secret);
    const made = stripe.calls.length;
    expect((await run('stripe-setup', env)).code).toBe(0);
    expect(stripe.calls.slice(made).filter((call) => /^POST \/v1\/(products|prices|webhook_endpoints|billing_portal\/configurations|tax\/settings)$/.test(call))).toEqual([]);
    expect([readFileSync(join(folder, 'stripe.json'), 'utf8'), readFileSync(join(folder, 'stripe-webhook.secret'), 'utf8')]).toEqual([ids, secret]);
    // Its secret lost, the webhook is made again: there is one, never two.
    rmSync(join(folder, 'stripe-webhook.secret'));
    expect((await run('stripe-setup', env)).code).toBe(0);
    expect([readFileSync(join(folder, 'stripe-webhook.secret'), 'utf8') !== secret, stripe.calls.filter((call) => call.startsWith('DELETE /v1/webhook_endpoints/')).length]).toEqual([true, 1]);
    // A key others can read is not used.
    chmodSync(join(folder, 'stripe.key'), 0o644);
    expect((await run('stripe-setup', env)).text).toContain('can be read by others');
    chmodSync(join(folder, 'stripe.key'), 0o600);
  } finally { await stripe.stop(); }
  // It asks for every event the Worker acts on.
  const handled = [...readFileSync(resolve(import.meta.dir, '../src/billing/webhook.ts'), 'utf8').matchAll(/^ {4}case '([a-z_.]+)':/gm)].map(([, name]) => name!);
  const asked = /EVENTS = \[([^\]]*)\]/.exec(readFileSync(resolve(import.meta.dir, '../scripts/stripe-setup.ts'), 'utf8'))![1]!;
  expect(handled.length).toBeGreaterThan(10);
  expect(handled.filter((name) => !asked.includes(`'${name}'`))).toEqual([]);
}, 60_000);
