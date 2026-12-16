import { Hono, type Context } from 'hono';
import type { Env } from '../env';
import { refusal, spendable } from '../billing/ledger';
import { clientIp, consume } from '../abuse';
import { AERO_BODY_BYTES, readJsonLimited } from '../body';
import { IMAGE_MODELS, type ImageModel, MODELS, modelById } from '../aero/catalogue';
import type { CallStart } from '../aero/call';
import { endpointFor, imageEndpoint } from '../aero/providers';
import { type Pricing, imageCost, imagePriceOf, pricingOf } from '../aero/pricing';
import { imageRefusal, typicalImageTokens } from '../aero/imagegen';
import { ChatRequest, UnsupportedRequest, invalidRequest, prepare } from '../aero/translate';
import { V2Error } from '../v2-error';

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

const REQUEST_ID = /^[A-Za-z0-9._:-]{8,128}$/;

/** An image model as the app's picker shows it: available when the Worker has its provider's key and its price,
    with what a typical image costs in credits (rounded up to a tenth). */
function imageListing(env: CloudflareBindings, pricing: Pricing, model: ImageModel) {
  const price = imagePriceOf(pricing, model);
  const available = price !== null && imageEndpoint(env, model.provider) !== null;
  return {
    id: model.id, name: model.name, provider: model.provider, ...(model.default && { default: true }), available,
    ...(!available && { reason: `${model.name} isn’t available right now.` }),
    ...(price && { credits: { perImage: Math.ceil(imageCost(price, { textInput: 0, imageInput: 0, textOutput: 0, imageOutput: typicalImageTokens(model) }) * 10 / pricing.creditNanoUsd) / 10 } }),
  };
}

export const aero = new Hono<Env>()
  // Aero (and only Aero) needs the pricing secret: without a usable one every Aero route answers 503 `misconfigured`.
  .use('*', async (c, next) => { pricingOf(c.env); await next(); })
  .get('/models', (c) => {
    if (!c.var.session) throw new V2Error(401, 'unauthorized');
    const pricing = pricingOf(c.env);
    return c.json({
      data: MODELS.map(model => ({ id: model.id, name: model.name, efforts: model.efforts, defaultEffort: model.defaultEffort, context: model.context, ...(model.default && { default: true }) })),
      images: IMAGE_MODELS.map(model => imageListing(c.env, pricing, model)),
    });
  })
  // Image generation (aero/imagegen.ts): each request runs in a Durable Object of its own, named by its one ledger
  // row, which checks it, holds its cost, calls the provider once, settles, and keeps the answer for the request's
  // repeats. Its errors carry a reason for a person, and their retry time in the body too.
  .post('/images', async (c) => {
    try {
      const session = c.var.session;
      if (!session) throw new V2Error(401, 'unauthorized', undefined, 'Sign in to Powermove to make images.');
      const busy = (retryAfter: number) => new V2Error(429, 'rate_limited', retryAfter, 'Too many image requests. Try again in a moment.', { cause: 'too_many_requests' });
      const edge = await c.env.RL_AERO?.limit({ key: clientIp(c) });
      if (edge && !edge.success) throw busy(60);
      const rate = await consume(c.var.data.db, 'aero_image_user', session.userId);
      if (!rate.ok) throw busy(rate.retryAfterSeconds);
      const clientId = c.req.header('X-Powermove-Request-Id');
      if (clientId !== undefined && !REQUEST_ID.test(clientId)) {
        throw new V2Error(400, 'invalid_request', undefined, 'The request id must be 8 to 128 letters, digits, periods, underscores, colons or hyphens.', { cause: 'request_id' });
      }
      const declared = c.req.header('content-length');
      if (declared !== undefined && (!/^\d+$/.test(declared) || Number(declared) > AERO_BODY_BYTES)) {
        throw new V2Error(413, 'invalid_request', undefined, 'This request is too large. Send smaller reference images (32 MB in all at most).', { cause: 'too_large' });
      }
      const images = c.env.AERO_IMAGES;
      if (!images) throw new V2Error(503, 'unavailable', undefined, 'Image generation isn’t available right now. Try again later, or contact Powermove support.', { cause: 'not_configured' });
      const requestId = clientId ?? c.var.requestId;
      const key = `image:${session.userId}:${requestId}`;
      const response = await images.get(images.idFromName(key)).fetch('https://aero-image/', {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'X-Powermove-User': session.userId, 'X-Powermove-Request-Id': requestId, 'X-Powermove-Key': key },
        body: c.req.raw.body, signal: c.req.raw.signal,
        // @ts-expect-error: a streamed request body (Bun and undici need it; Workers ignore it).
        duplex: 'half',
      });
      const answer = new Response(response.body, response);
      answer.headers.set('X-Powermove-Request-Id', requestId);
      return answer;
    } catch (error) {
      if (error instanceof V2Error) return imageRefusal(error);
      throw error;
    }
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
    const { remainingNano, subscriptionId, period, refusal: empty } = await spendable(c.var.data.db, userId, pricingOf(c.env).creditNanoUsd);
    if (!subscriptionId || !period) throw new V2Error(402, await refusal(c.var.data.db, userId));
    if (remainingNano <= 0) throw new V2Error(402, empty);
    const parsed = ChatRequest.safeParse(await readJsonLimited(c, AERO_BODY_BYTES));
    if (!parsed.success) throw invalidRequest(parsed.error);
    const request = parsed.data;
    const model = modelById(request.model);
    if (!model) throw new V2Error(400, 'unknown_model');
    const thread = await cacheKey(c, userId, request);
    // Validated here so a bad request is a 400 before any call starts (the call's object prepares it again).
    try { prepare(request, model, thread); } catch (error) {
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
    const start: CallStart = { request, userId, requestId, key, cacheKey: thread, recover: c.req.header('X-Powermove-Stream') === 'resume-v1' };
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
