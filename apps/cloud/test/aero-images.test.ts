import { afterEach, expect, test } from 'bun:test';
import { eq, ne } from 'drizzle-orm';
import { withData } from './db';
import { billing, stack, subscribe, type Stack } from './billing-helpers';
import { seedSession } from './helpers';
import { CREDIT_NANO_USD, PRICING_JSON } from './pricing';
import { creditLedger } from '../src/db/schema';
import type { Data } from '../src/db/client';
import { consume } from '../src/abuse';
import { AERO_BODY_BYTES } from '../src/body';
import type { CallState } from '../src/aero/call';
import { AeroImage, IMAGE_TIMING } from '../src/aero/image-call';
import { openaiOutputTokens, readAnswer } from '../src/aero/imagegen';
import { type ImageScript, jpegHeader, stripedPng, tokens } from '../scripts/ai-simulator';

const path = '/v2/aero/images';
const TIMING = { ...IMAGE_TIMING };
afterEach(() => { Object.assign(IMAGE_TIMING, TIMING); });

let made = 0;
/** A request id like the app's: `aero-image-<32 hex>`. */
const newId = () => `aero-image-${(++made).toString(16).padStart(32, '0')}`;
const headersFor = (s: Stack, id: string | null) => ({ ...s.user.headers, 'x-powermove-client': 'desktop/1.0.0', ...(id !== null && { 'x-powermove-request-id': id }) });
/** POST /v2/aero/images as the app sends it (a string body goes as it is). */
const post = (s: Stack, body: unknown, id: string | null = newId()) => s.request(path, { method: 'POST', body: typeof body === 'string' ? body : JSON.stringify(body) }, headersFor(s, id));
const keyOf = (s: Stack, id: string) => `image:${s.user.id}:${id}`;
const rows = (data: Data) => data.db.select().from(creditLedger).where(ne(creditLedger.kind, 'grant'));
const rowOf = async (data: Data, s: Stack, id: string) => (await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, keyOf(s, id))))[0];
const base64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

/** A WebP's header (RIFF, then VP8X with the canvas size): what a reference image is judged by. */
function webp(width: number, height: number): string {
  const bytes = new Uint8Array(30);
  const view = new DataView(bytes.buffer);
  bytes.set([...'RIFF'].map(c => c.charCodeAt(0)), 0);
  view.setUint32(4, 22, true);
  bytes.set([...'WEBPVP8X'].map(c => c.charCodeAt(0)), 8);
  view.setUint32(16, 10, true);
  for (const [at, value] of [[24, width - 1], [27, height - 1]] as const) bytes.set([value & 0xff, (value >> 8) & 0xff, value >> 16], at);
  return base64(bytes);
}

/** An answered image's type and size, read from its own bytes (not by the Worker's reader). */
function decoded(data: string): { mime: string; width: number; height: number } {
  const bytes = Buffer.from(data, 'base64');
  expect(bytes.toString('base64')).toBe(data);
  if (bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) {
    expect(bytes.subarray(12, 16).toString('latin1')).toBe('IHDR');
    return { mime: 'image/png', width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
  }
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff && bytes[3] === 0xc0) return { mime: 'image/jpeg', width: bytes.readUInt16BE(9), height: bytes.readUInt16BE(7) };
  throw new Error('neither a PNG nor a JPEG');
}

/** Waits for `check` (polling), failing after a few seconds. */
async function until(check: () => boolean) {
  const end = Date.now() + 5_000;
  while (!check()) { if (Date.now() > end) throw new Error('timed out'); await Bun.sleep(5); }
}

test('image objects share a byte budget while reading different requests', async () => {
  const ctx = { storage: { get: async () => undefined } } as unknown as CallState;
  const primary = new AeroImage(ctx, {} as CloudflareBindings);
  const secondary = new AeroImage(ctx, {} as CloudflareBindings);
  const request = (id: string, body: BodyInit) => new Request('https://aero-image/', {
    method: 'POST', body,
    headers: { 'X-Powermove-User': 'test', 'X-Powermove-Request-Id': id, 'X-Powermove-Key': `image:test:${id}` },
  });
  const chunk = new Uint8Array(2 * 1024 * 1024);
  let stream!: ReadableStreamDefaultController<Uint8Array>;
  let pulled!: () => void;
  const consuming = new Promise<void>(resolve => { pulled = resolve; });
  const pending = primary.fetch(request('first', new ReadableStream<Uint8Array>({
    start(controller) { stream = controller; controller.enqueue(chunk); },
    pull() { pulled(); },
  })));
  try {
    await consuming;
    await Bun.sleep(0);
    let cancelled = false;
    const refused = await secondary.fetch(request('second', new ReadableStream<Uint8Array>({
      start(controller) { controller.enqueue(chunk); },
      cancel() { cancelled = true; },
    })));
    expect(refused.status).toBe(429);
    expect(refused.headers.get('retry-after')).toBe('2');
    expect(await refused.json()).toMatchObject({ error: { code: 'rate_limited', retryAfter: 2, detail: { cause: 'too_many_requests' } } });
    expect(cancelled).toBe(true);
  } finally {
    stream.close();
    expect((await pending).status).toBe(400);
  }
  expect((await secondary.fetch(request('second', chunk))).status).toBe(400);
});

