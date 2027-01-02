/* Staging and production keep out of each other's things, and staging lets nobody in but its own people. */
import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { createApp } from '../src/app';
import { AeroCall } from '../src/aero/call';
import { createAuth } from '../src/auth';
import { stack } from './billing-helpers';
import { user } from '../src/db/auth-schema';
import { deliver, messageEmail } from '../src/email';
import { MARK, MARK_KEY, markStatements, refusal } from '../src/mark';
import { PRODUCTION, productionProblems } from '../src/production';
import { stagingRoutes } from '../src/routes/staging';
import { seal } from '../src/sealed';
import { letsIn } from '../src/staging';
import type { Data } from '../src/db/client';
import { studio as cloudStudio } from './cloud-fixture';
import { film, machine } from './machines';
import { bytesOf } from './sync-fixture';
import { sha256Hex } from '@powermove/registry/git';
import { withData } from './db';
import { makeEnv } from './env';
import { loopsOf, mailSettings } from './loops';
import { seedSession } from './helpers';
import { cloud, code } from './people-helpers';
import { FakeR2 } from './r2';

const APP = 'https://powermove-cloud-staging.example.workers.dev', NAMES = ['OBJECTS', 'TARS', 'ICONS', 'MEDIA', 'REVIEWS', 'UPDATES'] as const;
const with_ = (env: CloudflareBindings, change: Record<string, unknown>) => ({ ...env, ...change }) as CloudflareBindings;
const stagingOf = (data: Data): CloudflareBindings => with_(makeEnv(data), {
  ENVIRONMENT: 'staging', APP_ORIGIN: APP, ADMIN_ORIGIN: 'https://powermove-admin-staging.example.workers.dev', REVIEW_ORIGIN: 'https://powermove-review-staging.example.workers.dev', HANDLE_MAIL_DOMAIN: 'users.powermove-staging.invalid', LOOPS_API_BASE: undefined,
  TURNSTILE_ENABLED: '1', TURNSTILE_SITE_KEY: '0x4AAAAAAAstaging', TURNSTILE_SECRET_KEY: '0x4AAAAAAAstagingsecret', STRIPE_SECRET_KEY: 'sk_test_x', AERO_GLOBAL_DAILY_USD: '5',
  STAGING_PEOPLE: 'jude@example.com, Kit@Example.com', UPDATES: new FakeR2(), UPDATE_KEY: 'the-app-has-this',
});
const productionOf = (data: Data): CloudflareBindings => with_(makeEnv(data), {
  ENVIRONMENT: 'production', LOOPS_API_BASE: undefined, TURNSTILE_ENABLED: '1', TURNSTILE_SITE_KEY: PRODUCTION.turnstileSiteKey, TURNSTILE_SECRET_KEY: '0x4AAAAAAFlivesecretlivesecret',
  STRIPE_SECRET_KEY: 'sk_live_x', STRIPE_WEBHOOK_SECRET: 'whsec_configured', STRIPE_PRICE_AEROLITE: PRODUCTION.prices[0],
});
const markBuckets = async (env: CloudflareBindings, names: readonly (typeof NAMES)[number][] = NAMES) => { for (const name of names) await env[name]?.put(MARK_KEY, MARK); };
const markDatabase = async (data: Data) => { for (const one of markStatements.split(';\n')) await data.db.execute(sql.raw(one)); };
/** Staging as it is set up: everything marked. */
const marked = async (data: Data) => { const env = stagingOf(data); await markDatabase(data); await markBuckets(env); return env; };

