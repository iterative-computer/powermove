/* Deploys staging's cloud, the page of its review links and its admin panel. Run by scripts/staging at the top of the repository, which also builds the app.

   PM_ENVIRONMENT=staging bun scripts/staging-deploy.ts [--check]     --check stops before anything is changed

   Everything is looked at before anything is changed: that the config shares nothing with production's, that the settings are
   ones the Worker will serve with, and that the database and every bucket are marked as staging's. Then the database is
   migrated, the Worker deployed and asked what it is. A migration works with the Worker that is still serving, so
   stopping halfway leaves staging as it was. */
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parsePricing } from '../src/aero/pricing';
import { productionProblems } from '../src/production';
import { checkBucket, checkDatabase, cloud, configOf, kept, key, onlyStaging, origins, serverOf, STAGING_CONFIG, stagingBuckets, stagingStripe } from './lib/environment';
import { differences } from './lib/compare-configs';
import { migrate } from './lib/migrate';

onlyStaging();
const admin = resolve(cloud, '../admin'), review = resolve(cloud, '../review');
const git = (...args: string[]) => Bun.spawnSync(['git', ...args], { cwd: cloud }).stdout.toString().trim();
const commit = git('rev-parse', 'HEAD'), build = git('rev-list', '--count', 'HEAD');

/* The Worker's secrets, each from its file. Those without one stay unset, and what needs them says so. */
const SECRETS = {
  DATABASE_URL: 'database-url-pooled', BETTER_AUTH_SECRET: 'better-auth.secret', STAGING_PEOPLE: 'people', UPDATE_KEY: 'update.key', TURNSTILE_SECRET_KEY: 'turnstile-secret.key',
  LOOPS_API_KEY: 'loops.key', STRIPE_SECRET_KEY: 'stripe.key', STRIPE_WEBHOOK_SECRET: 'stripe-webhook.secret',
  OPENAI_API_KEY: 'openai.key', ANTHROPIC_API_KEY: 'anthropic.key', ELEVENLABS_API_KEY: 'elevenlabs.key', AERO_PRICING: 'aero-pricing.json',
  GOOGLE_CLIENT_ID: 'google-client-id', GOOGLE_CLIENT_SECRET: 'google-client.secret',
};
const secrets = Object.fromEntries(Object.entries(SECRETS).flatMap(([name, file]) => { const value = ['DATABASE_URL', 'BETTER_AUTH_SECRET', 'STAGING_PEOPLE', 'UPDATE_KEY', 'TURNSTILE_SECRET_KEY'].includes(name) ? key(file) : kept(file); return value ? [[name, value]] : []; }));
const { app, admin: panel, review: page } = origins();
const filled: Record<string, string> = {
  APP_ORIGIN: app, ADMIN_ORIGIN: panel, REVIEW_ORIGIN: page, TURNSTILE_SITE_KEY: key('turnstile-site.key'), COMMIT: commit, BUILD: build, DEPLOYED_AT: new Date().toISOString(),
  ...JSON.parse(kept('stripe.json') ?? '{}') as Record<string, string>, ...JSON.parse(kept('loops.json') ?? '{}') as Record<string, string>,
};
const config = configOf(STAGING_CONFIG);
for (const name of Object.keys(filled)) if (config.vars[name] !== '') throw new Error(`${name} isn't a var ${STAGING_CONFIG} leaves to be filled in.`);
const resolved = { ...config, vars: { ...config.vars, ...filled } }, panelConfig = configOf('../admin/wrangler.staging.jsonc'), pageConfig = configOf('../review/wrangler.staging.jsonc');