test('an oversized provider stream is cancelled and keeps the image error shape', async () => {
  const chunk = new Uint8Array(16 * 1024 * 1024);
  let cancelled = false;
  const response = new Response(new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(chunk);
      controller.enqueue(chunk);
    },
    cancel() { cancelled = true; },
  }));
  expect(await readAnswer('openai', response)).toMatchObject({
    kind: 'failed', error: { status: 502, code: 'provider_error', detail: { cause: 'provider_failed', provider: 'openai', status: 200 } },
  });
  expect(cancelled).toBe(true);

  const limited = new Response(null, { status: 429, headers: { 'content-length': String(2 ** 30), 'retry-after': '7' } });
  expect(await readAnswer('google', limited)).toMatchObject({
    kind: 'answered', error: { status: 429, code: 'rate_limited', retryAfter: 7, detail: { cause: 'provider_rate_limit' } },
  });
});

test('the models list: image models with bare ids and one default, available when keyed and priced', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const listed = async () => await (await s.request('/v2/aero/models')).json() as { data: any[]; images: any[] };
      const { data: chat, images } = await listed();
      expect(chat.map(m => m.id)).toEqual(['openai/gpt-6.2-sol', 'openai/gpt-6.3-astra', 'openai/gpt-6.2-astra', 'openai/gpt-6-luna', 'anthropic/claude-opus-5-5', 'anthropic/claude-sonnet-5-5']);
      // A typical image (16:9, before its prompt): GPT Image at medium is 1,212 image tokens at $30/M (36.4 fixture
      // credits); Nano Banana 3 1,120 at $30/M; Nano Banana Pro 1,120 at $120/M.
      expect(images).toEqual([
        { id: 'gpt-image-2.6-sunburst', name: 'GPT Image 2.6 Sunburst', provider: 'openai', default: true, available: true, credits: { perImage: 36.4 } },
        { id: 'gpt-image-2.6-flare', name: 'GPT Image 2.6 Flare', provider: 'openai', available: true, credits: { perImage: 36.4 } },
        { id: 'nano-banana-3', name: 'Nano Banana 3', provider: 'google', available: true, credits: { perImage: 33.6 } },
        { id: 'nano-banana-pro', name: 'Nano Banana Pro', provider: 'google', available: true, credits: { perImage: 134.4 } },
      ]);
      expect(images.filter(m => m.default)).toHaveLength(1);
      for (const m of images) expect(m.id).toMatch(/^[a-z0-9][a-z0-9.-]+$/);
      // Without the Gemini key, Nano Banana is listed, unavailable, with a reason.
      s.env.GEMINI_API_KEY = undefined;
      expect((await listed()).images.map(m => [m.id, m.available, m.reason ?? null])).toEqual([
        ['gpt-image-2.6-sunburst', true, null], ['gpt-image-2.6-flare', true, null],
        ['nano-banana-3', false, 'Nano Banana 3 isn’t available right now.'], ['nano-banana-pro', false, 'Nano Banana Pro isn’t available right now.'],
      ]);
      // Pricing without image prices: every image model is unavailable, without a credits figure; chat is unchanged.
      const { images: _prices, ...chatOnly } = JSON.parse(PRICING_JSON);
      s.env.AERO_PRICING = JSON.stringify(chatOnly);
      const unpriced = await listed();
      expect(unpriced.data).toEqual(chat);
      for (const m of unpriced.images) expect(m).toMatchObject({ available: false, reason: `${m.name} isn’t available right now.` });
      expect(unpriced.images.some(m => 'credits' in m)).toBeFalse();
      expect(unpriced.images.filter(m => m.default).map(m => m.id)).toEqual(['gpt-image-2.6-sunburst']);
    } finally { await s.stop(); }
  }));

test('GPT Image: the answer is exactly id, model, images [{data, mime, width, height}], revisedPrompt and credits, billed once at its reported usage', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const id = newId();
      const prompt = 'A lighthouse at dusk, wide shot';
      const r = await post(s, { model: 'gpt-image-2.6-sunburst', prompt, aspect: '16:9' }, id);
      expect(r.status).toBe(200);
      expect(r.headers.get('x-powermove-request-id')).toBe(id);
      expect(r.headers.get('cache-control')).toBe('private, no-store');
      const body = await r.json() as any;
      expect(Object.keys(body).sort()).toEqual(['credits', 'id', 'images', 'model', 'revisedPrompt']);
      expect(body).toMatchObject({ id, model: 'gpt-image-2.6-sunburst', revisedPrompt: prompt });
      expect(body.images).toHaveLength(1);
      expect(Object.keys(body.images[0]).sort()).toEqual(['data', 'height', 'mime', 'width']);
      expect(body.images[0]).toMatchObject({ mime: 'image/png', width: 2048, height: 1152 });
      expect(decoded(body.images[0].data)).toEqual({ mime: 'image/png', width: 2048, height: 1152 });
      // One call to OpenAI's Images API: the aspect at its size, PNG, and a hashed account id for abuse monitoring.
      expect(s.ai.imageCalls).toHaveLength(1);
      const call = s.ai.imageCalls[0]!;
      expect(call.path).toBe('/openai/v1/images/generations');
      expect(call.headers.authorization).toBe('Bearer simulator');
      expect(call.body).toEqual({ model: 'gpt-image-2.6-sunburst', prompt, n: 1, size: '2048x1152', output_format: 'png', safety_identifier: expect.stringMatching(/^[0-9a-f]{32}$/) });
      expect(JSON.stringify(call.body)).not.toContain(s.user.id);
      // Billed at the reported usage: text in at $5/M, the image out at $30/M.
      const output = openaiOutputTokens(2048, 1152, 'medium');
      const cost = tokens(prompt) * 5_000 + output * 30_000;
      expect(await rowOf(data, s, id)).toMatchObject({ kind: 'spend', model: 'image/gpt-image-2.6-sunburst', costNanoUsd: cost, estimated: false, usageSource: 'reported', inputTokens: tokens(prompt), outputTokens: output });
      const after = await billing(s);
      expect(after.credits.remaining).toBe(Math.floor(1000 - cost / CREDIT_NANO_USD));
      expect(body.credits).toEqual({ charged: cost / CREDIT_NANO_USD, remaining: after.credits.remaining });
      // A quality, and OpenAI's own rewrite of the prompt.
      s.ai.imageQueue.push({ revisedPrompt: 'A white lighthouse on a cliff at dusk, wide shot' });
      const low = await post(s, { model: 'gpt-image-2.6-flare', prompt, aspect: '1:1', quality: 'low' });
      expect(low.status).toBe(200);
      expect(await low.json() as unknown).toMatchObject({ model: 'gpt-image-2.6-flare', revisedPrompt: 'A white lighthouse on a cliff at dusk, wide shot', images: [{ mime: 'image/png', width: 1152, height: 1152 }] });
      expect(s.ai.imageCalls[1]!.body).toMatchObject({ model: 'gpt-image-2.6-flare', size: '1152x1152', quality: 'low' });
      // Without a request id the Worker names the request, and says so.
      const unnamed = await post(s, { model: 'gpt-image-2.6-sunburst', prompt }, null);
      expect(unnamed.status).toBe(200);
      const named = unnamed.headers.get('x-powermove-request-id');
      expect(named).toBeTruthy();
      expect((await unnamed.json() as any).id).toBe(named);
      expect(await rows(data)).toHaveLength(3);
    } finally { await s.stop(); }
  }));

