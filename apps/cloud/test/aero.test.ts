import { expect, test } from 'bun:test';
import { ne } from 'drizzle-orm';
import { withData } from './db';
import { billing, frames, fxReduce, periodOf, stack, subscribe, type Stack } from './billing-helpers';
import { creditLedger } from '../src/db/schema';
import { consume } from '../src/abuse';
import { MODELS, modelById } from '../src/aero/catalogue';
import { CREDIT_NANO_USD, PRICING, PRICING_JSON, cost } from './pricing';
import { parsePricing } from '../src/aero/pricing';
import { meteredOf } from '../src/aero/meter';

const TOOLS = [{ type: 'function', function: { name: 'read_file', description: 'Read a file', parameters: { type: 'object', properties: { path: { type: 'string' } }, required: ['path'] } } }];
const SYSTEM = { role: 'system', content: 'You are Aero, the agent in Powermove.' };
const chat = (s: Stack, body: Record<string, unknown>, headers: Record<string, string> = {}) =>
  s.request('/v2/aero/chat/completions', { json: { stream: true, stream_options: { include_usage: true }, ...body } }, { ...s.user.headers, ...headers });
const spends = async (s: Stack, data: Parameters<Parameters<typeof withData>[0]>[0]) => data.db.select().from(creditLedger).where(ne(creditLedger.kind, 'grant'));

test('the catalogue: v1 shape, provider ids, efforts, one default', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const r = await s.request('/v2/aero/models');
      expect(r.status).toBe(200);
      const { data: models } = await r.json() as { data: any[] };
      expect(models.map(m => m.id)).toEqual(['openai/gpt-6.2-sol', 'openai/gpt-6.3-astra', 'openai/gpt-6.2-astra', 'openai/gpt-6-luna', 'anthropic/claude-opus-5-5', 'anthropic/claude-sonnet-5-5']);
      expect(models.filter(m => m.default)).toHaveLength(1);
      for (const m of models) { expect(m.id).toMatch(/^(openai|anthropic)\/[A-Za-z0-9._-]+$/); expect(m.efforts).toContain(m.defaultEffort); }
      expect(Object.fromEntries(models.map(m => [m.id, m.defaultEffort]))).toEqual({
        'openai/gpt-6.2-sol': 'medium',
        'openai/gpt-6.3-astra': 'medium',
        'openai/gpt-6.2-astra': 'medium',
        'openai/gpt-6-luna': 'low',
        'anthropic/claude-opus-5-5': 'medium',
        'anthropic/claude-sonnet-5-5': 'medium',
      });
    } finally { await s.stop(); }
  }));

test('costs are exact nano-USD at the catalogue rates: no rounding, cached input at the cached rate, the long tier above 272k', () => {
  const sol = modelById('openai/gpt-6.2-sol')!;
  const usage = (input: number, more: Partial<Parameters<typeof cost>[1]> = {}) => ({ input, cacheRead: 0, cacheWrite: 0, cacheWriteLong: 0, output: 0, ...more });
  // The fixture's credit unit is fake (production's is the secret): 1 credit = $0.001.
  expect(CREDIT_NANO_USD).toBe(1_000_000);
  // 200k fresh input at $2/M = $0.40.
  expect(cost(sol, usage(200_000)).nanoUsd).toBe(400_000_000);
  // The same input fully cached costs a twentieth ($0.10/M).
  expect(cost(sol, usage(200_000, { cacheRead: 200_000 })).nanoUsd).toBe(20_000_000);
  // One token is two thousandths of a cent, never a whole credit.
  expect(cost(sol, usage(1)).nanoUsd).toBe(2_000);
  // At 272,000 input the base tier; one more and the whole request is at the long tier ($4/M in, $15/M out).
  expect(cost(sol, usage(272_000, { output: 1000 })).nanoUsd).toBe(272_000 * 2_000 + 1000 * 10_000);
  expect(cost(sol, usage(272_001, { output: 1000 })).nanoUsd).toBe(272_001 * 4_000 + 1000 * 15_000);
  // Cached tokens count toward the threshold.
  expect(cost(sol, usage(300_000, { cacheRead: 290_000 })).nanoUsd).toBe(10_000 * 4_000 + 290_000 * 200);
  const opus = modelById('anthropic/claude-opus-5-5')!;
  // 1M cache write at $5/M = $5 (5,000 fixture credits); at the 1-hour TTL $8/M.
  expect(cost(opus, usage(1_000_000, { cacheWrite: 1_000_000 })).nanoUsd).toBe(5000 * CREDIT_NANO_USD);
  expect(cost(opus, usage(1_000_000, { cacheWrite: 1_000_000, cacheWriteLong: 1_000_000 })).nanoUsd).toBe(8_000_000_000);
  // The AI SDK's usage reaches cost() whole: reasoning is inside output, the long-TTL writes come from the raw usage.
  expect(meteredOf({ inputTokens: 10, inputTokenDetails: { noCacheTokens: 4, cacheReadTokens: 2, cacheWriteTokens: 4 }, outputTokens: 7, outputTokenDetails: { textTokens: 2, reasoningTokens: 5 }, totalTokens: 17, raw: { cache_creation: { ephemeral_1h_input_tokens: 3 } } }))
    .toEqual({ input: 10, cacheRead: 2, cacheWrite: 4, cacheWriteLong: 3, output: 7, reasoning: 5 });
});

