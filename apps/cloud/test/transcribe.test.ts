import { expect, test } from 'bun:test';
import { eq, ne } from 'drizzle-orm';
import { withData } from './db';
import { billing, buyPack, periodOf, stack, subscribe, type Stack } from './billing-helpers';
import { creditLedger } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';
import { flac } from './flac-fixture';
import { FrameCounter, STREAMINFO_BYTES, foreignSamples, slackSamples, streamInfo } from '../src/transcribe/flac';
import { TRANSCRIBE_MODEL, billedSeconds, costNano } from '../src/transcribe/meter';
import { sweepHolds } from '../src/billing/ledger';
import { SCRIBE_WORDS } from '../scripts/ai-simulator';

const upload = (s: Stack, audio: Uint8Array, headers: Record<string, string> = {}) =>
  s.app.request('/v2/transcribe', { method: 'POST', body: audio as unknown as BodyInit, headers: { ...s.user.headers, 'content-type': 'audio/flac', 'content-length': String(audio.length), ...headers } }, s.env);
/** `bytes` in pieces of `size`. */
function* pieces(bytes: Uint8Array, size: number) { for (let at = 0; at < bytes.length; at += size) yield bytes.subarray(at, Math.min(bytes.length, at + size)); }
/** The upload arriving `size` bytes at a time. */
const uploadInPieces = (s: Stack, audio: Uint8Array, size: number, headers: Record<string, string> = {}) => {
  const rest = pieces(audio, size);
  const body = new ReadableStream<Uint8Array>({ pull(controller) { const next = rest.next(); if (next.done) controller.close(); else controller.enqueue(next.value.slice()); } });
  return s.app.request('/v2/transcribe', { method: 'POST', body, duplex: 'half', headers: { ...s.user.headers, 'content-type': 'audio/flac', 'content-length': String(audio.length), ...headers } } as RequestInit, s.env);
};
/** What the frame headers of `audio` add up to, counted `size` bytes at a time. */
function counted(audio: Uint8Array, size = audio.length) {
  const counter = new FrameCounter(streamInfo(audio)!);
  for (const piece of pieces(audio.subarray(STREAMINFO_BYTES), size)) counter.push(piece);
  counter.end();
  return { own: counter.samples, foreign: counter.foreign };
}
const measured = (audio: Uint8Array, size = audio.length) => counted(audio, size).own;
/** The seconds a hold covers: the declared length and the slack its measure is allowed. */
const held = (audio: Uint8Array) => (streamInfo(audio)!.totalSamples + slackSamples(audio.length)) / 16_000;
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