test('Nano Banana: Gemini gets the aspect, and the quality as its image size; the answer is its final image, typed by its bytes', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const id = newId();
      const prompt = 'A storyboard frame: two friends on a night bus';
      const r = await post(s, { model: 'nano-banana-3', prompt, aspect: '21:9', quality: 'high' }, id);
      expect(r.status).toBe(200);
      const body = await r.json() as any;
      expect(Object.keys(body).sort()).toEqual(['credits', 'id', 'images', 'model', 'revisedPrompt']);
      expect(body).toMatchObject({ id, model: 'nano-banana-3', revisedPrompt: prompt });
      // The final image, not the thinking's 256x256 draft.
      expect(body.images).toHaveLength(1);
      expect(body.images[0]).toMatchObject({ mime: 'image/png', width: 6256, height: 2688 });
      expect(decoded(body.images[0].data)).toEqual({ mime: 'image/png', width: 6256, height: 2688 });
      const call = s.ai.imageCalls[0]!;
      expect(call.path).toBe('/google/v1/models/gemini-nano-banana-3:generateContent');
      expect(call.headers['x-goog-api-key']).toBe('simulator-gemini');
      expect(call.headers.authorization).toBeUndefined();
      expect(call.body).toEqual({
        contents: [{ role: 'user', parts: [{ text: prompt }] }],
        generationConfig: { responseModalities: ['TEXT', 'IMAGE'], imageConfig: { aspectRatio: '21:9', imageSize: '4K' } },
      });
      // Billed at the reported usage: text in at $1.50/M, thinking and text out at $7.50/M, the 4K image at $30/M.
      expect(await rowOf(data, s, id)).toMatchObject({ kind: 'spend', model: 'image/nano-banana-3', costNanoUsd: tokens(prompt) * 1_500 + (320 + 12) * 7_500 + 3_780 * 30_000, estimated: false, usageSource: 'reported' });
      // Gemini answering a JPEG (its default for opaque images): the type and size come from the bytes.
      s.ai.imageQueue.push({ jpeg: true });
      const jpeg = await post(s, { model: 'nano-banana-pro', prompt, aspect: '1:1', quality: 'medium' });
      expect(jpeg.status).toBe(200);
      const image = (await jpeg.json() as any).images[0];
      expect(image).toMatchObject({ mime: 'image/jpeg', width: 2048, height: 2048 });
      expect(decoded(image.data)).toEqual({ mime: 'image/jpeg', width: 2048, height: 2048 });
      expect(s.ai.imageCalls[1]!.path).toBe('/google/v1/models/gemini-3-pro-image:generateContent');
      expect(s.ai.imageCalls[1]!.body.generationConfig.imageConfig).toEqual({ aspectRatio: '1:1', imageSize: '2K' });
      // No quality: Gemini's own default size.
      expect((await post(s, { model: 'nano-banana-3', prompt })).status).toBe(200);
      expect(s.ai.imageCalls[2]!.body.generationConfig.imageConfig).toEqual({ aspectRatio: '1:1' });
    } finally { await s.stop(); }
  }));