test('402 at zero credits: Free accounts and spent plans', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      let r = await chat(s, { model: 'openai/gpt-6.2-sol', messages: [{ role: 'user', content: 'hi' }] });
      expect(r.status).toBe(402);
      expect(await r.json() as unknown).toEqual({ error: { code: 'credits_exhausted' } });
      await subscribe(s);
      await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: 'request:all', credits: 0, costNanoUsd: 1000 * CREDIT_NANO_USD, model: 'openai/gpt-6.2-sol', ...await periodOf(data, s.user.id) });
      r = await chat(s, { model: 'openai/gpt-6.2-sol', messages: [{ role: 'user', content: 'hi' }] });
      expect(r.status).toBe(402);
      expect(s.ai.requests).toHaveLength(0);
    } finally { await s.stop(); }
  }));

test('bad requests answer codes (and a reason code), never text; the rate limit answers 429', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      for (const [body, error] of [
        [{ model: 'openai/gpt-6.2-sol', messages: [] }, { code: 'invalid_request', reason: 'schema' }],
        [{ model: 'nope/model', messages: [{ role: 'user', content: 'x' }] }, { code: 'unknown_model' }],
        [{ model: 'openai/gpt-6.2-sol', reasoning_effort: 'max', messages: [{ role: 'user', content: 'x' }] }, { code: 'invalid_request', reason: 'reasoning_effort' }],
        [{ model: 'openai/gpt-6.2-sol', messages: [{ role: 'user', content: [{ type: 'image_url', image_url: { url: 'https://example.com/a.png' } }] }] }, { code: 'invalid_request', reason: 'image_url' }],
        [{ model: 'anthropic/claude-opus-5-5', messages: [{ role: 'user', content: [{ type: 'image_url', image_url: { url: 'data:application/pdf;base64,JVBERi0xLjQK' } }] }] }, { code: 'invalid_request', reason: 'image_type' }],
      ] as const) {
        const r = await chat(s, body);
        expect(r.status).toBe(400);
        expect(await r.json() as unknown).toEqual({ error: error });
      }
      for (let i = 0; i < 60; i++) await consume(data.db, 'aero_user', s.user.id);
      const r = await chat(s, { model: 'openai/gpt-6.2-sol', messages: [{ role: 'user', content: 'x' }] });
      expect(r.status).toBe(429);
      expect(await r.json() as unknown).toEqual({ error: { code: 'rate_limited' } });
      expect(Number(r.headers.get('retry-after'))).toBeGreaterThan(0);
    } finally { await s.stop(); }
  }));

