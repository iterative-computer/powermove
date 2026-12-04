import { expect, test } from 'bun:test';
import { eq, ne } from 'drizzle-orm';
import { withData } from './db';
import { billing, buyPack, periodOf, stack, subscribe, type Stack } from './billing-helpers';
import { creditLedger } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';
import { flac } from './flac-fixture';
import { framesEnd, streamInfo } from '../src/transcribe/flac';
import { TRANSCRIBE_MODEL, billedSeconds, costNano } from '../src/transcribe/meter';
import { sweepHolds } from '../src/billing/ledger';
import { SCRIBE_WORDS } from '../scripts/ai-simulator';

const upload = (s: Stack, audio: Uint8Array, headers: Record<string, string> = {}) =>
  s.app.request('/v2/transcribe', { method: 'POST', body: audio as unknown as BodyInit, headers: { ...s.user.headers, 'content-type': 'audio/flac', 'content-length': String(audio.length), ...headers } }, s.env);
const rows = (data: Parameters<Parameters<typeof withData>[0]>[0]) => data.db.select().from(creditLedger).where(ne(creditLedger.kind, 'grant'));

test('the price: $0.20 an hour, per second rounded up: 40 credits an hour at 1 credit = $0.005', () => {
  expect(costNano(3600)).toBe(200_000_000);
  expect(costNano(3600) / 5_000_000).toBe(40);
  expect(costNano(600)).toBe(Math.ceil(600 * 200_000_000 / 3600)); // ~3.3 cents for a 10-minute clip
  expect(billedSeconds(59.01)).toBe(60);
  expect(billedSeconds(60)).toBe(60);
  expect(costNano(0.2)).toBe(costNano(1));
  expect(costNano(1)).toBe(55_556);
});

test('FLAC: STREAMINFO and the last frame headers say how long the audio is', () => {
  const audio = flac(10);
  const info = streamInfo(audio)!;
  expect(info).toMatchObject({ sampleRate: 16_000, channels: 1, bitsPerSample: 16, totalSamples: 160_000, maxBlock: 4096 });
  expect(framesEnd(audio.subarray(audio.length - 64 * 1024), info)).toBe(160_000);
  // A file that understates its length in STREAMINFO is still read to its real end by its frames.
  const liar = flac(10, { declare: 16_000 });
  expect(streamInfo(liar)!.totalSamples).toBe(16_000);
  expect(framesEnd(liar.subarray(liar.length - 64 * 1024), streamInfo(liar)!)).toBe(160_000);
  expect(streamInfo(new TextEncoder().encode('RIFF....WAVEfmt '.repeat(4)))).toBeNull();
});

test('Free accounts get plan_required; nothing reaches the provider', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const r = await upload(s, flac(5));
      expect(r.status).toBe(402);
      expect(await r.json() as unknown).toEqual({ error: { code: 'plan_required' } });
      expect(s.ai.transcriptions).toHaveLength(0);
      expect(await rows(data)).toHaveLength(0);
      // Signed out: 401.
      const out = await s.app.request('/v2/transcribe', { method: 'POST', body: flac(1) as unknown as BodyInit, headers: { 'content-type': 'audio/flac', 'content-length': String(flac(1).length) } }, s.env);
      expect(out.status).toBe(401);
    } finally { await s.stop(); }
  }));

