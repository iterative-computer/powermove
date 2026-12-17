/* bun --no-env-file apps/cloud/test/aero-contract.ts [direct|auto|ok|400|413|429|sse] < request.json
   One native chat body in, counts and refusal classes only out. No account, storage, or transport.
   The meter assumes sufficient balance. Its input bound is not a tokenizer: `input_bound` means
   a conservative stress failure, not proof that a provider would reject the prompt. */
import { streamText } from 'ai';
import { Context } from 'hono';
import { AERO_BODY_BYTES, readJsonLimited } from '../src/body';
import { MODELS, modelById, type AeroModel } from '../src/aero/catalogue';
import { imageInfo } from '../src/aero/images';
import { withMedia } from '../src/aero/media';
import { inputBound } from '../src/aero/meter';
import { languageModel, type Fetch } from '../src/aero/providers';
import { providerFailure } from '../src/aero/recovery';
import { ChunkEncoder } from '../src/aero/sse';
import { ChatRequest, prepare, UnsupportedRequest } from '../src/aero/translate';
import { VIDEO_TOOL } from '../src/aero/video';
import { V2Error } from '../src/v2-error';

const modes = ['auto', 'ok', '400', '413', '429', 'sse'] as const;
type Mode = typeof modes[number];
const cacheKey = `pm-${'0'.repeat(40)}`;
const env = { OPENAI_API_KEY: 'offline', ANTHROPIC_API_KEY: 'offline' } as CloudflareBindings;

/** https://developers.openai.com/api/docs/guides/images-vision and /models/{model}
    https://platform.claude.com/docs/en/{api/errors,build-with-claude/vision,build-with-claude/context-windows}
    Use decimal MB and Claude's portable many-image side limit. Claude 4.5+ accepts input + max_tokens
    beyond the window. Sol and Astra specify a separate input ceiling; Luna lists only the window.
    Apply the documented gpt-6-astra auto/original patch rule to the catalogue's Astra variants. */
export function refusal(model: AeroModel, bytes: number, stats: ReturnType<typeof imageStats>) {
  const claude = model.provider === 'anthropic';
  if (bytes > (claude ? 128 : 512) * 1_000_000) return 'payload';
  if (stats.images > (claude ? 600 : 1500)) return 'image_count';
  if (claude && stats.largestBase64 > 10_000_000) return 'image_bytes';
  if (claude && stats.longestSide > (stats.images > 20 ? 3000 : 8000)) return 'image_side';
  if (model.providerModel.endsWith('-astra') && stats.originalPatches > 30_000) return 'image_patches';
  return 'ok';
}

const maxInput = (model: AeroModel) => model.provider === 'openai' && model.providerModel !== 'gpt-6-luna' ? 922_000 : model.context;

const emptyImages = { images: 0, imageBytes: 0, imageBase64Bytes: 0, largestBase64: 0, longestSide: 0, originalPatches: 0 };

function imageStats(body: Record<string, any>) {
  const stats = { ...emptyImages };
  function image(data: string, detail = 'auto') {
    const info = imageInfo(data);
    if (!info) throw new Error('invalid image');
    stats.images++;
    stats.imageBytes += Buffer.byteLength(data, 'base64');
    stats.imageBase64Bytes += data.length;
    stats.largestBase64 = Math.max(stats.largestBase64, data.length);
    stats.longestSide = Math.max(stats.longestSide, info.width, info.height);
    if (detail === 'auto' || detail === 'original') {
      const scale = Math.min(1, 65_535 / Math.max(info.width, info.height));
      const patches = (side: number) => Math.ceil(Math.round(side * scale) / 32);
      stats.originalPatches = Math.max(stats.originalPatches, patches(info.width) * patches(info.height));
    }
  }
  function parts(content: any) {
    if (!Array.isArray(content)) return;
    for (const part of content) {
      if (part.type === 'image_url') image(part.image_url.url.split(',')[1], part.image_url.detail);
      if (part.type === 'input_image') image(part.image_url.split(',')[1], part.detail);
      if (part.type === 'image') image(part.source.data);
      if (part.type === 'tool_result') parts(part.content);
    }
  }
  for (const item of body.input ?? body.messages) {
    parts(item.content);
    for (const frame of item.video?.frames ?? []) image(frame.jpeg);
    if (item.type === 'function_call_output') parts(item.output);
    if (item.type === 'video_read_call_output') {
      for (const frame of item.output.frames ?? []) image(frame.image_url.split(',')[1]);
    }
  }
  return stats;
}