for (const model of ['openai/gpt-6.2-sol', 'anthropic/claude-opus-5-5']) {
  test(`${model}: the SSE stream is what fx's openai-chat-completions reducer accepts, tool calls and reasoning included, and it meters one ledger row`, async () =>
    withData(async (data) => {
      const s = await stack(data);
      try {
        await subscribe(s);
        const r = await chat(s, { model, reasoning_effort: 'high', messages: [SYSTEM, { role: 'user', content: 'Read the project file.' }], tools: TOOLS }, { 'X-Powermove-Request-Id': 'req-tool-turn-1' });
        expect(r.status).toBe(200);
        expect(r.headers.get('content-type')).toStartWith('text/event-stream');
        const stream = await frames(r);
        const reply = fxReduce(stream);
        expect(reply.model).toBe(model);
        expect(reply.finish).toBe('tool_calls');
        expect(reply.tools).toHaveLength(1);
        expect(reply.tools[0]!.name).toBe('read_file');
        expect(JSON.parse(reply.tools[0]!.arguments)).toEqual({ note: 'from the simulator' });
        expect(reply.content).toContain('read_file');
        expect(reply.reasoning).toBe('Thinking about the request.');
        expect(reply.details).toHaveLength(1);
        expect(stream.at(-1)).toBe('[DONE]');
        const last = stream.at(-2) as any;
        expect(last.choices).toEqual([]);
        expect(last.usage.prompt_tokens).toBeGreaterThan(0);
        // One ledger row, from the provider's reported usage.
        const rows = await spends(s, data);
        expect(rows).toHaveLength(1);
        const row = rows[0]!;
        expect(row.idempotencyKey).toBe(`request:${s.user.id}:req-tool-turn-1`);
        expect(row.estimated).toBe(false);
        expect(row.kind).toBe('spend');
        expect(row.usageSource).toBe('reported');
        expect(row.inputTokens).toBe(last.usage.prompt_tokens);
        expect(row.outputTokens).toBe(last.usage.completion_tokens);
        expect(row.reasoningTokens).toBe(last.usage.completion_tokens_details.reasoning_tokens);
        expect(row.cachedInputTokens).toBe(last.usage.prompt_tokens_details.cached_tokens);
        expect(row.freshInputTokens).toBe(row.inputTokens - row.cachedInputTokens - row.cacheWriteTokens);
        expect(row.costNanoUsd).toBe(cost(modelById(model)!, { input: row.inputTokens, cacheRead: row.cachedInputTokens, cacheWrite: row.cacheWriteTokens, cacheWriteLong: 0, output: row.outputTokens }).nanoUsd);
        expect(row.costNanoUsd).toBeGreaterThan(0);
        expect(row.costNanoUsd).toBeLessThanOrEqual(row.holdNanoUsd);
        expect(row.priceVersion).toBe(PRICING.version);
        const used = Math.ceil(row.costNanoUsd / CREDIT_NANO_USD);
        expect((await billing(s)).credits).toEqual({ included: 1000, used, remaining: 1000 - used });

        // The tool turn goes back with the replayed reasoning; the provider sees its own continuity data again.
        const call = reply.tools[0]!;
        const next = await chat(s, { model, reasoning_effort: 'high', tools: TOOLS, messages: [
          SYSTEM, { role: 'user', content: 'Read the project file.' },
          { role: 'assistant', content: reply.content, reasoning_content: reply.reasoning, reasoning_details: reply.details, tool_calls: [{ id: call.id, type: 'function', function: { name: call.name, arguments: call.arguments } }] },
          { role: 'tool', tool_call_id: call.id, content: '{"ok":true}' },
        ] }, { 'X-Powermove-Request-Id': 'req-tool-turn-2' });
        const second = fxReduce(await frames(next));
        expect(second.finish).toBe('stop');
        expect(second.tools).toHaveLength(0);
        expect(second.content).toBe('The tool finished. Done.');
        expect(second.usage.cached).toBeGreaterThan(0);
        const sent = s.ai.requests.at(-1)!.body;
        if (model.startsWith('anthropic/')) {
          const assistant = sent.messages.find((m: any) => m.role === 'assistant');
          expect(assistant.content[0]).toMatchObject({ type: 'thinking', signature: 'sim-signature' });
        } else {
          expect(JSON.stringify(sent.input)).toContain('sim-encrypted-reasoning');
        }
        expect(await spends(s, data)).toHaveLength(2);
      } finally { await s.stop(); }
    }));
}