test('Aerolite: the words come back in Scribe’s shape, the Worker’s key goes upstream, and the exact cost is spent from the same credits as inference', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const audio = flac(61.5);
      const r = await upload(s, audio, { 'x-powermove-request-id': 'clip-0001-abcdef', 'x-powermove-language': 'en' });
      expect(r.status).toBe(200);
      expect(r.headers.get('x-powermove-request-id')).toBe('clip-0001-abcdef');
      const body = await r.json() as any;
      expect(body.language_code).toBe('en');
      expect(body.words.filter((w: any) => w.type === 'word').map((w: any) => w.text)).toEqual(SCRIBE_WORDS);
      expect(body.words[0]).toMatchObject({ type: 'word', speaker_id: 'speaker_0', logprob: -0.01 });
      expect(body.words.some((w: any) => w.type === 'audio_event')).toBe(true);
      expect(body.billing).toEqual({ seconds: 62, credits: costNano(62) / CREDIT_NANO_USD });
      // Upstream: the Worker's own key, Scribe v3, word times, verbatim with sound tags, speakers, the language;
      // the FLAC as uploaded, byte for byte.
      const [sent] = s.ai.transcriptions;
      expect(sent!.headers['xi-api-key']).toBe('simulator-elevenlabs');
      expect(sent!.fields).toEqual({ model_id: 'scribe_v3', timestamps_granularity: 'word', tag_audio_events: 'true', diarize: 'true', language_code: 'en' });
      expect(sent!.bytes).toBe(audio.length);
      expect(sent!.seconds).toBe(61.5);
      // One ledger row: the hold became its spend, exact (62 billed seconds), not estimated, on the plan's credits.
      const [row] = await rows(data);
      expect(row).toMatchObject({ kind: 'spend', model: TRANSCRIBE_MODEL, costNanoUsd: costNano(62), holdNanoUsd: costNano(62), extraNanoUsd: 0, estimated: false, usageSource: 'reported', inputTokens: 62, idempotencyKey: `transcribe:${s.user.id}:clip-0001-abcdef` });
      // Settings › Account: one pool, transcription shown beside inference.
      const state = await billing(s);
      const used = Math.ceil(costNano(62) / CREDIT_NANO_USD);
      expect(state.credits.used).toBe(used);
      expect(state.usage).toEqual({ inference: 0, transcription: used });
    } finally { await s.stop(); }
  }));

test('the hold comes first: a balance that can’t cover the audio is refused before it is sent; plan credits first, then extra usage', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const period = await periodOf(data, s.user.id);
      // Spend all but 1 credit of the plan.
      await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'spend', idempotencyKey: 'request:most', credits: 0, costNanoUsd: 999 * CREDIT_NANO_USD, model: 'openai/gpt-6.2-sol', ...period });
      // A minute costs over 3 fixture credits: refused, nothing sent, nothing held.
      let r = await upload(s, flac(60));
      expect(r.status).toBe(402);
      expect(await r.json() as unknown).toEqual({ error: { code: 'credits_exhausted' } });
      expect(s.ai.transcriptions).toHaveLength(0);
      expect(await rows(data)).toHaveLength(1);
      // With extra usage the same audio goes through: the last plan credit first, the rest from extra usage.
      await buyPack(s);
      r = await upload(s, flac(60), { 'x-powermove-request-id': 'clip-extra-0001' });
      expect(r.status).toBe(200);
      const [row] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `transcribe:${s.user.id}:clip-extra-0001`));
      expect(row!.costNanoUsd).toBe(costNano(60));
      expect(row!.extraNanoUsd).toBe(costNano(60) - CREDIT_NANO_USD);
    } finally { await s.stop(); }
  }));

test('idempotent by request id: a repeat is 409 and never runs or bills twice', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const audio = flac(4);
      expect((await upload(s, audio, { 'x-powermove-request-id': 'same-request-01' })).status).toBe(200);
      const again = await upload(s, audio, { 'x-powermove-request-id': 'same-request-01' });
      expect(again.status).toBe(409);
      expect(await again.json() as unknown).toEqual({ error: { code: 'duplicate_request' } });
      expect(s.ai.transcriptions).toHaveLength(1);
      expect(await rows(data)).toHaveLength(1);
      // A bad id is a 400 before anything is held.
      const bad = await upload(s, audio, { 'x-powermove-request-id': 'no spaces allowed' });
      expect(bad.status).toBe(400);
      expect(await bad.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'request_id' } });
    } finally { await s.stop(); }
  }));

