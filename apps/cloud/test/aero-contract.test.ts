import { expect, test } from 'bun:test';
import { jpegHeader } from '../scripts/ai-simulator';
import { AERO_BODY_BYTES } from '../src/body';
import { modelById } from '../src/aero/catalogue';
import { direct, refusal, replay } from './aero-contract';
import { stack, subscribe, frames, fxReduce, periodOf } from './billing-helpers';
import { withData } from './db';
import { creditLedger } from '../src/db/schema';
import { eq } from 'drizzle-orm';
import { CREDIT_NANO_USD } from './pricing';

test('live FX requests keep every image through admission, SDK translation, relay and settlement', () =>
  withData(async data => {
    const s = await stack(data);
    try {
      await subscribe(s);
      expect(await (await s.request('/v2/aero/models')).json()).toMatchObject({ fxHistory: true });
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: 'already-spent',
        credits: 0, costNanoUsd: 730 * CREDIT_NANO_USD, model: 'openai/gpt-6-luna', ...await periodOf(data, s.user.id) });
      s.ai.queue.push({ usage: { input_tokens: 180_000, output_tokens: 10, total_tokens: 180_010 } });
      const messages = Array.from({ length: 2000 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: 'clip' }));
      const body = { stream: true, model: 'openai/gpt-6-luna', max_completion_tokens: 512, messages: [
        ...messages, { role: 'user', content: [{ type: 'text', text: 'a'.repeat(1_200_000) }, ...Array(21).fill(image())] },
      ] };
      const id = 'live-media-replay';
      const response = await s.request('/v2/aero/chat/completions', { json: body },
        { ...s.user.headers, 'X-Powermove-Stream': 'resume-v1', 'X-Powermove-Request-Id': id });
      expect(response.status).toBe(200);
      fxReduce(await frames(response));
      expect(s.ai.requests).toHaveLength(1);
      expect(direct(JSON.stringify(s.ai.requests[0]!.body))).toMatchObject({ result: 'ok', images: 21 });
      const [row] = await data.db.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, `request:${s.user.id}:${id}`));
      expect(row).toMatchObject({ usageSource: 'reported', estimated: false, kind: 'spend', costNanoUsd: 18_005_000 });
      expect(row!.holdNanoUsd).toBe(1_050_000 * 250 + 512 * 750);
    } finally { await s.stop(); }
  }), 30_000);

const astra = 'openai/gpt-6.3-astra', claude = 'anthropic/claude-sonnet-5-5';
const chat = (model: string, content: unknown) => JSON.stringify({ model, stream: true, messages: [{ role: 'user', content }] });
const jpeg = (w = 32, h = 32) => Buffer.from(jpegHeader(w, h)).toString('base64');
const image = (data = jpeg(), detail = 'auto') => ({ type: 'image_url', image_url: { url: `data:image/jpeg;base64,${data}`, detail } });

for (const model of [astra, claude]) {
  test(`${model}: SDK success, HTTP refusals, and an error after the first streamed delta`, async () => {
    const raw = chat(model, [{ type: 'text', text: 'private 🐾' }, image()]);
    const ok = await replay(raw);
    expect(ok).toMatchObject({ result: 'ok', requestBytes: Buffer.byteLength(raw), status: 200, frames: 4,
      images: 1, imageBytes: 17, imageBase64Bytes: 24, maxOutput: 128_000 });
    expect(ok.upstreamBytes).toBeGreaterThan(ok.requestBytes);
    expect(JSON.stringify(ok)).not.toContain('private');
    for (const [mode, result] of [['400', 'provider_invalid_request'], ['413', 'provider_context'], ['429', 'provider_rate_limit']] as const) {
      expect(await replay(raw, mode)).toMatchObject({ result, status: Number(mode), frames: 0, upstreamBytes: ok.upstreamBytes });
    }
    expect(await replay(raw, 'sse')).toMatchObject({ result: 'provider_interrupted', reason: 'sse', status: 200, frames: 1 });
  });

  test(`${model}: input bound, not max output, triggers the conservative context probe`, async () => {
    const initial = await replay(chat(model, 'x'));
    const limit = model === astra ? 922_000 : 1_000_000;
    const text = 'x'.repeat(limit - initial.inputBound + 1);
    expect(await replay(chat(model, text))).toMatchObject({ result: 'ok', inputBound: limit });
    const over = chat(model, text + 'x');
    expect(await replay(over)).toMatchObject({ result: 'provider_context', reason: 'input_bound', inputBound: limit + 1 });
    expect(direct(over).result).toBe('ok');
  });

  test(`${model}: direct count and payload limits are inclusive`, () => {
    const count = model === astra ? 1500 : 600;
    const bytes = model === astra ? 512_000_000 : 128_000_000;
    const many = (n: number) => direct(chat(model, Array(n).fill(image())));
    const at = many(count);
    expect(at).toMatchObject({ result: 'ok', images: count });
    expect(many(count + 1).reason).toBe('image_count');
    expect(refusal(modelById(model)!, bytes, at)).toBe('ok');
    expect(refusal(modelById(model)!, bytes + 1, at)).toBe('payload');
  });
}