test('caching is on for both providers: a stable prompt_cache_key per thread, Anthropic breakpoints on system, tools and the newest message', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const thread = [SYSTEM, { role: 'user', content: 'First question.' }];
      await (await chat(s, { model: 'openai/gpt-6.2-sol', messages: thread })).text();
      await (await chat(s, { model: 'openai/gpt-6.2-sol', messages: [...thread, { role: 'assistant', content: 'Answer.' }, { role: 'user', content: 'Follow-up.' }] })).text();
      await (await chat(s, { model: 'openai/gpt-6.2-sol', messages: [SYSTEM, { role: 'user', content: 'Another thread.' }] })).text();
      const keys = s.ai.requests.filter(r => r.provider === 'openai').map(r => r.body.prompt_cache_key);
      expect(keys[0]).toMatch(/^pm-[0-9a-f]{40}$/);
      expect(keys[1]).toBe(keys[0]);
      expect(keys[2]).not.toBe(keys[0]);
      expect(s.ai.requests[0]!.body.store).toBe(false);

      await (await chat(s, { model: 'anthropic/claude-sonnet-5-5', tools: TOOLS, messages: [SYSTEM, { role: 'user', content: 'Q1' }, { role: 'assistant', content: 'A1' }, { role: 'user', content: 'Q2' }] })).text();
      const sent = s.ai.requests.at(-1)!.body;
      expect(sent.system.at(-1).cache_control).toEqual({ type: 'ephemeral' });
      expect(sent.tools.at(-1).cache_control).toEqual({ type: 'ephemeral' });
      expect(sent.messages.at(-1).content.at(-1).cache_control).toEqual({ type: 'ephemeral' });
      // The previous request's last message is a breakpoint too, so this turn reads the conversation from the cache.
      expect(sent.messages[0].content.at(-1).cache_control).toEqual({ type: 'ephemeral' });
      const marks = JSON.stringify(sent).match(/"cache_control"/g) ?? [];
      expect(marks.length).toBeLessThanOrEqual(4);
      expect(sent.thinking?.type).toBe('adaptive');
      expect(sent.output_config?.effort).toBe('medium');
    } finally { await s.stop(); }
  }));

test('a replayed request id is refused and meters nothing twice', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const body = { model: 'openai/gpt-6-luna', messages: [{ role: 'user', content: 'once' }] };
      const first = await chat(s, body, { 'X-Powermove-Request-Id': 'req-replayed-0001' });
      expect(first.status).toBe(200);
      await first.text();
      const again = await chat(s, body, { 'X-Powermove-Request-Id': 'req-replayed-0001' });
      expect(again.status).toBe(409);
      expect(await again.json() as unknown).toEqual({ error: { code: 'duplicate_request' } });
      expect(await spends(s, data)).toHaveLength(1);
      expect(s.ai.requests).toHaveLength(1);
    } finally { await s.stop(); }
  }));

test('a client that aborts mid-stream: the provider stream is read to its end and its reported usage billed, once', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      await subscribe(s);
      s.ai.queue.push({ start: { input_tokens: 30, cache_creation_input_tokens: 0, cache_read_input_tokens: 2_000, output_tokens: 1 }, delta: { output_tokens: 700 } });
      const r = await chat(s, { model: 'anthropic/claude-opus-5-5', messages: [{ role: 'user', content: 'Write a lot [slow]' }] }, { 'X-Powermove-Request-Id': 'req-aborted-0001' });
      expect(r.status).toBe(200);
      const reader = r.body!.getReader();
      const decoder = new TextDecoder();
      let seen = '';
      while (!seen.includes('word3')) seen += decoder.decode((await reader.read()).value);
      await reader.cancel();
      let rows = await spends(s, data);
      for (let i = 0; i < 200 && rows[0]?.kind !== 'spend'; i++) { await new Promise(resolve => setTimeout(resolve, 20)); rows = await spends(s, data); }
      expect(rows).toHaveLength(1);
      expect(rows[0]).toMatchObject({ kind: 'spend', usageSource: 'reported', estimated: false, inputTokens: 2_030, cachedInputTokens: 2_000, outputTokens: 700 });
      // $4/M fresh, $0.20/M cache read, $20/M output.
      expect(rows[0]!.costNanoUsd).toBe(30 * 4_000 + 2_000 * 200 + 700 * 20_000);
      expect(s.ai.aborted).toBe(0);
      await new Promise(resolve => setTimeout(resolve, 100));
      expect(await spends(s, data)).toHaveLength(1);
    } finally { await s.stop(); }
  }));

