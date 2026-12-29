import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { createApp } from '../src/app';
import { abuseCounters, creditLedger } from '../src/db/schema';
import { DEADLINES } from '../src/aero/meter';
import { Replay } from '../src/aero/recovery';
import { withData } from './db';
import { frames, fxReduce, stack, subscribe } from './billing-helpers';
import { seedSession } from './helpers';

const path = '/v2/aero/chat/completions';
const model = 'anthropic/claude-opus-5-5';
const chat = { model, stream: true, max_completion_tokens: 2_000, messages: [{ role: 'user', content: 'Answer [slow]' }] };

test('Aero resumes after the last complete SSE event, with one dispatch and one settlement', async () =>
  withData(async data => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const other = await seedSession(data, s.env, 'other@example.com');
      const id = 'request-recover-001';
      const h = { 'X-Powermove-Request-Id': id, 'X-Powermove-Stream': 'resume-v1' };
      const headers = { ...h, ...s.user.headers };
      const reader = (await s.request(path, { json: chat }, headers)).body!.getReader();
      const decoder = new TextDecoder();
      let prefix = '';
      while (!prefix.includes('word4')) {
        const { value, done } = await reader.read();
        expect(done).toBeFalse();
        prefix += decoder.decode(value, { stream: true });
      }
      await reader.cancel();
      prefix = prefix.slice(0, prefix.lastIndexOf('\n\n') + 2);
      const offset = { 'X-Powermove-Frame': String(prefix.split('\n\n').length - 1) };
      expect((await s.request(path, {}, { ...h, ...offset })).status).toBe(401);
      expect((await s.request(path, {}, { ...h, ...offset, ...other.headers })).status).toBe(404);
      const tail = await s.request(path, {}, { ...headers, ...offset });
      expect(tail.status).toBe(200);
      const full = prefix + await tail.text();
      fxReduce(await frames(new Response(full)));
      expect((full.match(/word4 /g) ?? []).length).toBe(1);
      expect(full).toContain('word59 ');
      expect(await (await s.request(path, {}, { ...headers, 'X-Powermove-Frame': '0' })).text()).toEqual(full);
      expect((await s.request(path, { json: chat }, headers)).status).toBe(409);
      const counters = await data.db.select().from(abuseCounters).where(eq(abuseCounters.scope, 'aero_user'));
      expect(counters.reduce((n, row) => n + row.count, 0)).toBe(2);
      expect(s.ai.requests).toHaveLength(1);
      const key = `request:${s.user.id}:${id}`;
      const rows = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, key));
      expect(rows).toHaveLength(1);
      expect(rows[0]).toMatchObject({ usageSource: 'reported', estimated: false, kind: 'spend' });
      s.calls.evict(key);
      expect((await s.request(path, {}, { ...headers, ...offset })).status).toBe(404);
      expect(s.ai.requests).toHaveLength(1);
    } finally { await s.stop(); }
  }));

test('replay is bounded and a cursor cannot skip unseen frames', () => {
  const replay = new Replay();
  expect(() => replay.resume(1)).toThrow();
  replay.append(new Uint8Array((4 << 20) + 1));
  expect(() => replay.resume(0)).toThrow();
});

test('only definitive provider refusals are repairable; failures do not expose SDK text', async () =>
  withData(async data => {
    const s = await stack(data);
    const idle = DEADLINES.idleMs;
    try {
      await subscribe(s);
      const cases = [
        ['http', 'provider_invalid_request', 'none'],
        ['http429', 'provider_rate_limit', 'none'],
        ['http500', 'provider_unavailable', 'hold'],
        ['cut', 'provider_interrupted', 'hold'],
        ['stall', 'provider_timeout', 'hold'],
      ] as const;
      for (const [fail, code, source] of cases) {
        if (fail === 'stall') DEADLINES.idleMs = 100;
        s.ai.queue.push({ fail });
        const id = `request-recover-${fail}`;
        const response = await s.request(path, { json: { ...chat, messages: [{ role: 'user', content: 'Answer' }] } },
          { ...s.user.headers, 'X-Powermove-Request-Id': id, 'X-Powermove-Stream': 'resume-v1' });
        expect((await frames(response)).at(-1)).toEqual({ error: { code, ...(fail === 'http429' && { retryAfter: 2 }) } });
        const [row] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `request:${s.user.id}:${id}`));
        expect(row?.usageSource).toBe(source);
      }
      expect(s.ai.requests).toHaveLength(cases.length);
    } finally { DEADLINES.idleMs = idle; await s.stop(); }
  }));

test('an unavailable session store is not a revoked account', async () =>
  withData(async data => {
    const s = await stack(data);
    try {
      const app = createApp({ data: () => ({ ...data, get db(): never { throw new Error('offline'); } }) });
      for (const [route, method] of [[path], ['/v2/aero/models'], ['/v2/billing'], ['/v1/me'], ['/v2/transcribe', 'POST'], ['/v1/installs', 'POST']] as const) {
        const response = await app.request(route, { method: method ?? 'GET', headers: s.user.headers }, s.env);
        expect(response.status).toBe(503);
        expect(await response.json() as unknown).toEqual({ error: { code: 'session_unavailable' } });
      }
      expect(s.ai.requests).toHaveLength(0);
    } finally { await s.stop(); }
  }));