test('reference images are judged by their bytes: PNG, JPEG and WebP go to both providers', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const wide = webp(1600, 900), tall = webp(900, 1600), photo = base64(jpegHeader(800, 1000)), still = base64(stripedPng(640, 640));
      // GPT Image: an edit, each reference a data URL of its real type (the JPEG came labelled PNG). Without an
      // aspect, the first reference's nearest one (16:9).
      const id = newId();
      let r = await post(s, { model: 'gpt-image-2.6-sunburst', prompt: 'Match this style', images: [{ data: wide, mime: 'image/webp' }, { data: photo, mime: 'image/png' }, { data: still, mime: 'image/png' }] }, id);
      expect(r.status).toBe(200);
      expect((await r.json() as any).images[0]).toMatchObject({ width: 2048, height: 1152 });
      expect(s.ai.imageCalls[0]!.path).toBe('/openai/v1/images/edits');
      expect(s.ai.imageCalls[0]!.body).toMatchObject({ size: '2048x1152', images: [{ image_url: `data:image/webp;base64,${wide}` }, { image_url: `data:image/jpeg;base64,${photo}` }, { image_url: `data:image/png;base64,${still}` }] });
      // The references are billed as image input ($8/M; the simulator counts 1,000 tokens each).
      expect((await rowOf(data, s, id))!.costNanoUsd).toBe(tokens('Match this style') * 5_000 + 3_000 * 8_000 + openaiOutputTokens(2048, 1152, 'medium') * 30_000);
      // Nano Banana: inline data after the prompt.
      r = await post(s, { model: 'nano-banana-3', prompt: 'Same character, new pose', images: [{ data: tall, mime: 'image/webp' }, { data: photo, mime: 'image/jpeg' }] });
      expect(r.status).toBe(200);
      expect(s.ai.imageCalls[1]!.body.contents[0].parts).toEqual([{ text: 'Same character, new pose' }, { inlineData: { mimeType: 'image/webp', data: tall } }, { inlineData: { mimeType: 'image/jpeg', data: photo } }]);
      expect(s.ai.imageCalls[1]!.body.generationConfig.imageConfig).toEqual({ aspectRatio: '9:16' });
      const gif = base64(new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x10, 0x00, 0x10, 0x00]));
      const refused: Array<[unknown, string, string]> = [
        [[{ data: gif, mime: 'image/gif' }], 'image_type', 'Reference images must be PNG, JPEG or WebP.'],
        [[{ data: gif, mime: 'image/png' }], 'image_type', 'Reference images must be PNG, JPEG or WebP.'],
        [[{ data: 'not base64!', mime: 'image/png' }], 'image_undecodable', 'A reference image isn’t valid base64. Send it again as standard base64.'],
        [[{ data: base64(new Uint8Array([1, 2, 3, 4, 5, 6])), mime: 'image/png' }], 'image_undecodable', 'A reference image couldn’t be read. Send it as a PNG, JPEG or WebP file.'],
        [[{ data: webp(9000, 100), mime: 'image/webp' }], 'image_too_large', 'A reference image is too large. Keep each one under 8,000 pixels on a side and 40 megapixels.'],
        [Array.from({ length: 5 }, () => ({ data: still, mime: 'image/png' })), 'images', 'Send at most 4 reference images.'],
        [[{ mime: 'image/png' }], 'images', 'Each reference image needs its base64 data and its MIME type.'],
        ['one image', 'images', 'Reference images must be a list.'],
      ];
      for (const [images, cause, reason] of refused) {
        for (const model of ['gpt-image-2.6-sunburst', 'nano-banana-3']) {
          const answer = await post(s, { model, prompt: 'x', images });
          expect(answer.status).toBe(400);
          expect(await answer.json() as unknown).toEqual({ error: { code: 'invalid_request', reason, detail: { cause } } });
        }
      }
      expect(s.ai.imageCalls).toHaveLength(2);
      expect(await rows(data)).toHaveLength(2);
    } finally { await s.stop(); }
  }));

test('a request the Worker won’t send is a 400 invalid_request with a reason for a person, before any hold or call', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const model = 'gpt-image-2.6-sunburst', prompt = 'A red kite';
      const aspects = 'The aspect must be 1:1, 2:3, 3:2, 3:4, 4:3, 4:5, 5:4, 9:16, 16:9 or 21:9.';
      const qualities = 'The quality must be low, medium or high.';
      const unknown = 'This image model isn’t available. Choose another one.';
      const shape = 'The request must be a JSON object with a model and a prompt.';
      const cases: Array<[unknown, string, string]> = [
        [{ model, prompt, aspect: '7:5' }, 'aspect', aspects],
        [{ model, prompt, aspect: 1.5 }, 'aspect', aspects],
        [{ model, prompt, quality: 'ultra' }, 'quality', qualities],
        [{ model, prompt, quality: 'auto' }, 'quality', qualities],
        [{ model: 'pm/gpt-image-2.6-sunburst', prompt }, 'model', unknown],
        [{ model: 'openai/gpt-6.2-sol', prompt }, 'model', unknown],
        [{ prompt }, 'model', 'Choose an image model.'],
        [{ model, prompt: '   ' }, 'prompt', 'Describe the image to make.'],
        [{ model, prompt: 'x'.repeat(32_001) }, 'prompt', 'The prompt is too long. Keep it under 32,000 characters.'],
        [[model, prompt], 'body', shape],
        ['{"model": ', 'body', shape],
      ];
      for (const [body, cause, reason] of cases) {
        const r = await post(s, body);
        expect(r.status).toBe(400);
        expect(r.headers.get('retry-after')).toBeNull();
        expect(await r.json() as unknown).toEqual({ error: { code: 'invalid_request', reason, detail: { cause } } });
      }
      // A refusal isn't kept: the same id, corrected, runs.
      const id = newId();
      expect((await post(s, { model, prompt, aspect: '7:5' }, id)).status).toBe(400);
      expect((await post(s, { model, prompt, aspect: '4:3' }, id)).status).toBe(200);
      const malformed = await post(s, { model, prompt }, 'short');
      expect(malformed.status).toBe(400);
      expect(await malformed.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'The request id must be 8 to 128 letters, digits, periods, underscores, colons or hyphens.', detail: { cause: 'request_id' } } });
      const large = await post(s, 'x'.repeat(AERO_BODY_BYTES + 1));
      expect(large.status).toBe(413);
      expect(await large.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'This request is too large. Send smaller reference images (32 MB in all at most).', detail: { cause: 'too_large' } } });
      const signedOut = await s.request(path, { method: 'POST', body: JSON.stringify({ model, prompt }) }, { 'x-powermove-request-id': newId() });
      expect(signedOut.status).toBe(401);
      expect(await signedOut.json() as unknown).toEqual({ error: { code: 'unauthorized', reason: 'Sign in to Powermove to make images.' } });
      expect(s.ai.imageCalls).toHaveLength(1);
      expect(await rows(data)).toHaveLength(1);
    } finally { await s.stop(); }
  }));