test('AERO_PRICING: whole nano-USD per token, nothing else; anything else is unusable', () => {
  expect(parsePricing(PRICING_JSON)).toEqual(PRICING);
  for (const model of MODELS) expect(PRICING.models[model.id]).toBeDefined();
  const bad = (change: (p: any) => void) => { const p = JSON.parse(PRICING_JSON); change(p); return parsePricing(JSON.stringify(p)); };
  expect(parsePricing(undefined)).toBeNull();
  expect(parsePricing('not json')).toBeNull();
  expect(bad(p => { delete p.models['openai/gpt-6-luna']; })?.models['openai/gpt-6.2-sol']).toEqual(PRICING.models['openai/gpt-6.2-sol']!);
  expect(bad(p => { p.models['openai/gpt-6-luna'].input = 0.0001; })).toBeNull();
  expect(bad(p => { p.models['openai/gpt-6-luna'].input = -1; })).toBeNull();
  expect(bad(p => { p.creditNanoUsd = 0.5; })).toBeNull();
  expect(bad(p => { delete p.version; })).toBeNull();
  expect(bad(p => { p.models['openai/gpt-6-luna'].typo = 1; })).toBeNull();
});

test('a catalogue model AERO_PRICING leaves out is only unavailable itself: the rest list, run and bill', async () =>
  withData(async data => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const pricing = JSON.parse(PRICING_JSON);
      delete pricing.models['openai/gpt-6.3-astra'];
      s.env.AERO_PRICING = JSON.stringify(pricing);
      const r = await s.request('/v2/aero/models');
      expect(r.status).toBe(200);
      const { data: models } = await r.json() as { data: any[] };
      expect(models.map(m => m.id)).toEqual(MODELS.map(m => m.id).filter(id => id !== 'openai/gpt-6.3-astra'));
      const messages = [SYSTEM, { role: 'user', content: 'Hello' }];
      const refused = await chat(s, { model: 'openai/gpt-6.3-astra', messages });
      expect(refused.status).toBe(400);
      expect(await refused.json() as unknown).toEqual({ error: { code: 'unknown_model' } });
      expect(s.ai.requests).toHaveLength(0);
      const sol = await chat(s, { model: 'openai/gpt-6.2-sol', messages });
      expect(sol.status).toBe(200);
      await sol.text();
      expect(s.ai.requests).toHaveLength(1);
      const bill = await s.request('/v2/billing');
      expect((await bill.json() as any).credits.included).toBeGreaterThan(0);
    } finally { await s.stop(); }
  }));

test('Astra 6.3 receives bounded audio on the right media tool call through the meter', async () =>
  withData(async data => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const model = 'openai/gpt-6.3-astra';
      const pcm16 = Buffer.alloc(960_000).toString('base64');
      const messages = [
        { role: 'user', content: 'Listen' },
        { role: 'assistant', tool_calls: [{ id: 'call_audio', function: { name: 'read_media', arguments: '{}' } }] },
        { role: 'tool', tool_call_id: 'call_audio', content: 'Audio at 1s', pcm16 },
      ];
      const response = await chat(s, { model, messages, reasoning_effort: 'max' });
      expect(response.status).toBe(200);
      await response.text();
      const body = s.ai.requests[0]!.body;
      const [spent] = await spends(s, data);
      expect(spent!.inputTokens).toBeGreaterThanOrEqual(600);
      expect(spent!.inputTokens).toBeLessThan(2000);
      expect(body.model).toBe('gpt-6.3-astra');
      expect(body.reasoning.effort).toBe('max');
      expect(body.input.at(-1)).toMatchObject({ type: 'function_call_output', call_id: 'call_audio', output: [
        { type: 'input_text', text: 'Audio at 1s' },
        { type: 'input_audio', audio_url: 'data:audio/pcm;base64,' + pcm16, format: { type: 'audio/pcm', sample_rate: 16000 } },
      ] });
      expect((await chat(s, { model: 'openai/gpt-6.2-astra', messages })).status).toBe(400);
      for (const bad of ['https://example.org/audio', 'AAAA', 'A'.repeat(1_280_004)]) {
        expect((await chat(s, { model, messages: [...messages.slice(0,2), { ...messages[2], pcm16: bad }] })).status).toBe(400);
      }
      expect(s.ai.requests).toHaveLength(1);
    } finally { await s.stop(); }
  }));

