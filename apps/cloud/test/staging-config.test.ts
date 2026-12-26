/* The two wrangler configs say the same things and share nothing, and no deploy starts by itself. */
import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { isDry, refuses } from '../scripts/deploy-guard';
import { differences, ONLY_PRODUCTION, ONLY_STAGING } from '../scripts/lib/compare-configs';
import { configOf, type Config } from '../scripts/lib/environment';
import { BUCKETS } from '../src/mark';
import { PRODUCTION } from '../src/production';

const production = configOf('wrangler.jsonc'), staging = configOf('wrangler.staging.jsonc');
const panel = configOf('../admin/wrangler.jsonc'), stagingPanel = configOf('../admin/wrangler.staging.jsonc');
const but = (config: Config, change: (config: any) => void) => { const copy = structuredClone(config); change(copy); return copy; };

test('staging has every binding and var production has, and shares nothing with it', () => {
  expect(differences(production, staging)).toEqual([]);
  expect(differences(panel, stagingPanel)).toEqual([]);
});

test('whatever is added to one config alone, or is the same in both, is found', () => {
  const found = (change: (config: any) => void, of = staging) => differences(production, but(of, change)).join('\n');
  expect(differences(but(production, (c) => { c.durable_objects.bindings.push({ name: 'ROOM', class_name: 'Room' }); }), staging).join()).toContain("ROOM is in production's config and not in staging's");
  expect(differences(but(production, (c) => { c.vars.NEW = 'x'; }), staging).join()).toContain('NEW is in production');
  expect(differences(but(production, (c) => { c.queues = { producers: [{ binding: 'Q', queue: 'q' }] }; }), staging).join()).toContain('queues is new here');
  expect(found((c) => { c.vars.EXTRA = 'x'; })).toContain("EXTRA is in staging's config and not in production's");
  expect(found((c) => { c.r2_buckets[0].bucket_name = 'powermove-objects'; })).toContain('"powermove-objects" is production');
  expect(found((c) => { c.unsafe.bindings[2].namespace_id = '3'; })).toContain('"3" is production');
  expect(found((c) => { c.name = 'powermove-cloud'; })).toContain('"powermove-cloud" is production');
  expect(found((c) => { c.vars.STRIPE_PRICE_AERO = production.vars.STRIPE_PRICE_AEROLITE; })).toContain('is production');
  expect(found((c) => { c.vars.TURNSTILE_SITE_KEY = production.vars.TURNSTILE_SITE_KEY; })).toContain('is production');
  expect(found((c) => { c.vars.APP_ORIGIN = 'https://cloud.trypowermove.com/'; })).toContain('names trypowermove.com');
  expect(found((c) => { c.vars.EMAIL_FROM = production.vars.EMAIL_FROM; })).toContain('is production');
  expect(found((c) => { c.send_email[0].allowed_sender_addresses.push('sign-in@trypowermove.com'); })).toContain('"sign-in@trypowermove.com" is production');
  expect(found((c) => { c.routes = [{ pattern: 'staging.example.com', custom_domain: true }]; })).toContain('staging has a route');
  expect(differences(panel, but(stagingPanel, (c) => { c.services[0].service = 'powermove-cloud'; })).join()).toContain('"powermove-cloud" is production');
});

test('what is meant to be in one of them alone still is', () => {
  const names = (config: Config) => JSON.stringify(config);
  for (const name of ONLY_STAGING) expect([name, names(staging).includes(`"${name}"`), names(production).includes(`"${name}"`)]).toEqual([name, true, false]);
  for (const name of ONLY_PRODUCTION) expect([name, names(staging).includes(`"${name}"`), names(production).includes(`"${name}"`)]).toEqual([name, false, true]);
});

test('numbers and names that are the account’s are used once', () => {
  const ids = [production, staging].flatMap((config) => (config.unsafe as { bindings: { namespace_id: string }[] }).bindings.map((one) => one.namespace_id));
  expect(new Set(ids).size).toBe(ids.length);
  const buckets = [production, staging].flatMap((config) => config.r2_buckets!.map((one) => one.bucket_name));
  expect(new Set(buckets).size).toBe(buckets.length);
});

test('the Worker knows production’s values and all of the buckets', () => {
  const prices = Object.entries(production.vars).filter(([name]) => name.startsWith('STRIPE_PRICE_')).map(([, id]) => id);
  expect<readonly string[]>(PRODUCTION.prices).toEqual(prices);
  expect<string>(PRODUCTION.turnstileSiteKey).toBe(production.vars.TURNSTILE_SITE_KEY!);
  expect(new Set<string>(BUCKETS)).toEqual(new Set([production, staging].flatMap((config) => config.r2_buckets!.map((one) => one.binding))));
});

test('every config that deploys runs the guard, for itself', () => {
  for (const [config, target] of [[production, 'production'], [panel, 'production'], [staging, 'staging'], [stagingPanel, 'staging']] as const) {
    expect((config.build as { command: string }).command).toMatch(new RegExp(`scripts/deploy-guard\\.ts ${target}$`));
  }
  for (const file of ['../package.json', '../../admin/package.json']) {
    const { scripts } = JSON.parse(readFileSync(resolve(import.meta.dir, file), 'utf8')) as { scripts: Record<string, string> };
    for (const [name, script] of Object.entries(scripts)) if (/wrangler deploy(?!.*--dry-run)/.test(script)) expect(name).toBe('deploy:production');
  }
});

test('production is deployed only when asked for by name, from a clean commit on main; trying it out is always fine', () => {
  const tree = { clean: true, onMain: true, pushed: true }, main = () => tree, real = () => 'node wrangler deploy';
  expect(refuses('production', 'deploy', 'production', real, main)).toBeNull();
  expect(refuses('production', 'dev', undefined, real, main)).toBeNull();
  expect(refuses('production', 'deploy', undefined, () => 'node wrangler deploy --dry-run --outdir dist', main)).toBeNull();
  for (const [asked, line, at] of [[undefined, real, main], ['staging', real, main], ['1', real, main], ['production', real, () => ({ ...tree, clean: false })], ['production', real, () => ({ ...tree, onMain: false })],
    ['production', () => 'node wrangler deploy --name other', main], ['production', () => 'node wrangler deploy --env x', main], [undefined, () => 'node wrangler deploy --dry-run false', main], [undefined, () => 'node wrangler deploy --dry-run=false', main],
    [undefined, () => 'node wrangler deploy --message try --dry-run it', main], [undefined, () => '', main]] as const) expect(refuses('production', 'deploy', asked, line, at)).not.toBeNull();
  expect(refuses('production', undefined, undefined, real, main)).not.toBeNull();
  expect(refuses('production', 'versions upload', undefined, () => 'node wrangler versions upload', main)).not.toBeNull();
  expect(refuses('staging', 'deploy', 'staging', real, () => ({ ...tree, onMain: false }))).toBeNull();
  expect(refuses('staging', 'deploy', 'staging', () => 'node wrangler deploy --config wrangler.staging.jsonc --name powermove-cloud', main)).not.toBeNull();
  expect(refuses('staging', 'deploy', 'production', real, main)).not.toBeNull();
  expect(refuses('staging', 'deploy', 'staging', real, () => ({ ...tree, pushed: false }))).not.toBeNull();
  expect(isDry('node wrangler deploy --dry-run')).toBe(true);
});