/** Shape only: original inline Chat, Messages or Responses JSON. Chat bytes are a proxy for
    provider payload size. Reads headers, not image pixels; no tokenizer or SDK rewrite. */
export function direct(raw: string) {
  const requestBytes = Buffer.byteLength(raw);
  try {
    const body = JSON.parse(raw);
    const model = MODELS.find(m => m.id === body.model || m.providerModel === body.model);
    if (!model) return { result: 'unknown_model', reason: 'unknown_model', requestBytes, ...emptyImages };
    const stats = imageStats(body);
    const reason = refusal(model, requestBytes, stats);
    const result = reason === 'ok' ? 'ok' : providerFailure(reason === 'payload' ? 413 : 400, undefined);
    return { result, reason, requestBytes, ...stats };
  } catch {
    return { result: 'invalid_request', reason: 'invalid_shape', requestBytes, ...emptyImages };
  }
}

function reply(model: AeroModel, reason: string) {
  const claude = model.provider === 'anthropic';
  if (reason !== 'ok' && reason !== 'sse') {
    const status = reason === 'payload' || reason === '413' ? 413 : reason === '429' ? 429 : 400;
    const type = status === 429 ? 'rate_limit_error' : status === 413 ? 'request_too_large' : 'invalid_request_error';
    const message = reason === 'input_bound' ? 'Prompt is too long for the context window'
      : reason === 'prefix' ? 'Invalid signature in thinking block. The block is bound to a different conversation.' : 'Invalid request';
    return Response.json(claude ? { type: 'error', error: { type, message } } : { error: { type, message, param: null, code: null } }, { status });
  }
  const usage = { input_tokens: 10, output_tokens: 1 };
  const base = { id: 'resp_test', model: model.providerModel, object: 'response', created_at: 1 };
  const item = { type: 'message', role: 'assistant', id: 'msg_test', content: [] };
  const index = { item_id: item.id, output_index: 0, content_index: 0 };
  const events = claude ? [
    { type: 'message_start', message: { ...item, model: base.model, stop_reason: null, stop_sequence: null, usage } },
    { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
    { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'ok' } },
    { type: 'content_block_stop', index: 0 },
    { type: 'message_delta', delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } },
    { type: 'message_stop' },
  ] : [
    { type: 'response.created', response: { ...base, status: 'in_progress', output: [], usage: null } },
    { type: 'response.output_item.added', output_index: 0, item: { ...item, status: 'in_progress' } },
    { type: 'response.output_text.delta', ...index, delta: 'ok', logprobs: [] },
    { type: 'response.output_item.done', output_index: 0, item: { ...item, status: 'completed', content: [{ type: 'output_text', text: 'ok', annotations: [] }] } },
    { type: 'response.completed', response: { ...base, status: 'completed', usage: { ...usage, total_tokens: 11 } } },
  ];
  const error = claude ? { type: 'error', error: { type: 'overloaded_error', message: 'Overloaded' } }
    : { type: 'error', code: 'server_error', message: 'Server error', param: null };
  const frames = reason === 'sse' ? [...events.slice(0, 3), error] : events;
  const text = frames.map((event, i) => `event: ${event.type}\ndata: ${JSON.stringify(claude ? event : { ...event, sequence_number: i })}\n\n`).join('');
  return new Response(text, { headers: { 'content-type': 'text/event-stream' } });
}

function mismatches(body: Record<string, any>, prefixes: Map<string, string>) {
  const hash = new Bun.CryptoHasher('sha256');
  const append = (value: unknown) => hash.update(JSON.stringify(value, (key, v) => key === 'cache_control' ? undefined : v));
  append([body.system, body.tools]);
  let count = 0;
  for (const message of body.messages) {
    append(message.role);
    for (const part of Array.isArray(message.content) ? message.content : [message.content]) {
      if (part.type === 'thinking' && part.signature) {
        const prefix = hash.copy().digest('hex');
        if (!prefixes.has(part.signature)) prefixes.set(part.signature, prefix);
        if (prefixes.get(part.signature) !== prefix) count++;
      }
      append(part);
    }
  }
  return count;
}

