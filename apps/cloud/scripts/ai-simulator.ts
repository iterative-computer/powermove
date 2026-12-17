/* A local stand-in for the OpenAI Responses API and the Anthropic Messages API, so Aero runs with no provider keys.
   It streams a canned reply in each provider's own SSE format: summarized reasoning (with a signature or an encrypted
   item), text, and a call to the first tool when the request offers tools and the newest message is not a tool result.
   Usage is reported like the real APIs, cache included: the first request of a thread writes the cache (Anthropic) and
   later ones read it (both). A user message containing "[slow]" streams slowly, for abort tests. Token counting
   (Anthropic's count_tokens, OpenAI's input_tokens) answers the input the stream would bill. Tests can script the
   next replies (`queue`): the provider's raw usage JSON to report, or a failure (an HTTP error, an error event
   mid-stream, a stream cut off before its usage).

   It also stands in for ElevenLabs Scribe (`POST /elevenlabs/v1/speech-to-text`): it reads the FLAC upload's length
   and answers a canned verbatim transcript (fillers kept) spread across it, in Scribe's JSON shape.

   bun scripts/ai-simulator.ts [--port 4010]
   AERO_OPENAI_BASE_URL=http://localhost:4010/openai/v1  AERO_ANTHROPIC_BASE_URL=http://localhost:4010/anthropic/v1
   ELEVENLABS_BASE_URL=http://localhost:4010/elevenlabs */
import { pcmBytes } from '../src/aero/audio';
import { streamInfo } from '../src/transcribe/flac';

export interface SimulatorRequest { provider: 'openai' | 'anthropic'; body: Record<string, any>; headers: Record<string, string> }
/** One scripted reply. `usage` is the provider's own usage JSON: Anthropic's `start` (message_start) and `delta`
    (message_delta), OpenAI's `usage` (response.completed). `fail`: 'http' answers 400 before any stream, 'http500' a retryable 500; 'error'
    streams the start and some text, then an error event; 'cut' streams the start and some text, then ends; 'failed'
    ends an OpenAI response with response.failed carrying partial usage; 'cut-after-delta' ends an Anthropic
    stream after its message_delta, before message_stop; 'stall' goes silent after its first text for 30 s. */
export interface Script { videoCalls?: Record<string, unknown>[]; start?: Record<string, unknown>; delta?: Record<string, unknown>; usage?: Record<string, unknown>; fail?: 'http' | 'http500' | 'http429' | 'error' | 'cut' | 'failed' | 'cut-after-delta' | 'stall' }
export interface Simulator {
  url: string;
  requests: SimulatorRequest[];
  /** Token-count calls. */
  counts: SimulatorRequest[];
  /** Scales the token counts it answers (a count that under-reports, for tests). */
  countScale: number;
  /** Replies for the next generation requests, in order. */
  queue: Script[];
  /** Streams the client cut off before the end. */
  aborted: number;
  /** Scribe uploads: the form's fields and the file's size. */
  transcriptions: ScribeRequest[];
  /** Replies for the next Scribe uploads: 'http400' refuses the audio, 'http500' fails, 'garbage' answers non-JSON. */
  scribeQueue: Array<'http400' | 'http500' | 'garbage'>;
  stop(): Promise<void>;
}
export interface ScribeRequest { fields: Record<string, string>; bytes: number; seconds: number | null; headers: Record<string, string> }
/** The simulator's transcript: a talking-head take with its fillers and a restart. */
export const SCRIBE_WORDS = ['Okay,', 'um,', 'so', 'this', 'is', 'the', 'the', 'simulator', 'speaking.'];

const encoder = new TextEncoder();
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
/** Count PCM by duration and ordinary JSON at one token per four characters. */
function openaiTokens(body: Record<string, any>) {
  let audio = 0;
  const input = Array.isArray(body.input) ? body.input.map(item => {
    if (item?.type === 'video_read_call_output' && typeof item.output === 'object') {
      const url = item.output.audio?.audio_url;
      if (url) audio += Math.ceil((atob(url.split(',')[1]).length - 44) / 1600);
      return { ...item, output: {} };
    }
    if (item?.type !== 'function_call_output' || !Array.isArray(item.output)) return item;
    return { ...item, output: item.output.map((part: any) => {
      if (part?.type !== 'input_audio' || typeof part.audio_url !== 'string') return part;
      audio += Math.ceil(pcmBytes(part.audio_url.split(',')[1] ?? '') / 1600);
      return { ...part, audio_url: '' };
    }) };
  }) : body.input;
  return tokens([body.instructions, input, body.tools]) + audio;
}