test('a repeated request id is the same call: a re-post after a lost connection waits for it, then replays its answer, billed once', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      IMAGE_TIMING.keepMs = 1_000;
      const id = newId();
      const body = { model: 'gpt-image-2.6-sunburst', prompt: 'A paper boat in the rain', aspect: '4:5', quality: 'medium' };
      // The first attempt's connection drops while the image is made (megabytes, like a real one); the app re-posts.
      s.ai.imageQueue.push({ delayMs: 300, noise: true });
      const lost = post(s, body, id);
      await until(() => s.ai.imageCalls.length === 1);
      const again = await post(s, body, id);
      expect(again.status).toBe(200);
      const answer = await again.json() as any;
      expect(answer).toMatchObject({ id, model: 'gpt-image-2.6-sunburst', images: [{ mime: 'image/png', width: 1344, height: 1680 }] });
      expect(answer.images[0].data.length).toBeGreaterThan(2 * 1024 * 1024);
      expect(decoded(answer.images[0].data)).toEqual({ mime: 'image/png', width: 1344, height: 1680 });
      expect(await (await lost).json() as unknown).toEqual(answer);
      // Once it has finished, a fresh instance answers from the object's storage: the same answer, byte for byte.
      s.images.evict(keyOf(s, id));
      const replay = await post(s, body, id);
      expect(replay.status).toBe(200);
      expect(await replay.json() as unknown).toEqual(answer);
      // The same id with another body is refused.
      const other = await post(s, { ...body, prompt: 'A paper boat in the sun' }, id);
      expect(other.status).toBe(400);
      expect(await other.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'This request id was already used for a different image request. Send it again with a new id.', detail: { cause: 'request_reused' } } });
      // After the answer expires, the id stays used: never run or billed again.
      await Bun.sleep(1_050);
      const expired = await post(s, body, id);
      expect(expired.status).toBe(400);
      expect(await expired.json() as unknown).toEqual({ error: { code: 'invalid_request', reason: 'This request id has expired. Send the request again with a new id.', detail: { cause: 'request_expired' } } });
      await s.images.runAlarms();
      expect(s.images.stored.get(keyOf(s, id))!.size).toBe(0);
      const forgotten = await post(s, body, id);
      expect(forgotten.status).toBe(400);
      expect(await forgotten.json() as unknown).toMatchObject({ error: { code: 'invalid_request', detail: { cause: 'request_reused' } } });
      expect(s.ai.imageCalls).toHaveLength(1);
      const spent = await rows(data);
      expect(spent).toHaveLength(1);
      expect(spent[0]).toMatchObject({ kind: 'spend', usageSource: 'reported', costNanoUsd: Math.round(answer.credits.charged * CREDIT_NANO_USD) });
    } finally { await s.stop(); }
  }));

test('409 duplicate_request while the call runs past the wait: retryAfter in the body and the Retry-After header', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      IMAGE_TIMING.repeatWaitMs = 20;
      const id = newId();
      const body = { model: 'nano-banana-3', prompt: 'A fox in the snow' };
      s.ai.imageQueue.push({ delayMs: 400 });
      const first = post(s, body, id);
      await until(() => s.ai.imageCalls.length === 1);
      const busy = await post(s, body, id);
      expect(busy.status).toBe(409);
      expect(busy.headers.get('retry-after')).toBe('2');
      expect(await busy.json() as unknown).toEqual({ error: { code: 'duplicate_request', reason: 'This image is still being made. Ask again in a moment.', retryAfter: 2 } });
      const done = await first;
      expect(done.status).toBe(200);
      const answer = await done.json();
      const later = await post(s, body, id);
      expect(later.status).toBe(200);
      expect(await later.json() as unknown).toEqual(answer);
      expect(s.ai.imageCalls).toHaveLength(1);
      expect(await rows(data)).toHaveLength(1);
    } finally { await s.stop(); }
  }));