export async function replay(raw: string, mode: Mode = 'auto', prefixes?: Map<string, string>) {
  const stats = {
    requestBytes: Buffer.byteLength(raw), upstreamBytes: 0, ...emptyImages,
    inputBound: 0, context: 0, maxInput: 0, maxOutput: 0, status: 0, frames: 0, mismatches: 0,
  };
  const report = (result: string, reason = result) => ({ result, reason, ...stats });
  try {
    const request = new Request('https://offline.invalid/', {
      method: 'POST', headers: { 'content-length': String(stats.requestBytes) },
      body: stats.requestBytes <= AERO_BODY_BYTES ? raw : null,
    });
    const parsed = ChatRequest.safeParse(await readJsonLimited(new Context(request), AERO_BODY_BYTES));
    if (!parsed.success) return report('invalid_request', 'schema');
    const model = modelById(parsed.data.model);
    if (!model) return report('unknown_model');
    stats.context = model.context;
    stats.maxInput = maxInput(model);
    prepare(parsed.data, model, cacheKey);
    const { audio, video, ...options } = prepare(ChatRequest.parse(parsed.data), model, cacheKey);
    let reason = 'sdk', failure: string | undefined;
    const upstream: Fetch = async (url, init) => {
      const path = model.provider === 'anthropic' ? '/messages' : '/responses';
      if (stats.status || !String(url).endsWith(path) || init?.method !== 'POST' || typeof init.body !== 'string') throw new Error('unexpected SDK call');
      const body = JSON.parse(init.body);
      if (body.stream !== true || body.model !== model.providerModel) throw new Error('unexpected SDK body');
      stats.inputBound = inputBound(model.provider, body);
      const field = model.provider === 'anthropic' ? 'max_tokens' : 'max_output_tokens';
      stats.maxOutput = body[field] = Math.min(body[field] ?? Infinity, options.maxOutputTokens ?? Infinity, model.maxOutput);
      stats.upstreamBytes = Buffer.byteLength(JSON.stringify(body));
      Object.assign(stats, imageStats(body));
      reason = mode === 'auto' ? refusal(model, stats.upstreamBytes, stats) : mode;
      if (prefixes && model.provider === 'anthropic') {
        stats.mismatches = mismatches(body, prefixes);
        const controls = new Headers(init.headers).get('anthropic-beta')?.includes('thinking-binding-controls-2026-08-01');
        if (stats.mismatches && !(controls && body.thinking?.block_binding?.prefix_mismatch_behavior === 'drop_block')) reason = 'prefix';
      }
      if (mode === 'auto' && reason === 'ok' && stats.inputBound > stats.maxInput) reason = 'input_bound';
      const response = reply(model, reason);
      stats.status = response.status;
      return response;
    };
    const fetch = withMedia(upstream, audio, video, model.provider === 'openai' && !!options.tools?.[VIDEO_TOOL]);
    const encoder = new ChunkEncoder('offline', model.id, model.provider);
    const stream = streamText({
      ...options, model: languageModel(env, model, fetch), maxRetries: 0, includeRawChunks: true,
      experimental_download: async urls => { if (urls.length) throw new Error('offline'); return []; },
      onError: ({ error }) => { failure ??= providerFailure(stats.status, error); },
    });
    for await (const part of stream.fullStream) stats.frames += encoder.accept(part).length;
    if (!stats.status) return report('upstream_error', 'sdk');
    if (encoder.failed || !encoder.usage || !encoder.usage.output) return report(failure ?? providerFailure(stats.status, undefined), reason);
    stats.frames += encoder.close(encoder.usage).length;
    return report('ok', reason);
  } catch (error) {
    if (error instanceof V2Error) return report(error.code);
    if (error instanceof UnsupportedRequest) return report('invalid_request', error.reason);
    return report('upstream_error', 'sdk');
  }
}

if (import.meta.main) {
  globalThis.AI_SDK_LOG_WARNINGS = false;
  const mode = Bun.argv[2] === 'direct' ? 'direct' : modes.find(m => m === (Bun.argv[2] ?? 'auto'));
  if (!mode) process.exit(2);
  const raw = await Bun.stdin.text();
  console.log(JSON.stringify(mode === 'direct' ? direct(raw) : await replay(raw, mode)));
}
