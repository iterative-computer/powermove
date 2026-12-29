import { expect, test } from 'bun:test';
import { user } from '../src/db/auth-schema';
import { abuseCounters, reports } from '../src/db/schema';
import { consume } from '../src/abuse';
import { createApp } from '../src/app';
import { withData } from './db';
import { makeEnv } from './env';
import { loopsOf } from './loops';
import { files, publisher, publishRequest, uploadTree } from './publish-fixture';

const post = (body: unknown) => ({ method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

test('counter is exact at the limit, hashes keys, and rolls over', () => withData(async data => {
  const start = new Date('2026-09-23T12:00:00.000Z');
  const results = await Promise.all(Array.from({ length: 4 }, () => consume(data.db, 'email_send_addr', 'secret@example.com', start)));
  expect(results.filter(r => r.ok)).toHaveLength(3);
  expect(results.filter(r => !r.ok)).toHaveLength(1);
  expect(results.find(r => !r.ok)).toEqual({ ok: false, retryAfterSeconds: 900 });
  const [row] = await data.db.select().from(abuseCounters);
  expect(row?.key).toMatch(/^[0-9a-f]{32}$/);
  expect(row?.key).not.toContain('secret');
  expect(await consume(data.db, 'email_send_addr', 'secret@example.com', new Date('2026-09-23T12:15:00.000Z')))
    .toEqual({ ok: true, remaining: 2 });
}));

test('fourth email send is 429 and known and unknown addresses get the same response', () => withData(async data => {
  const env = makeEnv(data), app = createApp({ data: () => data });
  await data.db.insert(user).values({ id: crypto.randomUUID(), name: 'Known', email: 'known@example.com', emailVerified: true });
  const known = await app.request('/v1/auth/email/send', post({ email: 'known@example.com' }), env);
  const unknown = await app.request('/v1/auth/email/send', post({ email: 'unknown@example.com' }), env);
  expect(await known.json() as any).toEqual({ ok: true });
  expect(await unknown.json() as any).toEqual({ ok: true });
  for (let i = 0; i < 2; i++) expect((await app.request('/v1/auth/email/send', post({ email: 'known@example.com' }), env)).status).toBe(200);
  const blocked = await app.request('/v1/auth/email/send', post({ email: 'known@example.com' }), env);
  expect(blocked.status).toBe(429);
  expect(blocked.headers.get('Retry-After')).toBeTruthy();
  expect(await blocked.json() as any).toEqual({ error: 'rate_limited' });
}));

test('verification is neutral for wrong codes and locked after five requests', () => withData(async data => {
  const env = makeEnv(data), app = createApp({ data: () => data });
  expect((await app.request('/v1/auth/email/send', post({ email: 'verify@example.com' }), env)).status).toBe(200);
  for (let i = 0; i < 5; i++) {
    const response = await app.request('/v1/auth/email/verify', post({ email: 'verify@example.com', otp: '000000' }), env);
    expect(response.status).toBe(400);
    expect(await response.json() as any).toEqual({ error: 'bad_request', detail: "Couldn't verify the code. Try again." });
  }
  const blocked = await app.request('/v1/auth/email/verify', post({ email: 'verify@example.com', otp: '000000' }), env);
  expect(blocked.status).toBe(429);
  expect(blocked.headers.get('Retry-After')).toBeTruthy();
}));

test('one caller cannot use up another\'s code checks for an address; the address keeps a ceiling across callers', () => withData(async data => {
  const env = makeEnv(data), app = createApp({ data: () => data });
  const from = (ip: string, body: unknown) => ({ ...post(body), headers: { 'Content-Type': 'application/json', 'cf-connecting-ip': ip } });
  const guess = (ip: string) => app.request('/v1/auth/email/verify', from(ip, { email: 'verify@example.com', otp: '000000' }), env);
  for (let i = 0; i < 5; i++) expect((await guess('198.51.100.1')).status).toBe(400);
  expect((await guess('198.51.100.1')).status).toBe(429);
  // The address's owner, somewhere else, still signs in with a fresh code.
  expect((await app.request('/v1/auth/email/send', from('203.0.113.1', { email: 'verify@example.com' }), env)).status).toBe(200);
  const otp = loopsOf(env).outbox.at(-1)!.text.match(/\b\d{6}\b/)![0];
  expect((await app.request('/v1/auth/email/verify', from('203.0.113.1', { email: 'verify@example.com', otp }), env)).status).toBe(200);
  // Callers past their own budget draw nothing from the address's, which takes a hundred checks in a window.
  for (let i = 0; i < 20; i++) expect((await guess('198.51.100.1')).status).toBe(429);
  // Six checks reached the address above; these bring it to one short of its ceiling.
  for (let i = 0; i < 93; i++) await consume(data.db, 'email_verify_addr', 'verify@example.com');
  expect((await guess('198.51.100.2')).status).toBe(400);
  expect((await guess('198.51.100.3')).status).toBe(429);
}));

test('21st publish is blocked before tar write', () => withData(async data => {
  const env = makeEnv(data), actor = await publisher(data, env, 'alice');
  const built = await uploadTree(data, env, actor, files());
  for (let i = 0; i < 20; i++) expect((await consume(data.db, 'publish_user_hour', actor.id)).ok).toBe(true);
  const response = await publishRequest(data, env, actor, 'demo', built.commitSha);
  expect(response.status).toBe(429);
  expect(response.headers.get('Retry-After')).toBeTruthy();
  expect(await response.json() as any).toEqual({ error: 'rate_limited' });
  expect((await env.TARS.list()).objects).toHaveLength(0);
}));

test('one report per repository per IP each day', () => withData(async data => {
  const env = makeEnv(data), actor = await publisher(data, env, 'alice');
  const built = await uploadTree(data, env, actor, files());
  expect((await publishRequest(data, env, actor, 'demo', built.commitSha)).status).toBe(201);
  const app = createApp({ data: () => data });
  const first = await app.request('/v1/store/x/alice/demo/report', post({ reason: 'problem' }), env);
  expect(first.status).toBe(204);
  const second = await app.request('/v1/store/x/alice/demo/report', post({ reason: 'problem' }), env);
  expect(second.status).toBe(429);
  expect(second.headers.get('Retry-After')).toBeTruthy();
  expect(await second.json() as any).toEqual({ error: 'rate_limited' });
  expect(await data.db.select().from(reports)).toHaveLength(1);
}));

test('an IPv6 caller is limited as its /64, however the address is written; IPv4 stays one address', () => withData(async data => {
  const env = makeEnv(data), actor = await publisher(data, env, 'alice');
  const built = await uploadTree(data, env, actor, files());
  expect((await publishRequest(data, env, actor, 'demo', built.commitSha)).status).toBe(201);
  const edge: string[] = [];
  env.RL_AUTH = { limit: async ({ key }: { key: string }) => { edge.push(key); return { success: true }; } } as RateLimit;
  const app = createApp({ data: () => data });
  const report = async (ip: string) => (await app.request('/v1/store/x/alice/demo/report',
    { ...post({ reason: 'problem' }), headers: { 'Content-Type': 'application/json', 'cf-connecting-ip': ip } }, env)).status;
  expect(await report('2001:db8:0:1::1')).toBe(204);
  for (const same of ['2001:db8:0:1:aaaa:bbbb:cccc:dddd', '2001:0DB8:0000:0001:0000:0000:0000:0002', '2001:db8:0:1:1::'])
    expect([same, await report(same)]).toEqual([same, 429]);
  for (const other of ['2001:db8:0:2::1', '2001:db8::1', '::1', '203.0.113.1', '203.0.113.2'])
    expect([other, await report(other)]).toEqual([other, 204]);
  expect(new Set(edge)).toEqual(new Set(['2001:db8:0:1::/64', '2001:db8:0:2::/64', '2001:db8:0:0::/64', '0:0:0:0::/64', '203.0.113.1', '203.0.113.2']));
}));