test('Worker body and schema refusals precede the SDK; direct inspection sees the original body', async () => {
  const raw = chat(astra, 'é').padEnd(AERO_BODY_BYTES - 1);
  expect(await replay(raw)).toMatchObject({ result: 'ok', requestBytes: AERO_BODY_BYTES });
  expect(await replay(raw + ' ')).toMatchObject({ result: 'too_large', upstreamBytes: 0 });
  expect(direct(raw + ' ').result).toBe('ok');
  expect(await replay('{}')).toMatchObject({ result: 'invalid_request', reason: 'schema', upstreamBytes: 0 });
  expect(await replay(chat(astra, [image('AAAA')]))).toMatchObject({ reason: 'image_undecodable', upstreamBytes: 0 });
});

test('provider-valid FX images pass through the Worker without a second window', async () => {
  const raw = chat(claude, Array(21).fill(image()));
  expect(direct(raw).images).toBe(21);
  expect(await replay(raw)).toMatchObject({ result: 'ok', images: 21 });
  const large = jpeg(8000, 5001);
  expect(direct(chat(claude, [image(large)])).result).toBe('ok');
  expect(await replay(chat(claude, [image(large)]))).toMatchObject({ result: 'ok', images: 1 });
  expect(await replay(chat(astra, [image(large)]))).toMatchObject({ result: 'ok', images: 1 });
});

test('when FX has to omit older images Claude can discard just the invalid thinking block', async () => {
  const prefixes = new Map<string, string>();
  const thread = (n: number) => JSON.stringify({ model: claude, stream: true, messages: [
    { role: 'user', content: Array(n).fill(image()) },
    { role: 'assistant', content: 'Watched.', reasoning_details: [{ type: 'reasoning.aero', provider: 'anthropic',
      text: 'Checked.', metadata: { signature: 'signed' } }] },
    { role: 'user', content: 'Continue.' },
  ] });
  expect(await replay(thread(9), 'auto', prefixes)).toMatchObject({ result: 'ok', mismatches: 0 });
  expect(prefixes.size).toBe(1);
  expect(await replay(thread(6), 'auto', prefixes)).toMatchObject({ result: 'ok', mismatches: 1 });
});

test('Astra video frames reach the wire and text that looks like a data URL is not an image', async () => {
  const call = { type: 'video_read_call', execution: 'client', id: 'read', call_id: 'call', video_id: 'video',
    status: 'completed', start_seconds: 0, end_seconds: 1, modalities: ['frames'], frames: { fps: 1 } };
  const raw = JSON.stringify({ model: astra, stream: true, messages: [
    { role: 'user', content: image().image_url.url },
    { role: 'assistant', tool_calls: [{ id: 'call', function: { name: 'pm_video', arguments: JSON.stringify(call) } }] },
    { role: 'tool', tool_call_id: 'call', content: 'Frames', video: { frames: [{ timestamp_seconds: 0, jpeg: jpeg() }] } },
  ] });
  expect(direct(raw).images).toBe(1);
  expect(await replay(raw)).toMatchObject({ result: 'ok', images: 1, imageBytes: 17 });
  const reopened = JSON.parse(raw);
  reopened.video_ids = Array.from({ length: 128 }, (_, i) => `clip-${i}`);
  delete reopened.messages[2].video;
  expect(await replay(JSON.stringify(reopened))).toMatchObject({ result: 'ok', images: 0 });
});

test('the stdin entry point returns a single stats record without SDK warnings or request content', () => {
  const input = chat(astra, [{ type: 'text', text: 'private request' }, image()]);
  const child = Bun.spawnSync([process.execPath, '--no-env-file', `${import.meta.dir}/aero-contract.ts`], { stdin: Buffer.from(input) });
  expect(child.exitCode).toBe(0);
  expect(child.stderr.byteLength).toBe(0);
  const { result, reason, ...stats } = JSON.parse(child.stdout.toString());
  expect([result, reason]).toEqual(['ok', 'ok']);
  expect(Object.values(stats).every(Number.isFinite)).toBe(true);
});

test('Claude counts prior tool-result images and applies the many-image side limit to all images', () => {
  const messages = (side: number, count: number) => direct(JSON.stringify({
    model: 'claude-sonnet-5-5', messages: [{ role: 'user', content: [
      { type: 'tool_result', content: [{ type: 'image', source: { type: 'base64', data: jpeg(side, 1) } }] },
      ...Array(count - 1).fill({ type: 'image', source: { type: 'base64', data: jpeg() } }),
    ] }],
  }));
  expect(messages(8000, 20)).toMatchObject({ result: 'ok', images: 20 });
  expect(messages(8001, 20).reason).toBe('image_side');
  expect(messages(3000, 21).result).toBe('ok');
  expect(messages(3001, 21).reason).toBe('image_side');
});

test('Claude measures the single-image cap in encoded, not decoded, bytes', async () => {
  const bytes = Buffer.alloc(7_500_000);
  bytes.set(jpegHeader(1, 1));
  const at = bytes.toString('base64');
  expect(direct(chat(claude, [image(at)]))).toMatchObject({ result: 'ok', imageBase64Bytes: 10_000_000, imageBytes: 7_500_000 });
  expect(await replay(chat(claude, [image(at + 'AAAA')]))).toMatchObject({ reason: 'image_bytes', status: 400 });
});

test('Astra auto/original patch ceiling is per image; high detail resizes first', () => {
  const at = image(jpeg(6400, 4800));
  expect(direct(chat(astra, [at, at]))).toMatchObject({ result: 'ok', originalPatches: 30_000 });
  expect(direct(chat(astra, [image(jpeg(6401, 4800))])).reason).toBe('image_patches');
  expect(direct(chat(astra, [image(jpeg(6401, 4800), 'high')])).result).toBe('ok');
});