test('FLAC: STREAMINFO declares the length, and the frame headers measure it however the bytes arrive', () => {
  const audio = flac(10);
  expect(streamInfo(audio)).toMatchObject({ sampleRate: 16_000, channels: 1, bitsPerSample: 16, totalSamples: 160_000, maxBlock: 4096 });
  expect(streamInfo(new TextEncoder().encode('RIFF....WAVEfmt '.repeat(4)))).toBeNull();
  // Whole, or in pieces that cut every header at every byte.
  for (const seconds of [0.001, 0.2, 1, 10]) {
    const file = flac(seconds);
    for (const size of [1, 2, 3, 7, 15, 16, 17, 4099, file.length]) expect(measured(file, size)).toBe(Math.round(seconds * 16_000));
  }
  // The measure is the frames' own: not what STREAMINFO declares, nor what the frames' numbers suggest.
  expect(streamInfo(flac(10, { declare: 16_000 }))!.totalSamples).toBe(16_000);
  expect(measured(flac(10, { declare: 16_000 }))).toBe(160_000);
  expect(measured(flac(10, { number: () => 0 }))).toBe(160_000);
  expect(measured(flac(10, { number: frame => 39 - frame }), 5)).toBe(160_000);
  // A number of any coded length (one to four bytes here).
  expect(measured(flac(2, { number: frame => [0x7f, 0x80, 0x7ff, 0x800, 0xffff, 0x10000, 0x1fffff, 0][frame]! }), 9)).toBe(32_000);
  // A frame counts by its header alone: a damaged footer changes nothing; a header with a wrong CRC-8, or cut by
  // the end of the stream, is no frame.
  const footer = audio.slice(); footer[footer.length - 1]! ^= 0xff;
  expect(measured(footer)).toBe(160_000);
  const header = audio.slice(); header[STREAMINFO_BYTES + 7]! ^= 0xff;
  expect(measured(header)).toBe(160_000 - 4096);
  expect(measured(new Uint8Array([...audio, 0xff, 0xf8, 0x70, 0x08, 0x00]), 3)).toBe(160_000);
  // Bytes inside a frame that read as a header count as one, by the size they state.
  expect(measured(flac(10, { decoys: [65_536, 0, 4096] }), 11)).toBe(160_000 + 65_536 + 4096);
  // Frames that name the stream's own rate are its own; those that name another count apart, by how long they play.
  expect(counted(flac(10, { rateCode: 5 }), 7)).toEqual({ own: 160_000, foreign: 0 });
  expect(counted(flac(10, { rateCode: 4 }), 7)).toEqual({ own: 0, foreign: 320_000 });
  expect(counted(flac(10, { decoys: [65_536, 0, 4096], decoyRateCode: 8 }), 11)).toEqual({ own: 160_000, foreign: (65_536 + 4096) / 2 });
  // The slack: three of the largest blocks and a sample for every 64 bytes.
  expect(slackSamples(0)).toBe(196_608);
  expect(slackSamples(64 * 1024 * 1024)).toBe(196_608 + 1024 * 1024);
  expect(foreignSamples(160_000, 0)).toBe(40_000 + 196_608);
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
      // One ledger row: the hold (the declared length and its slack) became the spend of the audio's exact length
      // (62 billed seconds), not estimated, on the plan's credits.
      const [row] = await rows(data);
      expect(row).toMatchObject({ kind: 'spend', model: TRANSCRIBE_MODEL, costNanoUsd: costNano(62), holdNanoUsd: costNano(held(audio)), extraNanoUsd: 0, estimated: false, usageSource: 'reported', inputTokens: 62, idempotencyKey: `transcribe:${s.user.id}:clip-0001-abcdef` });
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
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: 'request:most', credits: 0, costNanoUsd: 999 * CREDIT_NANO_USD, model: 'openai/gpt-6.2-sol', ...period });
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

test('a file that carries more audio than it declares is refused: the provider never gets the whole of it, no transcript comes back, and no more than its hold is spent', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const refused = async (r: Response, audio: Uint8Array, id: string) => {
        expect(r.status).toBe(400);
        expect(await r.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'audio_format' } });
        expect(s.ai.transcriptions).toHaveLength(0);
        const [row] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `transcribe:${s.user.id}:${id}`));
        expect(row).toMatchObject({ kind: 'spend', costNanoUsd: costNano(held(audio)), holdNanoUsd: costNano(held(audio)), estimated: true, usageSource: 'hold' });
      };
      // Two minutes declared as one second, whole and a few bytes at a time.
      const long = flac(120, { declare: 16_000 });
      await refused(await upload(s, long, { 'x-powermove-request-id': 'understated-01' }), long, 'understated-01');
      await refused(await uploadInPieces(s, long, 4099, { 'x-powermove-request-id': 'understated-02' }), long, 'understated-02');
      // The same with frames numbered as if the audio never went on.
      const numbered = flac(120, { declare: 16_000, number: () => 0 });
      await refused(await upload(s, numbered, { 'x-powermove-request-id': 'understated-03' }), numbered, 'understated-03');
      // Frames inside other frames' audio count too.
      const nested = flac(10, { decoys: new Array(8).fill(65_536) });
      await refused(await upload(s, nested, { 'x-powermove-request-id': 'understated-04' }), nested, 'understated-04');
      // So do frames marked with another rate, by how long they play.
      const slower = flac(20, { rateCode: 4 });
      await refused(await uploadInPieces(s, slower, 4099, { 'x-powermove-request-id': 'understated-05' }), slower, 'understated-05');
      // What the five cost is their holds, a few seconds each: nothing like the audio they carried.
      const state = await billing(s);
      expect(state.credits.used).toBe(Math.ceil((3 * costNano(held(long)) + costNano(held(nested)) + costNano(held(slower))) / CREDIT_NANO_USD));
      expect(held(long)).toBeLessThan(20);
    } finally { await s.stop(); }
  }));