test('Astra client video round trip preserves native calls and meters local JPEG and WAV results', async () =>
  withData(async data => {
    const s = await stack(data);
    try {
      await subscribe(s);
      const { jpegHeader } = await import('../scripts/ai-simulator');
      const { inputBound } = await import('../src/aero/meter');
      const model = 'openai/gpt-6.3-astra';
      const tools = [{ type: 'function', function: { name: 'pm_video', parameters: { type: 'object' } } }];
      const base = { execution: 'client', video_id: 'clip' };
      const meta = { ...base, type: 'video_metadata_call', id: 'vm_1', call_id: 'call_1' };
      const read = { ...base, type: 'video_read_call', id: 'vr_2', call_id: 'call_2', status: 'completed',
        compression: 0.05, modalities: ['frames', 'audio'], start_seconds: 1, end_seconds: 2,
        frames: { fps: 1, size: { width: 320, height: 180 }, crop: { x: 5, y: 10, width: 640, height: 360 } } };
      s.ai.queue.push({ videoCalls: [meta, read] });
      const user = { role: 'user', content: 'Watch this.' };
      const first = await chat(s, { model, tools, video_ids: ['clip'], messages: [user] });
      expect(first.status).toBe(200);
      const reply = fxReduce(await frames(first));
      expect(reply.finish).toBe('tool_calls');
      expect(reply.tools.map(t => JSON.parse(t.arguments))).toEqual([meta, read]);
      const sent = s.ai.requests[0]!.body;
      expect(sent.tools).toEqual([{ type: 'video_read', execution: 'client' }]);
      expect(sent.input[0].content).toEqual([{ ...base, type: 'input_video_reference' }]);
      const assistant = { role: 'assistant', reasoning_details: reply.details, tool_calls: reply.tools.map(t => ({
        id: t.id, function: { name: t.name, arguments: t.arguments },
      })) };
      const facts = { duration_seconds: 15, width: 1280, height: 720, source_fps: 30, has_audio: true };
      const results = [user, assistant, { role: 'tool', tool_call_id: 'call_1', content: 'Metadata', video: facts }];
      const jpeg = Buffer.from(jpegHeader(320, 180)).toString('base64');
      const pcm16 = Buffer.alloc(32000, 7).toString('base64');
      const result = { frames: [{ jpeg, timestamp_seconds: 1 }], pcm16 };
      const replay = (video: any) => [...results, { role: 'tool', tool_call_id: 'call_2', content: 'Read', video }];
      const second = await chat(s, { model, tools, messages: replay(result) });
      expect(second.status).toBe(200);
      await second.text();
      const body = s.ai.requests[1]!.body;
      const items = body.input.slice(-4);
      expect(items.slice(0, 2)).toEqual([meta, read]);
      expect(items[2]).toEqual({ type: 'video_metadata_call_output', execution: 'client', call_id: 'call_1', output: facts });
      expect(items[3]).toMatchObject({ type: 'video_read_call_output', execution: 'client', call_id: 'call_2', status: 'completed',
        output: { frames: [{ timestamp_seconds: 1, image_url: 'data:image/jpeg;base64,' + jpeg }], audio: { start_seconds: 1 } } });
      const wav = Buffer.from(items[3].output.audio.audio_url.split(',')[1], 'base64');
      expect(wav.subarray(0, 4).toString()).toBe('RIFF');
      expect(wav.subarray(44).toString('base64')).toBe(pcm16);
      expect(inputBound('openai', body)).toBeLessThan(10_000);
      expect(JSON.stringify(body)).not.toContain('pm_video');
      for (const bad of [{ frames: [{ jpeg, timestamp_seconds: 2 }] }, { frames: [{ jpeg: 'https://x', timestamp_seconds: 1 }] }, { frames: [], pcm16: 'AAAA' }]) {
        expect((await chat(s, { model, tools, messages: replay(bad) })).status).toBe(400);
      }
      expect((await chat(s, { model: 'openai/gpt-6.2-sol', messages: [user], video_ids: ['clip'] })).status).toBe(400);
      expect(s.ai.requests).toHaveLength(2);
      const expired = await chat(s, { model, tools, messages: replay(undefined) });
      expect(expired.status).toBe(200);
      await expired.text();
      expect(s.ai.requests[2]!.body.input.at(-1).output).toContain('expired');
    } finally { await s.stop(); }
  }));