test('staging refuses to serve with anything of production’s, or without what is its own', () => withData(async (data) => {
  const good = stagingOf(data);
  expect(productionProblems(good)).toEqual([]);
  for (const [change, says] of [
    [{ STRIPE_SECRET_KEY: 'sk_live_x' }, 'STRIPE_SECRET_KEY'], [{ STRIPE_SECRET_KEY: 'rk_live_x' }, 'STRIPE_SECRET_KEY'], [{ STRIPE_PRICE_AEROLITE: PRODUCTION.prices[0] }, 'STRIPE_PRICE_AEROLITE'], [{ STRIPE_PRICE_AERO: PRODUCTION.prices[1] }, 'STRIPE_PRICE_AERO'],
    [{ APP_ORIGIN: 'https://cloud.trypowermove.com' }, 'APP_ORIGIN'], [{ ADMIN_ORIGIN: 'https://admin.TryPowermove.com' }, 'ADMIN_ORIGIN'], [{ REVIEW_ORIGIN: 'https://review.trypowermove.com' }, 'REVIEW_ORIGIN'], [{ HANDLE_MAIL_DOMAIN: 'users.trypowermove.com' }, 'HANDLE_MAIL_DOMAIN'], [{ APP_ORIGIN: '' }, 'APP_ORIGIN'],
    [{ STAGING_PEOPLE: '' }, 'STAGING_PEOPLE'], [{ STAGING_PEOPLE: undefined }, 'STAGING_PEOPLE'], [{ POSTHOG_KEY: 'phc_x' }, 'POSTHOG_KEY'], [{ POSTHOG_LOCAL: '1' }, 'POSTHOG_LOCAL'], [{ MEDIAN_KEY: 'median_key_x' }, 'MEDIAN_KEY'],
    [{ TURNSTILE_SITE_KEY: PRODUCTION.turnstileSiteKey }, 'TURNSTILE_SITE_KEY'], [{ TURNSTILE_SECRET_KEY: '1x0000000000000000000000000000000AA' }, 'TURNSTILE_SECRET_KEY'], [{ TURNSTILE_ENABLED: '0' }, 'TURNSTILE_ENABLED'],
    [{ AERO_GLOBAL_DAILY_USD: '250' }, 'AERO_GLOBAL_DAILY_USD'], [{ AERO_GLOBAL_DAILY_USD: undefined }, 'AERO_GLOBAL_DAILY_USD'], [{ LOOPS_API_KEY: undefined }, 'LOOPS_API_KEY'], [{ LOOPS_CODE_TEMPLATE: '' }, 'LOOPS_CODE_TEMPLATE'], [{ LOOPS_API_BASE: 'http://localhost:1' }, 'LOOPS_API_BASE'], [{ LOCAL_POSTGRES: '1' }, 'LOCAL_POSTGRES'], [{ DEV_LOG_OTP: '1' }, 'DEV_LOG_OTP'],
  ] as const) expect([change, productionProblems(with_(good, change)).join().includes(says)]).toEqual([change, true]);
  // Without Stripe or a provider the rest still works.
  expect(productionProblems(with_(good, { STRIPE_SECRET_KEY: undefined }))).toEqual([]);
  // One on this machine runs on the stand-ins, but never on production's.
  const local = with_(good, { APP_ORIGIN: 'http://localhost:8788', LOCAL_POSTGRES: '1', DEV_LOG_OTP: '1', TURNSTILE_SITE_KEY: '1x00000000000000000000AA', TURNSTILE_SECRET_KEY: '1x0000000000000000000000000000000AA' });
  expect(productionProblems(local)).toEqual([]);
  expect(productionProblems(with_(local, { STRIPE_SECRET_KEY: 'sk_live_x' }))).not.toEqual([]);
  // Production takes nothing of staging's, and a loopback address buys it nothing.
  const production = productionOf(data);
  expect(productionProblems(production)).toEqual([]);
  for (const change of [{ STRIPE_SECRET_KEY: 'sk_test_x' }, { STAGING_PEOPLE: 'a@b.c' }, { UPDATE_KEY: 'x' }, { APP_ORIGIN: 'http://localhost:1', LOCAL_POSTGRES: '1' }]) expect(productionProblems(with_(production, change))).not.toEqual([]);
}));

test('each refuses the other’s database and every one of the other’s buckets', () => withData(async (data) => {
  const app = createApp({ data: () => data }), ask = async (env: CloudflareBindings) => (await app.request('/v1/store/extensions', {}, env)).status;
  // Nothing is marked: that is production's, which serves as it always has.
  expect(await ask(productionOf(data))).toBe(200);
  expect(await ask(stagingOf(data))).toBe(503);
  for (const name of NAMES.slice(0, 5)) { const env = productionOf(data); await markBuckets(env, [name]); expect([name, await ask(env)]).toEqual([name, 503]); }
  // Buckets marked, and production's database.
  const buckets = stagingOf(data);
  await markBuckets(buckets);
  expect(await refusal(buckets, data)).toEqual(['the database has no mark']);
  await markDatabase(data);
  expect(await ask(buckets)).toBe(200);
  expect(await ask(productionOf(data))).toBe(503);
  for (const name of NAMES) { const env = stagingOf(data); await markBuckets(env, NAMES.filter((one) => one !== name)); expect(await refusal(env, data)).toEqual([`${name} has no mark`]); }
}));