test('429 rate_limited and 503 capacity carry retryAfter in the body and the Retry-After header', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const prompt = 'A kettle on a stove';
      const body = { model: 'gpt-image-2.6-sunburst', prompt, quality: 'low' };
      const limited = async (r: Response, status: number, error: Record<string, unknown>) => {
        expect(r.status).toBe(status);
        const json = await r.json() as any;
        expect(json).toEqual({ error });
        expect(r.headers.get('retry-after')).toBe(String(json.error.retryAfter));
      };
      // Four images in flight per account; each holds its bound (the prompt's bytes and an allowance at $5/M, 895
      // image tokens at 1152x1152 low at $30/M).
      for (let i = 0; i < 4; i++) s.ai.imageQueue.push({ delayMs: 400 });
      const running = Array.from({ length: 4 }, () => post(s, body));
      await until(() => s.ai.imageCalls.length === 4);
      const holds = (await rows(data)).filter(row => row.kind === 'hold');
      expect(holds.map(row => row.holdNanoUsd)).toEqual(Array(4).fill((prompt.length + 256) * 5_000 + 895 * 30_000));
      await limited(await post(s, body), 429, { code: 'rate_limited', reason: 'Several images are already being made. Wait for one to finish and try again.', retryAfter: 5, detail: { cause: 'too_many_calls' } });
      // The agent's chat has its own limit: images in flight don't hold it up.
      const chat = await s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', stream: true, stream_options: { include_usage: true }, messages: [{ role: 'user', content: 'hi' }] } });
      expect(chat.status).toBe(200);
      await chat.text();
      for (const r of await Promise.all(running)) expect(r.status).toBe(200);
      // The provider's own rate limit, with its Retry-After: billed nothing.
      s.ai.imageQueue.push({ fail: 'http429' });
      const id = newId();
      await limited(await post(s, body, id), 429, { code: 'rate_limited', reason: 'The image model is busy right now. Try again in a moment.', retryAfter: 7, detail: { cause: 'provider_rate_limit', provider: 'openai', status: 429, providerCode: 'rate_limit_exceeded' } });
      expect(await rowOf(data, s, id)).toMatchObject({ kind: 'spend', costNanoUsd: 0, usageSource: 'none' });
      // Aero's daily ceiling across accounts.
      s.env.AERO_GLOBAL_DAILY_USD = '0.01';
      await limited(await post(s, body), 503, { code: 'unavailable', reason: 'Image generation has reached its daily capacity. Try again later.', retryAfter: 3600, detail: { cause: 'capacity_exhausted' } });
      s.env.AERO_GLOBAL_DAILY_USD = undefined;
      // Per IP, at the edge.
      const edge = s.env.RL_AERO;
      s.env.RL_AERO = { limit: async () => ({ success: false }) } as RateLimit;
      await limited(await post(s, body), 429, { code: 'rate_limited', reason: 'Too many image requests. Try again in a moment.', retryAfter: 60, detail: { cause: 'too_many_requests' } });
      s.env.RL_AERO = edge;
      // Per account.
      while ((await consume(data.db, 'aero_image_user', s.user.id)).ok);
      const r = await post(s, body);
      expect(r.status).toBe(429);
      const json = await r.json() as any;
      expect(json).toEqual({ error: { code: 'rate_limited', reason: 'Too many image requests. Try again in a moment.', retryAfter: json.error.retryAfter, detail: { cause: 'too_many_requests' } } });
      expect(json.error.retryAfter).toBeGreaterThan(0);
      expect(json.error.retryAfter).toBeLessThanOrEqual(60);
      expect(r.headers.get('retry-after')).toBe(String(json.error.retryAfter));
      expect(s.ai.imageCalls).toHaveLength(5);
    } finally { await s.stop(); }
  }));

