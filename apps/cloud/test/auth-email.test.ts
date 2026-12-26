import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { createApp } from '../src/app';
import type { Data } from '../src/db/client';
import { abuseCounters } from '../src/db/schema';
import { runGc } from '../src/gc';
import { withData } from './db';
import { makeEnv } from './env';
import { seedSession } from './helpers';
import { loopsOf } from './loops';
test('email OTP signs in and returns a usable bearer', async () =>
  withData(async (data) => {
    const env = makeEnv(data), app = createApp({ data: () => data });
    {
      const sent = await app.request('/v1/auth/email/send', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ email: 'otp@example.com' }),
      }, env);
      expect(sent.status).toBe(200);
    }
    const message = loopsOf(env).outbox[0]!;
    expect(message.to).toBe('otp@example.com');
    expect(message.from).toBe('Powermove <sign-in@mail.trypowermove.com>');
    expect(message.subject).toBe('Your Powermove sign-in code');
    const otp = message.text.match(/\b\d{6}\b/)?.[0];
    expect(otp).toBeTruthy();
    const verified = await app.request('/v1/auth/email/verify', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email: 'otp@example.com', otp }),
    }, env);
    expect(verified.status).toBe(200);
    const session = await verified.json() as {
      token: string;
      expiresAt: string;
    };
    expect(session.token).toBeTruthy();
    const me = await app.request('/v1/me', { headers: { Authorization: `Bearer ${session.token}` } }, env);
    expect(me.status).toBe(200);
    const signout = await app.request('/v1/auth/sign-out', {
      method: 'POST',
      headers: { Authorization: `Bearer ${session.token}` },
    }, env);
    expect(signout.status).toBe(200);
    expect(await signout.json() as any).toEqual({ ok: true });
    const after = await app.request('/v1/me', { headers: { Authorization: `Bearer ${session.token}` } }, env);
    expect(after.status).toBe(401);
  }));
test('OTP delivery without a configured sender fails without logging a code', () =>
  withData(async (data) => {
    const env = makeEnv(data), app = createApp({ data: () => data });
    delete env.LOOPS_API_KEY;
    const calls: unknown[][] = [];
    const previous = console.log;
    console.log = (...args) => {
      calls.push(args);
    };
    try {
      const response = await app.request('/v1/auth/email/send', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ email: 'nodelivery@example.com' }),
      }, env);
      expect(response.status).toBe(400);
      expect(await response.json() as any).toEqual({ error: 'bad_request', detail: "Couldn't send the code. Try again." });
    } finally {
      console.log = previous;
    }
    expect(calls).toHaveLength(0);
  }));

test('OTP sender failure becomes bad_request', () =>
  withData(async (data) => {
    const env = makeEnv(data), app = createApp({ data: () => data });
    loopsOf(env).next.push({ status: 429 }, { status: 429 });
    const response = await app.request('/v1/auth/email/send', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email: 'failure@example.com' }),
    }, env);
    expect(response.status).toBe(400);
    expect((await response.json() as { error: string }).error).toBe('bad_request');
  }));

const BLOCKED = 'We can’t email this address: an earlier email came back or was marked as spam. Sign in with Google, or write to hello@iterative.computer.';
/** The server, asked for codes from a new place each time; `mara@example.com` has an account. */
async function asking(data: Data) {
  const env = makeEnv(data), app = createApp({ data: () => data }), loops = loopsOf(env);
  await seedSession(data, env, 'mara@example.com');
  let from = 0;
  const ask = async (email: string): Promise<[number, any]> => {
    const response = await app.request('/v1/auth/email/send', { method: 'POST', headers: { 'Content-Type': 'application/json', 'cf-connecting-ip': `10.0.0.${++from}` }, body: JSON.stringify({ email }) }, env);
    return [response.status, await response.json()];
  };
  return { env, loops, ask };
}

test('an account whose address was blocked gets its code all the same, once a month', () => withData(async (data) => {
  const { env, loops, ask } = await asking(data);
  loops.blocked.add('mara@example.com');
  expect(await ask('Mara@Example.com')).toEqual([200, { ok: true }]);
  expect([loops.lifted, loops.outbox.map(({ to }) => to)]).toEqual([['mara@example.com'], ['mara@example.com']]);
  // The mail came back again: what is left of the hundred is for others.
  loops.blocked.add('mara@example.com');
  // The clean-up of old counts leaves these for as long as they say something.
  await data.db.insert(abuseCounters).values(['email_lift_addr', 'email_send_addr'].map((scope) => ({ scope, key: 'old', windowStart: new Date(Date.now() - 29 * 86_400_000), count: 1 })));
  await runGc(data, env);
  expect((await data.db.select({ scope: abuseCounters.scope }).from(abuseCounters).where(eq(abuseCounters.key, 'old'))).map(({ scope }) => scope)).toEqual(['email_lift_addr']);
  expect(await ask('mara@example.com')).toEqual([422, { error: 'email_blocked', detail: BLOCKED }]);
  expect(loops.lifted).toHaveLength(1);
  expect(loops.outbox).toHaveLength(1);
}));

test('whoever can’t be sent a code is told so', () => withData(async (data) => {
  const { loops, ask } = await asking(data);
  // Without an account nothing is lifted.
  loops.blocked.add('new@example.com');
  expect(await ask('new@example.com')).toEqual([422, { error: 'email_blocked', detail: BLOCKED }]);
  expect(loops.lifted).toEqual([]);
  // Used up, or a plan that has none: Loops isn't asked in vain.
  loops.blocked.add('mara@example.com'); loops.lifts = 0;
  expect(await ask('mara@example.com')).toEqual([422, { error: 'email_blocked', detail: BLOCKED }]);
  expect([loops.lifted, loops.outbox]).toEqual([[], []]);
  // That wasn't a lift: it has its one still.
  loops.lifts = 1;
  expect((await ask('mara@example.com'))[0]).toBe(200);
  expect(loops.outbox).toHaveLength(1);
}));

test('a code goes out when Loops doesn’t say whether the address is blocked', () => withData(async (data) => {
  const { loops, ask } = await asking(data);
  for (const answer of [429, 500, 401, 'silence'] as const) {
    loops.aboutBlocks = answer;
    const start = performance.now();
    expect((await ask(`mara+${answer}@example.com`))[0]).toBe(200);
    expect(performance.now() - start).toBeLessThan(6_000);
  }
  expect(loops.outbox).toHaveLength(4);
}), 20_000);