test('marks that can’t be read stop staging, and leave production to fail as it would', () => withData(async (data) => {
  const down = { ...data, db: { execute: async () => { throw new Error('down'); } } } as unknown as Data;
  expect(await refusal(productionOf(data), down)).toEqual([]);
  expect(await refusal(stagingOf(data), down)).toEqual(['the marks can\'t be read']);
}));

test('an unfinished Aero call is not settled in the other’s database', () => withData(async (data) => {
  const env = stagingOf(data), pending = new Map<string, unknown>([['call', { key: 'x', dispatchedAt: 0 }]]);
  let alarm = 0, asked = 0;
  const storage = { get: async (name: string) => pending.get(name), put: async () => {}, setAlarm: async () => { alarm++; }, delete: async () => true, deleteAll: async () => {} };
  const call = new AeroCall({ storage } as never, env, () => ({ ...data, tx: async () => { asked++; throw new Error('written to'); } }));
  await call.alarm();
  expect([asked, alarm]).toEqual([0, 1]);
}));

test('the list is of people: any case, and any +name of theirs', () => {
  const env = { ENVIRONMENT: 'staging', STAGING_PEOPLE: ' jude@example.com,Kit@Example.com\nlee+work@example.org ' } as CloudflareBindings;
  for (const address of ['jude@example.com', 'JUDE@example.com', 'jude+guest@example.com', 'jude+a+b@example.com', ' kit@example.com ', 'lee@example.org', 'lee+other@example.org']) expect([address, letsIn(env, address)]).toEqual([address, true]);
  for (const address of ['', null, undefined, 'eve@example.com', 'jude@example.com.evil.test', 'jude@evil.test', 'xjude@example.com', 'jude@example.co', '+jude@example.com', 'eve+jude@example.com', 'eve@evil.test+jude@example.com', 'jude+x@evil.test@example.com', 'jude@example.com,eve@evil.test', 'jude @example.com', '@example.com', 'example.com', ',']) expect([address, letsIn(env, address)]).toEqual([address, false]);
  expect(letsIn({ ENVIRONMENT: 'staging', STAGING_PEOPLE: ' , ' } as CloudflareBindings, '')).toBe(false);
  expect(letsIn({ ENVIRONMENT: 'production' } as CloudflareBindings, 'anyone@example.net')).toBe(true);
});

test('nobody else gets a code, an account or a session, and one they have is no good', () => withData(async (data) => {
  const env = await marked(data), app = createApp({ data: () => data }), outbox = loopsOf(env).outbox;
  const send = (email: string) => app.request('/v1/auth/email/send', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ email }) }, env);
  const refused = await send('eve@example.com');
  expect([refused.status, (await refused.json() as { error: string }).error]).toEqual([403, 'forbidden']);
  expect((await (await send('jude+guest@example.com')).json() as { error: string }).error).toBe('human_verification_required');
  expect(outbox).toEqual([]);

  const auth = createAuth(data, env), { internalAdapter } = await auth.$context;
  // As Google's answer makes them.
  await expect((async () => { const made = await internalAdapter.createUser({ email: 'eve@example.com', name: 'Eve', emailVerified: true }, { method: 'oauth' }); if (!made) throw new Error('refused'); })()).rejects.toThrow();
  expect(await data.db.select().from(user)).toHaveLength(0);
  const mine = await seedSession(data, env, 'jude+two@example.com');
  expect((await app.request('/v1/me', { headers: mine.headers }, env)).status).toBe(200);
  // An account that is there already: let in while it is on the list, by its address alone if that was proven.
  await data.db.insert(user).values({ id: 'eve', name: 'Eve', email: 'eve@example.com', emailVerified: true });
  await expect((async () => { const made = await internalAdapter.createSession('eve'); if (!made) throw new Error('refused'); })()).rejects.toThrow();
  const gone = with_(env, { STAGING_PEOPLE: 'kit@example.com' });
  expect((await app.request('/v1/me', { headers: mine.headers }, gone)).status).toBe(401);
  await data.db.update(user).set({ emailVerified: false }).where(eq(user.id, mine.id));
  expect((await app.request('/v1/me', { headers: mine.headers }, env)).status).toBe(401);
}));