test('an honest file is accepted and billed for its length, at any size and however it arrives', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      let n = 0;
      const accepted = async (r: Response, audio: Uint8Array, seconds: number) => {
        expect(r.status).toBe(200);
        const body = await r.json() as any;
        expect(body.words.filter((w: any) => w.type === 'word').map((w: any) => w.text)).toEqual(SCRIBE_WORDS);
        expect(body.billing).toEqual({ seconds: billedSeconds(seconds), credits: costNano(seconds) / CREDIT_NANO_USD });
        expect(s.ai.transcriptions).toHaveLength(++n);
        expect(s.ai.transcriptions.at(-1)!.bytes).toBe(audio.length);
        const [row] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `transcribe:${s.user.id}:${r.headers.get('x-powermove-request-id')}`));
        expect(row).toMatchObject({ kind: 'spend', costNanoUsd: costNano(seconds), holdNanoUsd: costNano(held(audio)), estimated: false, usageSource: 'reported', inputTokens: billedSeconds(seconds) });
      };
      for (const seconds of [0.2, 1, 30.4, 90]) {
        const audio = flac(seconds);
        await accepted(await upload(s, audio), audio, seconds);
      }
      // In pieces that cut frame headers apart.
      const short = flac(1.3), audio = flac(30.4);
      await accepted(await uploadInPieces(s, short, 5), short, 1.3);
      await accepted(await uploadInPieces(s, audio, 4099), audio, 30.4);
      // Frame numbers that say nothing true are not held against it.
      const numbered = flac(30.4, { number: () => 7 });
      await accepted(await upload(s, numbered), numbered, 30.4);
      // Audio bytes that read as frame headers are counted as audio: within the slack the file goes through and
      // pays for them (here two of the largest, 8.2 seconds).
      const noisy = flac(30.4, { decoys: [65_536, 0, 65_536] });
      await accepted(await uploadInPieces(s, noisy, 4099), noisy, 30.4 + 2 * 65_536 / 16_000);
      // Those that name another rate, as the bytes of near-silence do by the dozen, are not paid for.
      const quiet = flac(60, { decoys: new Array(6).fill(65_536), decoyRateCode: 8 });
      await accepted(await uploadInPieces(s, quiet, 4099), quiet, 60);
      // Unless they are the file: a clip too short to refuse pays for as long as it plays.
      const slower = flac(5, { rateCode: 4 });
      await accepted(await upload(s, slower), slower, 10);
    } finally { await s.stop(); }
  }));

test('a hold whose request never settled is swept into a spend of the whole hold', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const period = await periodOf(data, s.user.id);
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'hold', usage: 'transcription', idempotencyKey: `transcribe:${s.user.id}:lost-000001`, credits: 0, model: TRANSCRIBE_MODEL, holdNanoUsd: costNano(30), holdExpiresAt: new Date(Date.now() - 1000), ...period });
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
      // A length STREAMINFO leaves unknown (zero) is no length to hold for.
      expect(await reason(await upload(s, flac(2, { declare: 0 })))).toBe('audio_format');
      const mp4 = new Uint8Array(4096); mp4.set(new TextEncoder().encode('\0\0\0 ftypisom'));
      expect(await reason(await upload(s, mp4))).toBe('audio_format');
      expect(await reason(await upload(s, flac(2), { 'content-type': 'video/mp4' }))).toBe('content_type');
      expect(await reason(await upload(s, flac(2), { 'content-type': 'audio/l16' }))).toBe('content_type');
      expect((await upload(s, flac(2), { 'content-length': String(200 * 1024 * 1024) })).status).toBe(413);
      expect(s.ai.transcriptions).toHaveLength(0);
      // Three transcriptions in flight: a fourth waits (429); an Aero call is not held up by them.
      const period = await periodOf(data, s.user.id);
      for (const n of [1, 2, 3]) await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'hold', usage: 'transcription', idempotencyKey: `transcribe:${s.user.id}:running-${n}`, credits: 0, model: TRANSCRIBE_MODEL, holdNanoUsd: 1, holdExpiresAt: new Date(Date.now() + 600_000), ...period });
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