const problems = [
  ...differences(configOf('wrangler.jsonc'), resolved),
  ...differences(configOf('../admin/wrangler.jsonc'), { ...panelConfig, vars: { API_ORIGIN: app } }).map((one) => `admin: ${one}`),
  ...differences(configOf('../review/wrangler.jsonc'), { ...pageConfig, vars: { ORIGIN: page } }).map((one) => `review: ${one}`),
  ...productionProblems({ ...resolved.vars, ...secrets } as unknown as CloudflareBindings),
  ...(secrets.AERO_PRICING && !parsePricing(secrets.AERO_PRICING) ? ['aero-pricing.json can\'t be read'] : []),
];
if (problems.length) { console.error(`Not deployed:\n${problems.map((one) => `  ${one}`).join('\n')}`); process.exit(1); }
const direct = key('database-url');
if (serverOf(direct) !== serverOf(secrets.DATABASE_URL!) || new URL(direct).pathname !== new URL(secrets.DATABASE_URL!).pathname) throw new Error('database-url and database-url-pooled are two databases. Nothing was done.');
await checkDatabase(direct);
if (secrets.STRIPE_SECRET_KEY) await stagingStripe();
for (const { name, client } of stagingBuckets()) await checkBucket(name, client);
console.log('The config shares nothing with production\'s, and the database and buckets are staging\'s.');
for (const name of Object.keys(SECRETS)) if (!secrets[name]) console.log(`  without ${name}`);
if (process.argv.includes('--check')) process.exit(0);

await migrate(direct, { log: ({ migration }) => console.log(`  ${migration}`) });
const token = key('cloudflare'), work = mkdtempSync(join(tmpdir(), 'staging-'));
const run = async (cwd: string, ...command: string[]) => {
  const { CLOUDFLARE_API_KEY: _key, CLOUDFLARE_EMAIL: _email, ...env } = process.env;
  const child = Bun.spawn(command, { cwd, env: { ...env, PM_DEPLOY: 'staging', CLOUDFLARE_API_TOKEN: token, CLOUDFLARE_ACCOUNT_ID: config.account_id }, stdout: 'inherit', stderr: 'inherit' });
  if (await child.exited !== 0) throw new Error(`${command.slice(0, 3).join(' ')} failed: what was deployed before is still serving.`);
};
try {
  const file = join(work, 'secrets.json');
  writeFileSync(file, JSON.stringify(secrets), { mode: 0o600 });
  await run(cloud, 'node_modules/.bin/wrangler', 'deploy', '--config', STAGING_CONFIG, '--secrets-file', file, ...Object.entries(filled).flatMap(([name, value]) => ['--var', `${name}:${value}`]));
} finally { rmSync(work, { recursive: true, force: true }); }

/** Asks until the deploy has reached here. */
async function until(what: string, ask: () => Promise<boolean>): Promise<void> {
  for (let i = 0; i < 30; i++) { if (await ask().catch(() => false)) { console.log(`ok   ${what}`); return; } await Bun.sleep(2000); }
  throw new Error(`Deployed, but: ${what} doesn't hold.`);
}
await until('it runs this commit', async () => (await (await fetch(`${app}/v1/version`)).json() as { commit: string }).commit === commit);
await until('it serves from its database and buckets', async () => (await fetch(`${app}/v1/store/extensions`)).status === 200);
await until('it is closed to everyone else', async () => (await fetch(`${app}/v1/me`)).status === 401);
await run(review, 'bun', 'run', 'build');
await run(review, join(cloud, 'node_modules/.bin/wrangler'), 'deploy', '--config', 'wrangler.staging.jsonc', '--var', `ORIGIN:${page}`);
await until('the page of review links asks it', async () => (await fetch(`${page}/api/${'a'.repeat(22)}`)).status === 404);
await run(admin, 'bun', 'run', 'build');
await run(admin, 'node_modules/.bin/wrangler', 'deploy', '--config', 'wrangler.staging.jsonc', '--var', `API_ORIGIN:${app}`);
console.log(`\nStaging's cloud is ${commit.slice(0, 7)} (${build}): ${app}\nIts review links: ${page}\nIts admin panel: ${panel}`);