/** A JPEG's header alone: its SOF0 says the pixel size (for tests that only read dimensions). */
export function jpegHeader(width: number, height: number): Uint8Array {
  return new Uint8Array([0xff, 0xd8, 0xff, 0xc0, 0x00, 0x0b, 0x08, height >> 8, height & 0xff, width >> 8, width & 0xff, 0x01, 0x01, 0x11, 0x00, 0xff, 0xd9]);
}
export const tokens = (value: unknown) => Math.max(1, Math.ceil(JSON.stringify(value ?? '').length / 4));

function lastUserText(messages: any[]): string {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m.role === 'user' || m.type === 'message' && m.role === 'user') {
      const content = m.content;
      if (typeof content === 'string') return content;
      if (Array.isArray(content)) return content.map((part: any) => part.text ?? '').join(' ');
    }
  }
  return '';
}

export function startAiSimulator(options: { port?: number } = {}): Simulator {
  const requests: SimulatorRequest[] = [];
  const counts: SimulatorRequest[] = [];
  const queue: Script[] = [];
  const transcriptions: ScribeRequest[] = [];
  const scribeQueue: Simulator['scribeQueue'] = [];
  const seenThreads = new Set<string>();

  async function scribe(request: Request): Promise<Response> {
    const headers: Record<string, string> = {};
    request.headers.forEach((value, key) => { headers[key] = value; });
    if (!headers['xi-api-key']) return Response.json({ detail: { message: 'Missing API key' } }, { status: 401 });
    const form = await request.formData();
    const fields: Record<string, string> = {};
    let bytes = 0, seconds: number | null = null;
    for (const [name, value] of form.entries()) {
      if (typeof value === 'string') { fields[name] = value; continue; }
      const file = new Uint8Array(await (value as Blob).arrayBuffer());
      bytes = file.length;
      const info = streamInfo(file);
      seconds = info ? info.totalSamples / info.sampleRate : null;
    }
    transcriptions.push({ fields, bytes, seconds, headers });
    const scripted = scribeQueue.shift();
    if (scripted === 'http400') return Response.json({ detail: { message: 'Invalid audio' } }, { status: 400 });
    if (scripted === 'http500') return Response.json({ detail: { message: 'Internal error' } }, { status: 500 });
    if (scripted === 'garbage') return new Response('<html>oops</html>', { headers: { 'content-type': 'text/html' } });
    if (seconds === null) return Response.json({ detail: { message: 'Unsupported audio' } }, { status: 400 });
    // The words spread over the audio, a space between each, a sound tag at the end.
    const step = seconds / (SCRIBE_WORDS.length + 1);
    const words: Array<Record<string, unknown>> = [];
    SCRIBE_WORDS.forEach((text, i) => {
      const start = Number((step * (i + 0.5)).toFixed(3)), end = Number((step * (i + 1.2)).toFixed(3));
      if (i > 0) words.push({ text: ' ', start: Number((step * (i + 0.2)).toFixed(3)), end: start, type: 'spacing', speaker_id: 'speaker_0' });
      words.push({ text, start, end, type: 'word', speaker_id: 'speaker_0', logprob: -0.01 });
    });
    words.push({ text: '(laughter)', start: Number((step * SCRIBE_WORDS.length + step * 0.3).toFixed(3)), end: Number((seconds - 0.01).toFixed(3)), type: 'audio_event', speaker_id: 'speaker_0' });
    return Response.json({ language_code: fields.language_code ?? 'en', language_probability: 0.99, text: SCRIBE_WORDS.join(' ') + ' (laughter)', words, transcription_id: crypto.randomUUID() });
  }

  const server = Bun.serve({
    port: options.port ?? 0,
    idleTimeout: 60,
    async fetch(request) {
      const url = new URL(request.url);
      if (request.method === 'GET' && url.pathname === '/health') return new Response('ok');
      if (request.method !== 'POST') return new Response('not found', { status: 404 });
      if (url.pathname === '/elevenlabs/v1/speech-to-text') return scribe(request);
      const body = await request.json().catch(() => null) as Record<string, any> | null;
      if (!body) return Response.json({ error: { message: 'bad json' } }, { status: 400 });
      const headers: Record<string, string> = {};
      request.headers.forEach((value, key) => { headers[key] = value; });
      if (url.pathname === '/openai/v1/responses/input_tokens') {
        counts.push({ provider: 'openai', body, headers });
        return Response.json({ object: 'response.input_tokens', input_tokens: Math.floor(openaiTokens(body) * simulator.countScale) });
      }
      if (url.pathname === '/anthropic/v1/messages/count_tokens') {
        counts.push({ provider: 'anthropic', body, headers });
        return Response.json({ input_tokens: Math.floor(tokens([body.system, body.messages, body.tools]) * simulator.countScale) });
      }
      if (url.pathname === '/openai/v1/responses' || url.pathname === '/anthropic/v1/messages') {
        const provider = url.pathname.startsWith('/openai') ? 'openai' : 'anthropic';
        requests.push({ provider, body, headers });
        const script = queue.shift() ?? {};
        if (script.fail === 'http429') return Response.json({ type: 'error', error: { type: 'rate_limit_error', message: 'scripted failure' } }, { status: 429, headers: { 'Retry-After': '2' } });
        if (script.fail === 'http500') return Response.json({ type: 'error', error: { type: 'api_error', message: 'scripted failure' } }, { status: 500 });
        if (script.fail === 'http') return Response.json({ type: 'error', error: { type: 'invalid_request_error', message: 'scripted failure' } }, { status: 400 });
        return provider === 'openai' ? openai(body, request.signal, script) : anthropic(body, request.signal, script);
      }
      return Response.json({ error: { message: 'not found' } }, { status: 404 });
    },
  });

  /** One reply plan for both providers. */
  function plan(messages: any[], tools: any[] | undefined, lastIsToolResult: boolean) {
    const user = lastUserText(messages);
    const slow = user.includes('[slow]');
    const toolName: string | undefined = !lastIsToolResult && tools?.length ? (tools[0].name ?? tools[0].function?.name) : undefined;
    const text = lastIsToolResult ? 'The tool finished. Done.' : toolName ? `I'll use ${toolName}.` : `You said: ${user.slice(0, 80)}`;
    const pieces = slow ? Array.from({ length: 60 }, (_, i) => `word${i} `) : text.match(/.{1,8}/g) ?? [text];
    return { slow, toolName, pieces, reasoning: ['Thinking about ', 'the request.'] };
  }

  function stream(signal: AbortSignal, run: (send: (event: string, data: unknown) => void) => Promise<void>): Response {
    const body = new ReadableStream<Uint8Array>({
      async start(controller) {
        const send = (event: string, data: unknown) => {
          if (signal.aborted) throw new Error('aborted');
          controller.enqueue(encoder.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
        };
        try { await run(send); controller.close(); } catch { simulator.aborted++; try { controller.close(); } catch { /* cancelled */ } }
      },
    });
    return new Response(body, { headers: { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' } });
  }

  function openai(body: Record<string, any>, signal: AbortSignal, script: Script): Response {
    const input: any[] = Array.isArray(body.input) ? body.input : [];
    const lastIsToolResult = input.at(-1)?.type === 'function_call_output';
    const { slow, toolName, pieces, reasoning } = plan(input, body.tools, lastIsToolResult);
    const inputTokens = openaiTokens(body);
    const key = body.prompt_cache_key ? `openai:${body.prompt_cache_key}` : null;
    const cached = key && seenThreads.has(key) ? Math.floor(inputTokens * 0.8 / 64) * 64 : 0;
    if (key) seenThreads.add(key);
    const id = `resp_${crypto.randomUUID().replaceAll('-', '')}`;
    const created = Math.floor(Date.now() / 1000);
    return stream(signal, async (send) => {
      let seq = 0;
      const out = (type: string, data: Record<string, unknown>) => send(type, { type, sequence_number: seq++, ...data });
      out('response.created', { response: { id, object: 'response', created_at: created, model: body.model, status: 'in_progress', output: [], usage: null } });
      let index = 0;
      let outputTokens = 0;
      if (body.reasoning?.effort && body.reasoning.effort !== 'none') {
        const rid = `rs_${index}`;
        out('response.output_item.added', { output_index: index, item: { type: 'reasoning', id: rid, summary: [], encrypted_content: null } });
        out('response.reasoning_summary_part.added', { item_id: rid, output_index: index, summary_index: 0, part: { type: 'summary_text', text: '' } });
        for (const delta of reasoning) out('response.reasoning_summary_text.delta', { item_id: rid, output_index: index, summary_index: 0, delta });
        out('response.reasoning_summary_text.done', { item_id: rid, output_index: index, summary_index: 0, text: reasoning.join('') });
        out('response.reasoning_summary_part.done', { item_id: rid, output_index: index, summary_index: 0, part: { type: 'summary_text', text: reasoning.join('') } });
        out('response.output_item.done', { output_index: index, item: { type: 'reasoning', id: rid, summary: [{ type: 'summary_text', text: reasoning.join('') }], encrypted_content: 'sim-encrypted-reasoning' } });
        outputTokens += 12;
        index++;
      }
      const mid = `msg_${index}`;
      out('response.output_item.added', { output_index: index, item: { type: 'message', id: mid, role: 'assistant', status: 'in_progress', content: [] } });
      out('response.content_part.added', { item_id: mid, output_index: index, content_index: 0, part: { type: 'output_text', text: '', annotations: [] } });
      for (const delta of pieces) {
        if (script.fail === 'stall' && delta !== pieces[0]) { for (let i = 0; i < 300 && !signal.aborted; i++) await sleep(100); return; }
        if (slow) await sleep(25);
        out('response.output_text.delta', { item_id: mid, output_index: index, content_index: 0, delta, logprobs: [] });
        outputTokens += 2;
      }
      if (script.fail === 'cut') return;
      if (script.fail === 'error') { send('error', { type: 'error', sequence_number: seq++, code: 'server_error', message: 'scripted failure', param: null }); return; }
      const text = pieces.join('');
      out('response.output_text.done', { item_id: mid, output_index: index, content_index: 0, text, logprobs: [] });
      out('response.content_part.done', { item_id: mid, output_index: index, content_index: 0, part: { type: 'output_text', text, annotations: [] } });
      out('response.output_item.done', { output_index: index, item: { type: 'message', id: mid, role: 'assistant', status: 'completed', content: [{ type: 'output_text', text, annotations: [] }] } });
      index++;
      if (toolName) {
        const fid = `fc_${index}`, callId = `call_${crypto.randomUUID().slice(0, 8)}`;
        const args = JSON.stringify({ note: 'from the simulator' });
        out('response.output_item.added', { output_index: index, item: { type: 'function_call', id: fid, call_id: callId, name: toolName, arguments: '', status: 'in_progress' } });
        for (const delta of [args.slice(0, 10), args.slice(10)]) out('response.function_call_arguments.delta', { item_id: fid, output_index: index, delta });
        out('response.function_call_arguments.done', { item_id: fid, output_index: index, arguments: args });
        out('response.output_item.done', { output_index: index, item: { type: 'function_call', id: fid, call_id: callId, name: toolName, arguments: args, status: 'completed' } });
        outputTokens += 10;
      }
      for (const item of script.videoCalls ?? []) {
        out('response.output_item.added', { output_index: index, item });
        out('response.output_item.done', { output_index: index++, item });
      }
      if (script.fail === 'failed') { out('response.failed', { response: { id, object: 'response', created_at: created, model: body.model, status: 'failed', error: { code: 'server_error', message: 'scripted failure' }, usage: { input_tokens: 3, input_tokens_details: { cached_tokens: 0 }, output_tokens: 2, output_tokens_details: { reasoning_tokens: 0 }, total_tokens: 5 } } }); return; }
      out('response.completed', { response: { id, object: 'response', created_at: created, model: body.model, status: 'completed', usage: script.usage ?? { input_tokens: inputTokens, input_tokens_details: { cached_tokens: cached }, output_tokens: outputTokens, output_tokens_details: { reasoning_tokens: body.reasoning?.effort && body.reasoning.effort !== 'none' ? 12 : 0 }, total_tokens: inputTokens + outputTokens } } });
    });
  }

  function anthropic(body: Record<string, any>, signal: AbortSignal, script: Script): Response {
    const messages: any[] = Array.isArray(body.messages) ? body.messages : [];
    const last = messages.at(-1);
    const lastIsToolResult = Array.isArray(last?.content) && last.content.some((part: any) => part.type === 'tool_result');
    let { slow, toolName, pieces, reasoning } = plan(messages, body.tools, lastIsToolResult);
    let smoke = messages.length - 1;
    while (smoke >= 0 && !lastUserText([messages[smoke]]).includes('[aero-smoke]')) smoke--;
    let args = JSON.stringify({ note: 'from the simulator' });
    if (smoke !== -1 && body.tools?.some((tool: any) => tool.name === 'script')) {
      const step = messages.slice(smoke + 1).filter(m => m.role === 'assistant').length;
      const steps = lastUserText([messages[smoke]]).includes('[multi]') ? 8 : 1;
      toolName = step < steps ? 'script' : undefined;
      const script = step === steps - 1
        ? `return await pm.text.add("Smoke", {name: "Smoke", start: 0, duration: 1});`
        : 'return (await pm.project.state()).composition.duration;';
      args = JSON.stringify({ op: 'run', args: { script, label: 'Aero smoke check' } });
      if (!slow) pieces = [toolName ? 'Checking the composition.' : 'Done.'];
    }
    const inputTokens = tokens([body.system, body.messages, body.tools]);
    const key = `anthropic:${JSON.stringify([body.system, body.tools]).length}:${tokens(body.system)}`;
    const seen = seenThreads.has(key);
    seenThreads.add(key);
    const cacheRead = seen ? Math.floor(inputTokens * 0.8) : 0;
    const cacheWrite = seen ? Math.floor(inputTokens * 0.1) : Math.floor(inputTokens * 0.8);
    const fresh = inputTokens - cacheRead - cacheWrite;
    const id = `msg_${crypto.randomUUID().replaceAll('-', '')}`;
    return stream(signal, async (send) => {
      const out = (type: string, data: Record<string, unknown>) => send(type, { type, ...data });
      out('message_start', { message: { id, type: 'message', role: 'assistant', model: body.model, content: [], stop_reason: null, stop_sequence: null, usage: script.start ?? { input_tokens: fresh, cache_creation_input_tokens: cacheWrite, cache_read_input_tokens: cacheRead, output_tokens: 1 } } });
      let index = 0;
      let outputTokens = 0;
      if (body.thinking && body.thinking.type !== 'disabled') {
        out('content_block_start', { index, content_block: { type: 'thinking', thinking: '', signature: '' } });
        for (const thinking of reasoning) out('content_block_delta', { index, delta: { type: 'thinking_delta', thinking } });
        out('content_block_delta', { index, delta: { type: 'signature_delta', signature: 'sim-signature' } });
        out('content_block_stop', { index });
        outputTokens += 12;
        index++;
      }
      out('content_block_start', { index, content_block: { type: 'text', text: '' } });
      for (const text of pieces) {
        if (script.fail === 'stall' && text !== pieces[0]) { for (let i = 0; i < 300 && !signal.aborted; i++) await sleep(100); return; }
        if (slow) await sleep(25);
        out('content_block_delta', { index, delta: { type: 'text_delta', text } });
        outputTokens += 2;
      }
      if (script.fail === 'cut') return;
      if (script.fail === 'error') { out('error', { error: { type: 'overloaded_error', message: 'scripted failure' } }); return; }
      out('content_block_stop', { index });
      index++;
      if (toolName) {
        out('content_block_start', { index, content_block: { type: 'tool_use', id: `toolu_${crypto.randomUUID().slice(0, 8)}`, name: toolName, input: {} } });
        for (const partial_json of [args.slice(0, 10), args.slice(10)]) out('content_block_delta', { index, delta: { type: 'input_json_delta', partial_json } });
        out('content_block_stop', { index });
        outputTokens += 10;
      }
      out('message_delta', { delta: { stop_reason: toolName ? 'tool_use' : 'end_turn', stop_sequence: null }, usage: script.delta ?? { output_tokens: outputTokens } });
      if (script.fail === 'cut-after-delta') return;
      out('message_stop', {});
    });
  }

  const simulator: Simulator = { url: `http://localhost:${server.port}`, requests, counts, queue, countScale: 1, aborted: 0, transcriptions, scribeQueue, stop: async () => { await server.stop(true); } };
  return simulator;
}

if (import.meta.main) {
  const portFlag = process.argv.indexOf('--port');
  const simulator = startAiSimulator({ port: portFlag > 0 ? Number(process.argv[portFlag + 1]) : 4010 });
  console.log(`AI simulator on ${simulator.url}`);
  console.log(`AERO_OPENAI_BASE_URL=${simulator.url}/openai/v1`);
  console.log(`AERO_ANTHROPIC_BASE_URL=${simulator.url}/anthropic/v1`);
  console.log(`ELEVENLABS_BASE_URL=${simulator.url}/elevenlabs`);
}
