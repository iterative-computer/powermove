/* The newsletter list (newsletter.ts), against Loops' API as we found it to answer (loops.ts). */
import { expect, spyOn, test } from 'bun:test';
import { Hono } from 'hono';
import { eq } from 'drizzle-orm';
import type { Data } from '../src/db/client';
import { user } from '../src/db/auth-schema';
import { abuseCounters } from '../src/db/schema';
import { createAuth } from '../src/auth';
import { runGc } from '../src/gc';
import { keepNews, leaveNews, NEWS_LEAVE, NEWS_UPTO } from '../src/newsletter';
import type { Env } from '../src/env';
import { email as signingIn } from '../src/routes/auth-email';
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
  expect(loops.audience.get('mara@example.com')).toEqual({ userId: 'mara', source: 'Account', subscribed: true });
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
  expect(loops.audience.get('mara@example.com')).toEqual({ userId: mara!.id, source: 'Account', subscribed: true });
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
  expect(loops.audience.get('mara@example.com')).toEqual({ userId: 'mara', subscribed: false });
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
