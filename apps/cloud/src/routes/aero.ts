import { Hono, type Context } from 'hono';
import type { Env } from '../env';
import { refusal, spendable } from '../billing/ledger';
import { clientIp, consume } from '../abuse';
import { AERO_BODY_BYTES, readJsonLimited, REQUEST_ID } from '../body';
import { MODELS, modelById } from '../aero/catalogue';
import type { CallStart } from '../aero/call';
import { endpointFor } from '../aero/providers';
import { priced, pricingOf } from '../aero/pricing';
import { ChatRequest, UnsupportedRequest, invalidRequest, prepare } from '../aero/translate';
import { V2Error } from '../v2-error';
import { ownWorkspace } from '../access';

async function sha256(text: string): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, '0')).join('');
}

/** The thread's prompt cache key, scoped to the account. The client may name its thread (`prompt_cache_key` or
    `X-Powermove-Thread`); otherwise the thread's opening (system prompt and first user turn) names it, which no
    later turn changes. */
async function cacheKey(c: Context<Env>, userId: string, request: ChatRequest): Promise<string> {
  const named = request.prompt_cache_key ?? c.req.header('X-Powermove-Thread');
  const opening = named ?? JSON.stringify([request.messages.find(m => m.role === 'system' || m.role === 'developer')?.content ?? null, request.messages.find(m => m.role === 'user')?.content ?? null]);
  return `pm-${(await sha256(`${userId}\n${opening}`)).slice(0, 40)}`;
}

export const aero = new Hono<Env>()
  // Aero (and only Aero) needs the pricing secret: without a usable one every Aero route answers 503 `misconfigured`.
  .use('*', async (c, next) => { pricingOf(c.env); await next(); })
  .get('/models', (c) => {
    if (!c.var.session) throw new V2Error(401, 'unauthorized');
    const pricing = pricingOf(c.env);
    return c.json({
      fxHistory: true,
      data: MODELS.filter(model => priced(pricing, model)).map(model => ({ id: model.id, name: model.name, efforts: model.efforts, defaultEffort: model.defaultEffort, context: model.context, ...(model.default && { default: true }) })),
    });
  })
  .use('/chat/completions', async (c, next) => {
    const session = c.var.session;
    if (!session) throw new V2Error(401, 'unauthorized');
    const key = c.req.method === 'GET' ? `resume:${clientIp(c)}` : clientIp(c);
    const edge = await c.env.RL_AERO?.limit({ key });
    if (edge && !edge.success) throw new V2Error(429, 'rate_limited', 60);
    await next();
  })
  .get('/chat/completions', async (c) => {
    const requestId = c.req.header('X-Powermove-Request-Id');
    const frame = c.req.header('X-Powermove-Frame');
    if (!requestId || !REQUEST_ID.test(requestId) || !frame || !/^\d{1,8}$/.test(frame)) throw new V2Error(400, 'invalid_request');
    const calls = c.env.AERO_CALLS;
    if (!calls) throw new V2Error(503, 'inference_unavailable');
    const key = `request:${c.var.session!.userId}:${requestId}`;
    return calls.get(calls.idFromName(key)).fetch('https://aero-call/resume', { headers: { 'X-Powermove-Frame': frame }, signal: c.req.raw.signal });
  })
  .post('/chat/completions', async (c) => {
    const userId = c.var.session!.userId;
    const rate = await consume(c.var.data.db, 'aero_user', userId);
    if (!rate.ok) throw new V2Error(429, 'rate_limited', rate.retryAfterSeconds);
    const workspaceId = await ownWorkspace(c.var.data.db, userId, c.req.header('X-Powermove-Workspace'));
    const { remainingNano, subscriptionId, period, refusal: empty } = await spendable(c.var.data.db, workspaceId, pricingOf(c.env).creditNanoUsd);
    if (!subscriptionId || !period) throw new V2Error(402, await refusal(c.var.data.db, workspaceId));
    if (remainingNano <= 0) throw new V2Error(402, empty);
    const parsed = ChatRequest.safeParse(await readJsonLimited(c, AERO_BODY_BYTES));
    if (!parsed.success) throw invalidRequest(parsed.error);
    const request = parsed.data;
    const recover = c.req.header('X-Powermove-Stream') === 'resume-v1';
    if (!recover && request.messages.length > 2_000) throw new V2Error(400, 'invalid_request', undefined, 'schema');
    const model = modelById(request.model);
    if (!model || !priced(pricingOf(c.env), model)) throw new V2Error(400, 'unknown_model');
    const thread = await cacheKey(c, userId, request);
    // Validated here so a bad request is a 400 before any call starts (the call's object prepares it again).
    try { prepare(request, model, thread, !recover); } catch (error) {
      if (error instanceof UnsupportedRequest) throw invalidRequest(error);
      throw error;
    }
    const clientId = c.req.header('X-Powermove-Request-Id');
    if (clientId !== undefined && !REQUEST_ID.test(clientId)) {
      console.warn('aero invalid_request', 'request_id');
      throw new V2Error(400, 'invalid_request', undefined, 'request_id');
    }
    const requestId = clientId ?? c.var.requestId;
    // The call runs in a Durable Object of its own, named by the request's one ledger row: it reserves, calls the
    // provider once, and settles, whatever happens to this Worker or the client.
    const key = `request:${userId}:${requestId}`;
    const calls = c.env.AERO_CALLS;
    if (!calls) throw new V2Error(503, 'inference_unavailable');
    endpointFor(c.env, model.provider);
    const start: CallStart = { request, workspaceId, userId, requestId, key, cacheKey: thread, recover };
    const response = await calls.get(calls.idFromName(key)).fetch('https://aero-call/start', {
      method: 'POST', headers: { 'content-type': 'application/json', ...(start.recover && { 'X-Powermove-Stream': 'resume-v1' }) },
      body: JSON.stringify(start), signal: c.req.raw.signal,
    });
    if (!response.ok) return response;
    c.header('Content-Type', 'text/event-stream; charset=utf-8');
    c.header('Cache-Control', 'private, no-store, no-transform');
    c.header('X-Accel-Buffering', 'no');
    c.header('X-Powermove-Request-Id', requestId);
    return c.body(response.body as ReadableStream);
  });