test('staging writes to nobody else, whatever it is about', () => withData(async (data) => {
  const loops = mailSettings(), env = with_(stagingOf(data), loops), { outbox } = loopsOf(env), about = messageEmail('Hello', ['Hello.']);
  expect(await deliver(env, 'eve@example.com', about)).toBe(false);
  expect(await deliver(with_(env, { DEV_LOG_OTP: '1' }), 'eve@example.com', about)).toBe(false);
  expect(await deliver(env, 'jude+x@example.com', about)).toBe(true);
  // A made-up person's mail counts as sent and never reaches the sender.
  const madeUp = with_(env, { STAGING_PEOPLE: 'nobody@staging.invalid' });
  for (const to of ['nobody@staging.invalid', 'nobody+x@Staging.INVALID', 'nobody@staging.invalid ']) expect(await deliver(madeUp, to, about)).toBe(true);
  expect(outbox.map((one) => one.to)).toEqual(['jude+x@example.com']);
}));

test('nobody else is invited', () => withData(async (data) => {
  const { someone, env } = await cloud(data);
  const jude = await someone('jude', { plan: 'aerolite' }), film = await jude.project('film');
  const staged = stagingOf(data);
  await markDatabase(data);
  Object.assign(env, staged, { APP_ORIGIN: 'http://localhost:8788', OBJECTS: env.OBJECTS, MEDIA: env.MEDIA, LOOPS_API_KEY: env.LOOPS_API_KEY, LOOPS_API_BASE: env.LOOPS_API_BASE, BETTER_AUTH_SECRET: env.BETTER_AUTH_SECRET });
  await markBuckets(env);
  expect(code(await jude.invite({ projectId: film }, 'eve@example.com'))).toEqual([403, 'not_on_the_list']);
  expect((await jude.invite({ projectId: film }, 'kit+guest@example.com'))[0]).toBe(201);
}));

/** What may be asked without a session. Whoever adds a route to `OPEN` says so here too. */
const OPEN = ['GET /health', 'GET /v1/version', 'GET /v1/updates/:file', 'POST /v1/sweep', 'GET /v1/human', 'POST /v1/human/verify', 'POST /v1/human/result',
  'GET /v1/auth/desktop', 'GET /v1/auth/desktop/done', 'POST /v1/auth/desktop/exchange', 'GET /v1/auth/web', 'GET /v1/auth/web/done', 'POST /v1/auth/web/exchange', 'POST /v1/auth/web/email',
  'POST /v1/auth/email/send', 'POST /v1/auth/email/verify', 'POST /v1/auth/sign-out', 'GET /v1/auth/oauth2/callback/google', 'GET /v1/auth/error',
  'GET /v1/store/*', 'GET /v1/store/browse', 'GET /v1/store/extensions', 'GET /v1/store/x/:handle/:slug', 'GET /v1/store/x/:handle/:slug/r/:version', 'GET /v1/store/x/:handle/:slug/r/:version/tree', 'GET /v1/store/x/:handle/:slug/r/:version/tar', 'GET /v1/store/x/:handle/:slug/r/:version/file/:path',
  'GET /v1/store/releases/:releaseId', 'GET /v1/store/releases/:releaseId/tree', 'GET /v1/store/releases/:releaseId/tar', 'GET /v1/store/releases/:releaseId/objects', 'GET /v1/store/compare', 'POST /v1/store/versions', 'GET /v1/store/icons/:key', 'GET /v1/store/publishers/:handle',
  'POST /v2/stripe/webhook', 'GET /v2/billing/return', 'GET /v2/invites/open', 'GET /v2/media/:link', 'GET /v2/reviews/file/:link',
  'POST /v2/machine/exchange', 'GET /v2/machine/files', 'GET /v2/machine/files/:sha256', 'POST /v2/machine/alive', 'POST /v2/machine/uploads', 'PUT /v2/machine/uploads/:uploadId/parts/:part', 'POST /v2/machine/uploads/:uploadId/finish', 'POST /v2/machine/finish', 'POST /v2/machine/stop'];
