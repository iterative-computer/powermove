/* The newsletter list (newsletter.ts), against Loops' API as we found it to answer (loops.ts). */
import { expect, spyOn, test } from 'bun:test';
import { Hono } from 'hono';
import { eq } from 'drizzle-orm';
import type { Data } from '../src/db/client';
import { user } from '../src/db/auth-schema';
import { abuseCounters, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { createAuth } from '../src/auth';
import { runGc } from '../src/gc';
import { keepNews, leaveNews, NEWS_LEAVE, NEWS_UPTO, tellNews } from '../src/newsletter';
import type { Env } from '../src/env';
import { email as signingIn } from '../src/routes/auth-email';
import { stripeWebhook } from '../src/routes/stripe-webhook';
import { FAKE_WEBHOOK_SECRET } from '../scripts/fake-stripe';
import { stripeClient } from '../src/billing/stripe';
import { stack, subscribe } from './billing-helpers';
import { withData } from './db';
import { makeEnv } from './env';
import { loopsOf } from './loops';

const HOUR = 3_600_000, NOW = Date.now();
const setup = (data: Data) => {
  const env = { ...makeEnv(data), ENVIRONMENT: 'production' } as CloudflareBindings, loops = loopsOf(env);
  return {
    env, loops,
    join: (id: string, hoursAgo: number, more: Partial<typeof user.$inferInsert> = {}) => data.db.insert(user).values({ id, name: id, email: `${id}@example.com`, emailVerified: true, createdAt: new Date(NOW - hoursAgo * HOUR), ...more }),
    leave: (id: string) => data.tx(async (tx) => { await leaveNews(tx, id); await tx.delete(user).where(eq(user.id, id)); }),
    run: (most?: number) => keepNews(data.db, env, most, 0),
    on: () => [...loops.audience.keys()].map((address) => address.split('@')[0]),
    asked: () => loops.contacts.splice(0),
  };
};
const quiet = async (run: () => Promise<void>): Promise<string[]> => { const log = spyOn(console, 'error').mockImplementation(() => {}); try { await run(); return log.mock.calls.map((line) => line.join(' ')); } finally { log.mockRestore(); } };

test('everyone with an account is put on the list, once, with nothing sent', () => withData(async (data) => {
  const { loops, join, run, on, asked } = setup(data);
  await join('old', 9_000); await join('mara', 50); await join('nobody', 40, { emailVerified: false }); await join('theo', 30);
  await run();
  expect(on()).toEqual(['old', 'mara', 'theo']);
  expect(loops.audience.get('mara@example.com')).toEqual({ userId: 'mara', source: 'Account', firstName: 'mara', userGroup: 'Free', subscribed: true });
  asked();
  // The next run goes on from there, with a look back for one that was stored late.
  await join('late', 30.5); await join('new', 1);
  await run();
  expect(asked()).toEqual(['create late@example.com', 'create theo@example.com', 'update theo@example.com', 'create new@example.com']);
  expect(on()).toEqual(['old', 'mara', 'theo', 'late', 'new']);
  expect(loops.outbox).toEqual([]);
}));

test('a new account is on the list as soon as it signs in, once, and its sign-in never waits for Loops or fails with it', () => withData(async (data) => {
  const { env, loops, run, on, asked } = setup(data), background: Promise<unknown>[] = [];
  // The route alone: the whole app won't be production with a test's settings.
  const app = new Hono<Env>().use(async (c, next) => { c.set('data', data); await next(); }).route('/', signingIn);
  const context = { waitUntil: (one: Promise<unknown>) => void background.push(one), passThroughOnException() {}, props: {} } as unknown as ExecutionContext;
  const signIn = async (email: string) => {
    const post = (path: string, body: object) => app.request(`/${path}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }, env, context);
    expect((await post('send', { email })).status).toBe(200);
    expect((await post('verify', { email, otp: loops.outbox.at(-1)!.text.match(/\b\d{6}\b/)![0] })).status).toBe(200);
    return Promise.all(background.splice(0));
  };
  await signIn('mara@example.com');
  const [mara] = await data.db.select({ id: user.id }).from(user);
  expect(loops.audience.get('mara@example.com')).toEqual({ userId: mara!.id, source: 'Account', userGroup: 'Free', subscribed: true });
  // Signing in again asks nothing, and the job finds everyone there.
  asked(); await signIn('mara@example.com');
  expect(asked()).toEqual([]);
  // Loops is away: the sign-in goes through all the same, and the job makes up for it.
  loops.nextContacts.push(503, 503);
  expect(await quiet(async () => { await signIn('theo@example.com'); })).toEqual(['newsletter: left to the clean-up job']);
  expect(on()).toEqual(['mara']);
  await run();
  expect(on()).toEqual(['mara', 'theo']);
}));

test('an account Google makes is told of as well; one whose address isn’t proven isn’t', () => withData(async (data) => {
  const joined: string[] = [], { internalAdapter } = await createAuth(data, makeEnv(data), { joined: (one) => { joined.push(one.email); } }).$context;
  const make = (email: string, emailVerified: boolean) => internalAdapter.createOAuthUser({ email, name: email, emailVerified }, { providerId: 'google', accountId: email });
  await make('mara@example.com', true); await make('theo@example.com', false);
  expect(joined).toEqual(['mara@example.com']);
}));

test('the list has names and plans, and a plan that changes changes there', () => withData(async (data) => {
  const { env, loops, join, run, asked } = setup(data), day = (days: number) => new Date(NOW + days * 24 * HOUR), of = (id: string) => loops.audience.get(`${id}@example.com`)!;
  const home = async (id: string) => (await data.db.select({ id: workspaces.id }).from(workspaces).where(eq(workspaces.defaultOf, id)))[0]!.id;
  const plan = async (id: string, status: string, updatedAt = new Date()) => data.db.insert(subscriptions).values({ id: `sub_${id}`, userId: id, workspaceId: await home(id), stripeCustomerId: `cus_${id}`, stripePriceId: 'price', plan: 'aerolite', status, currentPeriodStart: day(-1), currentPeriodEnd: day(29), stripeUpdatedAt: updatedAt, updatedAt })
    .onConflictDoUpdate({ target: subscriptions.id, set: { status, updatedAt } });
  await join('mara', 50, { name: '  Mara Lindqvist  Okafor ' }); await join('theo', 40, { name: 'Theo' }); await join('nameless', 30, { name: '' });
  await plan('mara', 'active', day(-3)); await plan('theo', 'incomplete', day(-3));
  await run();
  expect(of('mara')).toMatchObject({ firstName: 'Mara', lastName: 'Lindqvist Okafor', userGroup: 'Aerolite' });
  expect(of('theo')).toEqual({ userId: 'theo', source: 'Account', firstName: 'Theo', userGroup: 'Free', subscribed: true });
  expect(of('nameless')).toEqual({ userId: 'nameless', source: 'Account', userGroup: 'Free', subscribed: true });
  // As it changes: whoever unsubscribed stays so, and a closed account isn't brought back.
  of('mara').subscribed = false; asked();
  const background: Promise<unknown>[] = [];
  const tell = async (id: string) => { tellNews({ env, var: { data }, executionCtx: { waitUntil: (one: Promise<unknown>) => void background.push(one) } } as never)(id === 'closed' ? crypto.randomUUID() : await home(id)); await Promise.all(background.splice(0)); };
  await plan('mara', 'canceled'); await tell('mara'); await tell('closed');
  expect(asked()).toEqual(['update mara@example.com']);
  expect(of('mara')).toMatchObject({ firstName: 'Mara', userGroup: 'Free', subscribed: false });
  // Loops was away: the job makes up for it.
  await plan('theo', 'active'); loops.nextContacts.push(503, 503);
  expect(await quiet(() => tell('theo'))).toEqual(['newsletter: left to the clean-up job']);
  await run();
  expect(of('theo').userGroup).toBe('Aerolite');
  // The best plan of the workspaces someone owns; working in someone else's isn't one's own plan.
  const [studio] = await data.db.insert(workspaces).values({ name: 'Studio' }).returning();
  await data.db.insert(workspaceMembers).values([{ workspaceId: studio!.id, userId: 'theo', role: 'owner' }, { workspaceId: studio!.id, userId: 'nameless', role: 'member' }]);
  await data.db.insert(subscriptions).values({ id: 'sub_studio', userId: 'theo', workspaceId: studio!.id, stripeCustomerId: 'cus_studio', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: day(-1), currentPeriodEnd: day(29), stripeUpdatedAt: new Date() });
  await run();
  expect([of('theo').userGroup, of('nameless').userGroup]).toEqual(['Aero', 'Free']);
}));

test('what Stripe says about a plan is on the list at once', () => withData(async (data) => {
  const s = await stack(data, 'mara@example.com');
  try {
    const { subscriptionId } = await subscribe(s), env = { ...s.env, ENVIRONMENT: 'production' } as CloudflareBindings, loops = loopsOf(s.env);
    const app = new Hono<Env>().use(async (c, next) => { c.set('data', data); await next(); }).route('/', stripeWebhook), background: Promise<unknown>[] = [];
    const says = async (id: string, status: string) => {
      const body = JSON.stringify({ id, type: 'customer.subscription.updated', created: Math.floor(Date.now() / 1000) + 5, data: { object: { ...s.stripe.state.subscriptions.get(subscriptionId), status } } });
      const signature = await stripeClient(env).webhooks.generateTestHeaderStringAsync({ payload: body, secret: FAKE_WEBHOOK_SECRET });
      expect((await app.request('/', { method: 'POST', headers: { 'stripe-signature': signature }, body }, env, { waitUntil: (one: Promise<unknown>) => void background.push(one), passThroughOnException() {}, props: {} } as unknown as ExecutionContext)).status).toBe(200);
      await Promise.all(background.splice(0));
      return loops.audience.get('mara@example.com')?.userGroup;
    };
    expect(await says('evt_on', 'active')).toBe('Aerolite');
    expect(await says('evt_off', 'canceled')).toBe('Free');
  } finally { await s.stop(); }
}));

test('whoever unsubscribed stays unsubscribed', () => withData(async (data) => {
  const { loops, join, run } = setup(data);
  await join('mara', 0.5);
  await run();
  loops.audience.get('mara@example.com')!.subscribed = false;
  await run(); await run();
  expect(loops.contacts).toHaveLength(5);
  expect(loops.audience.get('mara@example.com')!.subscribed).toBe(false);
}));

test('an address that was on the list before its account goes with the account, and one that changed is the new one', () => withData(async (data) => {
  const { loops, join, leave, run, on } = setup(data);
  loops.audience.set('mara@example.com', { subscribed: false });
  await join('mara', 0.5); await join('theo', 0.5);
  await run();
  expect(loops.audience.get('mara@example.com')).toEqual({ userId: 'mara', firstName: 'mara', userGroup: 'Free', subscribed: false });
  await data.db.update(user).set({ email: 'teo@example.com' }).where(eq(user.id, 'theo'));
  await run();
  expect(on().sort()).toEqual(['mara', 'teo']);
  await leave('mara'); await leave('theo');
  await run();
  expect(on()).toEqual([]);
}));

test('a deleted account comes off the list, also when Loops was away, and its person can come back', () => withData(async (data) => {
  const { loops, join, leave, run, on } = setup(data), left = () => data.db.select({ key: abuseCounters.key }).from(abuseCounters).where(eq(abuseCounters.scope, NEWS_LEAVE));
  await join('mara', 5); await join('theo', 4);
  await run();
  await leave('mara'); await leave('theo'); await join('again', 0, { email: 'mara@example.com' });
  loops.nextContacts.push(503, 503);
  expect(await quiet(run)).toEqual(['newsletter: stopped /contacts/delete 503']);
  expect([on(), await left()]).toEqual([['mara', 'theo'], [{ key: 'mara' }, { key: 'theo' }]]);
  await run();
  expect([on(), await left()]).toEqual([['mara'], []]);
  expect(loops.audience.get('mara@example.com')!.userId).toBe('again');
  // Never was on it.
  await join('brief', 0); await leave('brief');
  await run();
  expect([on(), await left()]).toEqual([['mara'], []]);
}));

test('it stops when Loops doesn’t answer as it should, and goes on from there', () => withData(async (data) => {
  const { loops, join, run, on } = setup(data);
  for (let n = 1; n <= 4; n++) await join(`p${n}`, 100 - n * 10);
  await run(1);
  expect(on()).toEqual(['p1']);
  // An address Loops won't have holds nobody else up; a key it won't have does, and the log names no one.
  loops.nextContacts.push(400, 401);
  expect(await quiet(run)).toEqual(['newsletter: one refused /contacts/create 400', 'newsletter: stopped /contacts/create 401']);
  expect(on()).toEqual(['p1']);
  // Too many a second: tried once more.
  loops.nextContacts.push(429);
  await run();
  expect(on()).toEqual(['p1', 'p3', 'p4']);
}));

test('many accounts, some made in the same instant, are all gone through', () => withData(async (data) => {
  const { join, run, on } = setup(data), ids = Array.from({ length: 230 }, (_, n) => `u${String(n).padStart(3, '0')}`);
  for (const [n, id] of ids.entries()) await join(id, n < 150 ? 48 : 24);
  await run(120);
  expect(on()).toHaveLength(120);
  await run(120);
  expect(on()).toHaveLength(230);
  expect(on().sort()).toEqual(ids);
}));

test('the clean-up job keeps the list and what the list goes by; a stack that isn’t production leaves Loops alone', () => withData(async (data) => {
  const { env, loops, join, leave, on } = setup(data);
  await join('mara', 24 * 90); await join('gone', 24 * 90); await leave('gone');
  await runGc(data, { ...env, ENVIRONMENT: 'development' } as CloudflareBindings);
  expect(loops.contacts).toEqual([]);
  await runGc(data, env);
  expect(on()).toEqual(['mara']);
  // Older than any counter is kept.
  await runGc(data, env);
  expect(await data.db.select({ scope: abuseCounters.scope, at: abuseCounters.windowStart }).from(abuseCounters)).toEqual([{ scope: NEWS_UPTO, at: new Date(NOW - 24 * 90 * HOUR) }]);
}));