test('what a call costs when it fails: nothing for a refusal, its usage when reported, the whole hold when the outcome is unknown', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const prompt = 'A castle on a hill';
      // No plan: refused before anything is held.
      const free = await post(s, { model: 'gpt-image-2.6-sunburst', prompt });
      expect(free.status).toBe(402);
      expect(await free.json() as unknown).toEqual({ error: { code: 'no_plan', reason: 'Image generation needs an Aerolite plan. Subscribe in Settings › Account.', detail: { cause: 'plan_required' } } });
      await subscribe(s);
      const attempt = async (model: string, script: ImageScript, more: Record<string, unknown> = {}) => {
        s.ai.imageQueue.push(script);
        const id = newId();
        const r = await post(s, { model, prompt, quality: 'low', ...more }, id);
        const text = await r.text();
        expect(text).not.toContain('scripted failure');
        return { status: r.status, error: JSON.parse(text).error, row: (await rowOf(data, s, id))! };
      };
      // OpenAI's moderation: 422 content_policy, billed nothing.
      let a = await attempt('gpt-image-2.6-sunburst', { fail: 'moderation' });
      expect(a.status).toBe(422);
      expect(a.error).toEqual({ code: 'content_policy', reason: 'The image model refused this prompt or its reference images (content policy). Change them and try again.', detail: { cause: 'content_policy', provider: 'openai', status: 400, providerCode: 'moderation_blocked' } });
      expect(a.row).toMatchObject({ kind: 'spend', costNanoUsd: 0, usageSource: 'none', estimated: false });
      // Gemini's prompt block, its usage reported: billed that usage.
      a = await attempt('nano-banana-3', { fail: 'moderation' });
      expect(a.status).toBe(422);
      expect(a.error.detail).toEqual({ cause: 'content_policy', provider: 'google', status: 200, providerCode: 'PROHIBITED_CONTENT' });
      expect(a.row).toMatchObject({ kind: 'spend', costNanoUsd: tokens(prompt) * 1_500, usageSource: 'reported' });
      // Gemini without an image, its usage reported: billed that usage.
      a = await attempt('nano-banana-3', { fail: 'no-image' });
      expect(a.status).toBe(502);
      expect(a.error).toEqual({ code: 'provider_error', reason: 'The image model didn’t return an image. Try a different prompt or another model.', detail: { cause: 'no_image', provider: 'google', status: 200, providerCode: 'NO_IMAGE' } });
      expect(a.row).toMatchObject({ costNanoUsd: tokens(prompt) * 1_500 + (320 + 12) * 7_500 + 1_120 * 30_000, usageSource: 'reported' });
      // The Worker's key refused: 503 unavailable, billed nothing.
      a = await attempt('gpt-image-2.6-sunburst', { fail: 'http401' });
      expect(a.status).toBe(503);
      expect(a.error).toMatchObject({ code: 'unavailable', detail: { cause: 'provider_access', provider: 'openai', status: 401, providerCode: 'invalid_api_key' } });
      expect(a.row).toMatchObject({ costNanoUsd: 0, usageSource: 'none' });
      // A request the provider refuses: 502 provider_error, billed nothing.
      a = await attempt('gpt-image-2.6-sunburst', { fail: 'http400' });
      expect(a.status).toBe(502);
      expect(a.error).toMatchObject({ code: 'provider_error', detail: { cause: 'provider_refused', provider: 'openai', status: 400, providerCode: 'invalid_value' } });
      expect(a.row).toMatchObject({ costNanoUsd: 0, usageSource: 'none' });
      // A 5xx, an answer that isn't JSON, an image without usage, the deadline: the whole hold, marked estimated.
      IMAGE_TIMING.deadlineMs = 100;
      for (const [script, status, cause] of [[{ fail: 'http500' }, 502, 'provider_failed'], [{ fail: 'garbage' }, 502, 'no_image'], [{ usage: null }, 200, null], [{ delayMs: 3_000 }, 504, 'provider_timeout']] as const) {
        a = await attempt('gpt-image-2.6-sunburst', script);
        expect(a.status).toBe(status);
        if (cause) expect(a.error.detail.cause).toBe(cause);
        expect(a.row).toMatchObject({ kind: 'spend', usageSource: 'hold', estimated: true });
        expect(a.row.costNanoUsd).toBe(a.row.holdNanoUsd!);
      }
      IMAGE_TIMING.deadlineMs = TIMING.deadlineMs;
      // Usage reported past the hold: charged the hold.
      a = await attempt('gpt-image-2.6-sunburst', { usage: { input_tokens: 5, input_tokens_details: { text_tokens: 5, image_tokens: 0 }, output_tokens: 10_000_000, output_tokens_details: { image_tokens: 10_000_000, text_tokens: 0 } } });
      expect(a.status).toBe(200);
      expect(a.row).toMatchObject({ usageSource: 'reported', estimated: false });
      expect(a.row.costNanoUsd).toBe(a.row.holdNanoUsd!);
      // A hold the balance can't cover: 402, before any call.
      const calls = s.ai.imageCalls.length;
      const pricing = JSON.parse(PRICING_JSON);
      s.env.AERO_PRICING = JSON.stringify({ ...pricing, images: { ...pricing.images, 'gpt-image-2.6-flare': { ...pricing.images['gpt-image-2.6-flare'], imageOutput: 1_000_000 } } });
      const dear = await post(s, { model: 'gpt-image-2.6-flare', prompt });
      expect(dear.status).toBe(402);
      expect(await dear.json() as unknown).toEqual({ error: { code: 'insufficient_credits', reason: 'Your remaining credits don’t cover this image. Try a lower quality or fewer reference images, or add extra usage in Settings › Account.', detail: { cause: 'request_exceeds_balance' } } });
      // A model without a price, or without its provider's key: 503 unavailable, with a reason.
      s.env.AERO_PRICING = JSON.stringify({ ...pricing, images: { ...pricing.images, 'nano-banana-pro': undefined } });
      const unpriced = await post(s, { model: 'nano-banana-pro', prompt });
      expect(unpriced.status).toBe(503);
      expect(await unpriced.json() as unknown).toEqual({ error: { code: 'unavailable', reason: 'Nano Banana Pro isn’t available right now. Choose another image model.', detail: { cause: 'not_priced' } } });
      s.env.GEMINI_API_KEY = undefined;
      const unkeyed = await post(s, { model: 'nano-banana-3', prompt });
      expect(unkeyed.status).toBe(503);
      expect(await unkeyed.json() as unknown).toEqual({ error: { code: 'unavailable', reason: 'Nano Banana 3 isn’t available right now. Choose another image model.', detail: { cause: 'not_configured' } } });
      // Aero's pricing unusable: 503 misconfigured, without a reason.
      s.env.AERO_PRICING = '';
      const misconfigured = await post(s, { model: 'gpt-image-2.6-sunburst', prompt });
      expect(misconfigured.status).toBe(503);
      expect(await misconfigured.json() as unknown).toEqual({ error: { code: 'misconfigured' } });
      expect(s.ai.imageCalls).toHaveLength(calls);
    } finally { await s.stop(); }
  }));