test('a definitive refusal costs nothing; a failure is billed at its hold (uncertain metering); garbage is a failure', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      s.ai.scribeQueue.push('http400', 'http500', 'garbage');
      let r = await upload(s, flac(10), { 'x-powermove-request-id': 'refused-000001' });
      expect(r.status).toBe(400);
      expect(await r.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'audio_format' } });
      r = await upload(s, flac(10), { 'x-powermove-request-id': 'failed-0000001' });
      expect(r.status).toBe(502);
      expect(await r.json() as unknown).toEqual({ error: { code: 'upstream_error' } });
      r = await upload(s, flac(10), { 'x-powermove-request-id': 'garbage-000001' });
      expect(r.status).toBe(502);
      const byKey = Object.fromEntries((await rows(data)).map(row => [row.idempotencyKey.split(':').at(-1), row]));
      expect(byKey['refused-000001']).toMatchObject({ kind: 'spend', costNanoUsd: 0, estimated: false, usageSource: 'none' });
      expect(byKey['failed-0000001']).toMatchObject({ kind: 'spend', costNanoUsd: costNano(10), estimated: true, usageSource: 'hold' });
      expect(byKey['garbage-000001']).toMatchObject({ kind: 'spend', costNanoUsd: costNano(10), estimated: true });
    } finally { await s.stop(); }
  }));

test('a hold whose request never settled is swept into a spend of the whole hold', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const period = await periodOf(data, s.user.id);
      await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'hold', idempotencyKey: `transcribe:${s.user.id}:lost-000001`, credits: 0, model: TRANSCRIBE_MODEL, holdNanoUsd: costNano(30), holdExpiresAt: new Date(Date.now() - 1000), ...period });
      expect(await sweepHolds(data.db)).toBe(1);
      const [row] = await rows(data);
      expect(row).toMatchObject({ kind: 'spend', costNanoUsd: costNano(30), estimated: true });
    } finally { await s.stop(); }
  }));

test('only mono 16 kHz FLAC is forwarded, never video or raw audio; transcriptions keep their own in-flight limit', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const reason = async (r: Response) => ((await r.json()) as any).error.reason;
      expect(await reason(await upload(s, flac(2, { channels: 2 })))).toBe('audio_format');
      expect(await reason(await upload(s, flac(2, { rate: 44_100 })))).toBe('audio_format');
      const mp4 = new Uint8Array(4096); mp4.set(new TextEncoder().encode('\0\0\0 ftypisom'));
      expect(await reason(await upload(s, mp4))).toBe('audio_format');
      expect(await reason(await upload(s, flac(2), { 'content-type': 'video/mp4' }))).toBe('content_type');
      expect(await reason(await upload(s, flac(2), { 'content-type': 'audio/l16' }))).toBe('content_type');
      expect((await upload(s, flac(2), { 'content-length': String(200 * 1024 * 1024) })).status).toBe(413);
      expect(s.ai.transcriptions).toHaveLength(0);
      // Three transcriptions in flight: a fourth waits (429); an Aero call is not held up by them.
      const period = await periodOf(data, s.user.id);
      for (const n of [1, 2, 3]) await data.db.insert(creditLedger).values({ userId: s.user.id, kind: 'hold', idempotencyKey: `transcribe:${s.user.id}:running-${n}`, credits: 0, model: TRANSCRIBE_MODEL, holdNanoUsd: 1, holdExpiresAt: new Date(Date.now() + 600_000), ...period });
      const busy = await upload(s, flac(2));
      expect(busy.status).toBe(429);
      expect(await busy.json() as unknown).toEqual({ error: { code: 'too_many_calls' } });
      const chat = await s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6.2-sol', stream: true, messages: [{ role: 'user', content: 'hi' }] } });
      expect(chat.status).toBe(200);
      await chat.text();
    } finally { await s.stop(); }
  }));

test('without the provider key the route is unavailable, before anything is read or held', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      s.env.ELEVENLABS_API_KEY = undefined;
      const r = await upload(s, flac(2));
      expect(r.status).toBe(503);
      expect(await r.json() as unknown).toEqual({ error: { code: 'transcription_unavailable' } });
      // A base URL off this machine is refused too: the key never leaves for anywhere else.
      s.env.ELEVENLABS_API_KEY = 'simulator-elevenlabs';
      s.env.ELEVENLABS_BASE_URL = 'https://example.com';
      expect((await upload(s, flac(2))).status).toBe(503);
      expect(await rows(data)).toHaveLength(0);
    } finally { await s.stop(); }
  }));