test('without a session everything is closed but this', () => withData(async (data) => {
  const env = await marked(data), app = createApp({ data: () => data });
  const routes = new Set(app.routes.filter(({ path }) => path !== '/*').flatMap(({ method, path }) => (method === 'ALL' ? ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'] : [method]).map((one) => `${one} ${path.replace(/\{[^}]*\}/g, '')}`)));
  routes.add('GET /v1/auth/oauth2/callback/google');
  const open: string[] = [];
  for (const route of routes) {
    const [method, path] = route.split(' ') as [string, string];
    if (path === '/v1/auth/oauth2/callback/:providerId') continue;
    const asked = path.replace(/:\w+/g, crypto.randomUUID()).replaceAll('*', 'anything');
    const answer = await app.request(asked, { method, headers: { 'Content-Type': 'application/json' }, ...(!['GET', 'DELETE'].includes(method) && { body: '{}' }) }, env);
    // Closed is this answer, given before the route is asked anything.
    if (answer.status !== 401 || !JSON.stringify(await answer.json().catch(() => '')).includes('"unauthorized"')) open.push(route);
  }
  expect(open.filter((route) => !OPEN.includes(route))).toEqual([]);
  expect(OPEN.filter((route) => !routes.has(route))).toEqual([]);
}), 30_000);

test('whoever passes by doesn’t wake the database, and only this server’s own hand runs its sweep', () => withData(async (data) => {
  const env = stagingOf(data), app = createApp({ data: () => { throw new Error('woken'); } });
  for (const path of ['/', '/v1/me', '/v2/billing', '/.env', '/v1/live']) expect([path, (await app.request(path, {}, env)).status]).toEqual([path, 401]);
  expect((await app.request('/health', {}, env)).status).toBe(200);
  let ran = 0;
  const routes = stagingRoutes(async () => { ran++; }), soon = Date.now() + 60_000;
  const sweep = async (pass: string | null, at = env) => (await routes.request('/sweep', { method: 'POST', headers: pass === null ? {} : { 'X-Powermove-Sweep': pass } }, at)).status;
  const good = await seal(env, 'sweep', { expires: soon });
  for (const pass of [null, '', 'x', await seal(env, 'sweep', { expires: Date.now() - 1 }), await seal(env, 'sweep', {}), await seal(env, 'other', { expires: soon }), await seal(with_(env, { BETTER_AUTH_SECRET: 'another' }), 'sweep', { expires: soon })]) expect([pass, await sweep(pass)]).toEqual([pass, 404]);
  expect(await sweep(good, with_(env, { ENVIRONMENT: 'production' }))).toBe(404);
  expect(ran).toBe(0);
  expect([await sweep(good), ran]).toEqual([200, 1]);
}));

test('the app’s updates are for whoever has its key, with nothing else working', () => withData(async (data) => {
  const env = stagingOf(data), app = createApp({ data: () => { throw new Error('no database'); } });
  await env.UPDATES!.put('appcast.xml', '<rss/>');
  await env.UPDATES!.put('Powermove-Staging-42.zip', 'app');
  const ask = async (file: string, key?: string, at = env) => app.request(`/v1/updates/${file}`, { headers: key === undefined ? {} : { 'X-Powermove-Update-Key': key } }, at);
  const feed = await ask('appcast.xml', 'the-app-has-this');
  expect([feed.status, await feed.text(), feed.headers.get('content-length'), feed.headers.get('cache-control')]).toEqual([200, '<rss/>', '6', 'no-store']);
  expect(await (await ask('Powermove-Staging-42.zip', 'the-app-has-this')).text()).toBe('app');
  for (const [file, key] of [['appcast.xml', undefined], ['appcast.xml', ''], ['appcast.xml', 'the-app-has-thi'], ['none.zip', 'the-app-has-this'], [MARK_KEY, 'the-app-has-this'], ['..%2Fobjects', 'the-app-has-this']] as const) expect([file, key, (await ask(file, key)).status]).toEqual([file, key, 404]);
  // No key set is no key at all, and production has no such route.
  expect((await ask('appcast.xml', '', with_(env, { UPDATE_KEY: '' }))).status).toBe(404);
  expect((await ask('appcast.xml', 'the-app-has-this', with_(productionOf(data), { UPDATES: env.UPDATES, UPDATE_KEY: 'the-app-has-this' }))).status).toBe(404);
  const about = await app.request('/v1/version', {}, with_(env, { COMMIT: 'abc', BUILD: '42', DEPLOYED_AT: '2026-12-26T00:00:00Z' }));
  expect(await about.json() as unknown).toEqual({ commit: 'abc', build: 42, deployedAt: '2026-12-26T00:00:00Z' });
  expect((await app.request('/v1/version', {}, productionOf(data))).status).toBe(404);
}));

test('staging sells every plan, and its pages lead to its own app', () => withData(async (data) => {
  const s = await stack(data);
  try {
    const plans = async () => ((await (await s.request('/v2/billing')).json()) as { plans: { id: string }[] }).plans.map(({ id }) => id);
    expect(await plans()).toEqual(['aerolite']);
    expect(await (await s.app.request('/v2/invites/open', {}, s.env)).text()).toContain('powermove://invites');
    await markDatabase(data);
    Object.assign(s.env, { ENVIRONMENT: 'staging', APP_ORIGIN: 'http://localhost:8788', ADMIN_ORIGIN: '', REVIEW_ORIGIN: '', HANDLE_MAIL_DOMAIN: 'x.invalid', STAGING_PEOPLE: 'jude@example.com', AERO_GLOBAL_DAILY_USD: '5', UPDATES: new FakeR2() });
    await markBuckets(s.env);
    expect(await plans()).toEqual(['aerolite', 'aero']);
    expect((await s.request('/v2/billing/checkout', { json: { plan: 'aero' } })).status).toBe(200);
    expect(await (await s.app.request('/v2/invites/open', {}, s.env)).text()).toContain('powermove-staging://invites');
  } finally { await s.stop(); }
}));

test('a machine gets through a whole render on staging without a sign-in, and to nothing beside its own routes', () => withData(async (data) => {
  const s = await cloudStudio(data), env = with_(stagingOf(data), { MEDIA: s.env.MEDIA, MACHINES: s.door, CLOUD_RENDER: s.env.CLOUD_RENDER }), app = createApp({ data: () => data });
  await markDatabase(data); await markBuckets(env);
  const send = (path: string, init: RequestInit = {}) => Promise.resolve(app.request(path, init, env, { waitUntil() {}, passThroughOnException() {}, props: {} } as unknown as ExecutionContext));
  const footage = bytesOf('footage'), id = await s.waiting(s.member, {}, [bytesOf('manifest'), footage]); await s.go();
  const it = await machine(send, s.door.newest.order);
  expect((await it.exchange()).status).toBe(200);
  expect((await it.call('GET', '/files')).body.files).toHaveLength(2);
  expect((await it.call('GET', `/files/${await sha256Hex(footage)}`)).bytes).toEqual(footage);
  expect((await it.alive('checking', 1000)).status).toBe(204);
  const video = await it.send(film());
  expect([video.status, (await it.finish(video.id)).status, (await s.row(id)).state]).toEqual([200, 204, 'done']);
  const next = await s.waiting(s.member); await s.go(); await s.go();
  const other = await machine(send, s.door.newest.order); await other.exchange();
  expect([(await other.call('POST', '/stop', { reason: 'memory' })).status, (await s.row(next)).state]).toEqual([204, 'failed']);
  // Without a pass its own routes are shut, and anything that isn't one of them is, whatever it brings.
  expect((await send('/v2/machine/files')).status).toBe(401);
  for (const [method, path] of [
    ['GET', '/v2/machine'], ['GET', '/v2/machine/exchange'], ['POST', '/v2/machine/files'], ['DELETE', '/v2/machine/files/x'], ['GET', '/v2/machine/files/x/y'], ['GET', '/v2/machine/uploads'], ['DELETE', '/v2/machine/uploads/x'], ['POST', '/v2/machine/uploads/x/parts/1'],
    ['POST', '/v2/machine/other'], ['POST', '/v2/machine/finish/x'], ['POST', '/v2/machines/exchange'], ['GET', '/v2/cloud-renders'], ['POST', '/v2/cloud-renders/price'], ['GET', `/v2/cloud-renders/${id}/video`], ['GET', '/v2/live'],
  ] as const) expect([method, path, (await send(path, { method, headers: { 'X-Powermove-Pass': it.pass, Authorization: `Bearer ${it.pass}` } })).status]).toEqual([method, path, 401]);
}));
