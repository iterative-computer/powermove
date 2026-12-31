/* The two wrangler configs say the same things and share nothing, and no deploy starts by itself. */
import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { PRODUCTION as LIVE, refuses } from '../scripts/deploy-guard';
import { differences, ONLY_PRODUCTION, ONLY_STAGING } from '../scripts/lib/compare-configs';
import { configOf, type Config } from '../scripts/lib/environment';
import { STAGING } from '../scripts/staging-guard';
import { BUCKETS } from '../src/mark';
import { PRODUCTION } from '../src/production';

const production = configOf('wrangler.jsonc'), staging = configOf('wrangler.staging.jsonc');
const panel = configOf('../admin/wrangler.jsonc'), stagingPanel = configOf('../admin/wrangler.staging.jsonc');
const page = configOf('../review/wrangler.jsonc'), stagingPage = configOf('../review/wrangler.staging.jsonc');
const but = (config: Config, change: (config: any) => void) => { const copy = structuredClone(config); change(copy); return copy; };

test('staging has every binding and var production has, and shares nothing with it', () => {
  expect(differences(production, staging)).toEqual([]);
  expect(differences(panel, stagingPanel)).toEqual([]);
  expect(differences(page, stagingPage)).toEqual([]);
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
  // The same templates would mean that trying one out on staging changes the mail everyone gets.
  expect(differences(but(production, (c) => { c.vars.LOOPS_CODE_TEMPLATE = 'tpl'; }), but(staging, (c) => { c.vars.LOOPS_CODE_TEMPLATE = 'tpl'; })).join()).toContain('"tpl" is production');
  expect(found((c) => { c.routes = [{ pattern: 'staging.example.com', custom_domain: true }]; })).toContain('staging has a route');
  expect(differences(panel, but(stagingPanel, (c) => { c.services[0].service = 'powermove-cloud'; })).join()).toContain('"powermove-cloud" is production');
  expect(differences(page, but(stagingPage, (c) => { c.r2_buckets[0].bucket_name = 'powermove-reviews'; })).join()).toContain('"powermove-reviews" is production');
});

test('the page of review links has nothing of the cloud’s but what it asks and its one bucket', () => {
  for (const [at, cloud] of [[page, production], [stagingPage, staging]] as const) {
    expect(at.services).toEqual([{ binding: 'CLOUD', service: cloud.name, entrypoint: 'ReviewPages' }]);
    expect(at.r2_buckets).toEqual(cloud.r2_buckets!.filter(({ binding }) => binding === 'REVIEWS'));
    expect(at.durable_objects).toBeUndefined();
    expect(Object.keys(at.vars)).toEqual(['ORIGIN']);
  }
  expect(page.vars.ORIGIN).toBe(production.vars.REVIEW_ORIGIN!);
  expect(page.routes).toEqual([{ pattern: new URL(page.vars.ORIGIN!).host, custom_domain: true }]);
});

test('what is meant to be in one of them alone still is', () => {
  const names = (config: Config) => JSON.stringify(config);
  for (const name of ONLY_STAGING) expect([name, names(staging).includes(`"${name}"`), names(production).includes(`"${name}"`)]).toEqual([name, true, false]);
  for (const name of ONLY_PRODUCTION) expect([name, names(staging).includes(`"${name}"`), names(production).includes(`"${name}"`)]).toEqual([name, false, true]);
});

test('numbers and names that are the account’s are used once', () => {
  const ids = [production, staging, page, stagingPage].flatMap((config) => (config.unsafe as { bindings: { namespace_id: string }[] }).bindings.map((one) => one.namespace_id));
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
  for (const [config, target] of [[production, 'deploy'], [panel, 'deploy'], [staging, 'staging'], [stagingPanel, 'staging'], [page, 'deploy'], [stagingPage, 'staging']] as const) {
    expect((config.build as { command: string }).command).toMatch(new RegExp(`scripts/${target}-guard\\.ts$`));
  }
  for (const file of ['../package.json', '../../admin/package.json']) {
    const { scripts } = JSON.parse(readFileSync(resolve(import.meta.dir, file), 'utf8')) as { scripts: Record<string, string> };
    for (const [name, script] of Object.entries(scripts)) if (/wrangler deploy(?!.*--dry-run)/.test(script)) expect(name).toBe('deploy:production');
  }
});

test('staging is deployed only by its own script, from a clean and pushed commit', () => {
  const tree = { clean: true, onMain: false, pushed: true }, any = () => tree, real = () => 'node wrangler deploy';
  expect(refuses(STAGING, 'deploy', 'staging', real, any)).toBeNull();
  expect(refuses(STAGING, 'deploy', 'staging', () => 'node wrangler deploy --config wrangler.staging.jsonc --name powermove-cloud', any)).not.toBeNull();
  expect(refuses(STAGING, 'deploy', 'production', real, any)).not.toBeNull();
  expect(refuses(LIVE, 'deploy', 'staging', real, () => ({ ...tree, onMain: true }))).not.toBeNull();
  expect(refuses(STAGING, 'deploy', 'staging', real, () => ({ ...tree, pushed: false }))).not.toBeNull();
});