test('a provider’s block costs the usage it reports, or nothing without a report, never the hold; a failure still costs the hold', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const prompt = 'A castle on a hill';
      const policy = {
        prompt: 'The image model refused this prompt or its reference images (content policy). Change them and try again.',
        image: 'The image model blocked the image it made (content policy). Change the prompt and try again.',
        request: 'The image model refused this request (content policy). Change the prompt or the reference images and try again.',
      };
      const attempt = async (script: ImageScript) => {
        s.ai.imageQueue.push(script);
        const id = newId();
        const r = await post(s, { model: 'nano-banana-3', prompt, quality: 'low' }, id);
        return { status: r.status, error: (await r.json() as any).error, row: (await rowOf(data, s, id))! };
      };
      // Gemini's prompt block without usage: 422 content_policy, billed nothing.
      let a = await attempt({ fail: 'moderation', usage: null });
      expect(a.status).toBe(422);
      expect(a.error).toEqual({ code: 'content_policy', reason: policy.prompt, detail: { cause: 'content_policy', provider: 'google', status: 200, providerCode: 'PROHIBITED_CONTENT' } });
      expect(a.row).toMatchObject({ kind: 'spend', costNanoUsd: 0, usageSource: 'none', estimated: false });
      // A prompt blocked for another reason (Gemini's OTHER): no image, billed nothing.
      a = await attempt({ fail: 'moderation', reason: 'OTHER', usage: null });
      expect(a.status).toBe(502);
      expect(a.error).toEqual({ code: 'provider_error', reason: 'The image model didn’t return an image. Try a different prompt or another model.', detail: { cause: 'no_image', provider: 'google', status: 200, providerCode: 'OTHER' } });
      expect(a.row).toMatchObject({ kind: 'spend', costNanoUsd: 0, usageSource: 'none', estimated: false });
      // A candidate stopped by the content policy, without an image or usage: 422 content_policy, billed nothing.
      for (const [reason, says] of [['SAFETY', 'request'], ['PROHIBITED_CONTENT', 'request'], ['BLOCKLIST', 'request'], ['RECITATION', 'request'], ['SPII', 'request'], ['IMAGE_SAFETY', 'image'], ['IMAGE_PROHIBITED_CONTENT', 'image'], ['IMAGE_RECITATION', 'image']] as const) {
        a = await attempt({ fail: 'blocked', reason, usage: null });
        expect(a.status).toBe(422);
        expect(a.error).toEqual({ code: 'content_policy', reason: policy[says], detail: { cause: 'content_policy', provider: 'google', status: 200, providerCode: reason } });
        expect(a.row).toMatchObject({ kind: 'spend', costNanoUsd: 0, usageSource: 'none', estimated: false });
      }
      // With its usage reported, a blocked candidate is billed that usage.
      a = await attempt({ fail: 'blocked', reason: 'IMAGE_SAFETY' });
      expect(a.status).toBe(422);
      expect(a.row).toMatchObject({ kind: 'spend', costNanoUsd: tokens(prompt) * 1_500 + (320 + 12) * 7_500 + 1_120 * 30_000, usageSource: 'reported', estimated: false });
      // A 5xx and an answer that isn't JSON: the whole hold, marked estimated.
      for (const [script, cause] of [[{ fail: 'http500' }, 'provider_failed'], [{ fail: 'garbage' }, 'no_image']] as const) {
        a = await attempt(script);
        expect(a.status).toBe(502);
        expect(a.error.detail.cause).toBe(cause);
        expect(a.row).toMatchObject({ kind: 'spend', usageSource: 'hold', estimated: true });
        expect(a.row.costNanoUsd).toBe(a.row.holdNanoUsd!);
      }
      expect(s.ai.imageCalls).toHaveLength(13);
    } finally { await s.stop(); }
  }));

test('an image object that dies mid-call: a repeat bills the whole hold once and answers interrupted; one that never sent bills nothing', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const body = { model: 'gpt-image-2.6-sunburst', prompt: 'A train at night', quality: 'low' };
      const interrupted = { error: { code: 'provider_error', reason: 'The image was interrupted before it finished. Try again; the attempt may still use credits.', detail: { cause: 'interrupted' } } };
      const id = newId(), key = keyOf(s, id);
      s.ai.imageQueue.push({ delayMs: 300 });
      const lost = post(s, body, id);
      await until(() => s.ai.imageCalls.length === 1);
      s.images.evict(key);
      const repeat = await post(s, body, id);
      expect(repeat.status).toBe(502);
      expect(await repeat.json() as unknown).toEqual(interrupted);
      expect((await lost).status).toBe(500);
      const row = (await rowOf(data, s, id))!;
      expect(row).toMatchObject({ kind: 'spend', usageSource: 'hold', estimated: true });
      expect(row.costNanoUsd).toBe(row.holdNanoUsd!);
      // Its alarm and later repeats change nothing.
      await s.images.runAlarms();
      const again = await post(s, body, id);
      expect(again.status).toBe(502);
      expect(await again.json() as unknown).toEqual(interrupted);
      expect(await rowOf(data, s, id)).toEqual(row);
      // An object that dies once its hold committed, before it recorded the call: nothing was sent, nothing is billed.
      const id2 = newId(), key2 = keyOf(s, id2);
      s.images.dieOnPut(key2, 'call');
      expect((await post(s, body, id2)).status).toBe(500);
      s.images.evict(key2);
      await s.images.runAlarms();
      expect(await rowOf(data, s, id2)).toMatchObject({ kind: 'spend', costNanoUsd: 0, usageSource: 'none' });
      const after = await post(s, body, id2);
      expect(after.status).toBe(503);
      expect(await after.json() as unknown).toEqual({ error: { code: 'unavailable', reason: 'The image couldn’t start. Try again.', detail: { cause: 'not_started' } } });
      expect(s.ai.imageCalls).toHaveLength(1);
      expect(await rows(data)).toHaveLength(2);
    } finally { await s.stop(); }
  }));

test('a request id is per account: another account sending the same id never gets the first account’s image', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const other = await seedSession(data, s.env, 'other@example.com');
      const id = newId();
      const body = { model: 'gpt-image-2.6-sunburst', prompt: 'A quiet harbour', quality: 'low' };
      expect((await post(s, body, id)).status).toBe(200);
      // The same id from another account is another request: judged afresh (that account has no plan).
      const theirs = await s.request(path, { method: 'POST', body: JSON.stringify(body) }, { ...other.headers, 'x-powermove-request-id': id });
      expect(theirs.status).toBe(402);
      expect(s.ai.imageCalls).toHaveLength(1);
    } finally { await s.stop(); }
  }));
