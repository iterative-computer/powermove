/* One Aero image request, owned by a Durable Object of its own named by its ledger key (`image:<user>:<request
   id>`), so the call outlives the client and the Worker that took it. The object checks the request, holds its
   cost, calls the provider once, keeps the answer (the image, or the error) for IMAGE_TIMING.keepMs, and settles.

   A repeat of the request (the same id and the same body, byte for byte) is the same call, never run or billed
   again: while the call runs, a repeat waits up to IMAGE_TIMING.repeatWaitMs for it, then answers 409
   duplicate_request with a retry time; once it has finished, a repeat gets its answer. The same id with another body,
   or after its answer expired, is a 400. A refusal before anything is held (an invalid request, no credits) is not
   kept: a repeat is judged afresh.

   What the object learns is in its storage the moment it learns it: the claim and the alarm before the hold, the
   call before it is sent, the answer and its settlement before the spend is written. If the object dies mid-call,
   its alarm (or a repeat) finishes the job: a call that was sent is billed as the meter says (the whole hold when
   its outcome is unknown) and answered as interrupted; one that wasn't is billed nothing. Pending provider I/O keeps
   the object alive (wrangler.jsonc: durable_object_io_tasks_prevent_eviction). */
import type { Data } from '../db/client';
import { dataFor } from '../db/client';
import { spendable } from '../billing/ledger';
import { AERO_BODY_BYTES, readBytesLimited } from '../body';
import { productionProblems } from '../production';
import { emitter } from '../telemetry';
import { V2Error } from '../v2-error';
import type { ImageProvider } from './catalogue';
import type { CallState } from './call';
import { type CallResult, type ImageJob, errorBody, imageJob, imageRefusal, providerErrors, providerRequest, readAnswer, usageBound } from './imagegen';
import { type ImageHold, type ImageSettlement, NO_USAGE, heldFor, reserveImage, settleImage } from './image-meter';
import { ALARM_AFTER_MS, retryDelay } from './meter';
import { type ImagePrice, imageCost, imagePriceOf, pricingOf } from './pricing';
import { type Endpoint, imageEndpoint } from './providers';

/** The call's deadline (from dispatch), how long a repeat waits on a running call, how long an answer is kept, and
    the retry time a repeat that waited in vain is given. Mutable for tests only. */
export const IMAGE_TIMING = { deadlineMs: 300_000, repeatWaitMs: 50_000, keepMs: 15 * 60_000, retryAfterSeconds: 2 };
/** A kept image's base64 is stored in parts of this many characters. */
const PART_CHARS = 1 << 20;
const EMPTY = new Uint8Array(0);
/** Across all image objects in the isolate, before holds or duplicate detection. A near-cap request fits
    with room for its hash, decoding and parsing, but two near-cap buffers cannot overlap. */
const BUFFERED_IMAGE_BYTES = 36 * 1024 * 1024;
const IMAGE_BODY_READERS = 8;
let imageBytes = 0, imageReaders = 0;

interface BufferedRequest {
  bytes: Uint8Array<ArrayBuffer>;
  release(): void;
}

/** The request that owns this object's id: who it is for, and its body's hash (a repeat must match it). */
interface Claim { hash: string; userId: string; requestId: string; key: string; model: string }
/** The call once its hold committed, recorded before it is sent. */
interface Call { holdNano: number; unit: number; dispatchedAt: number; provider: ImageProvider }
/** An answer kept for repeats until `expiresAt`: a 200's image data is in `parts` entries `part:<n>`. */
interface Kept { hash: string; status: number; body: any; retryAfter?: number; parts: number; expiresAt: number }
/** What the object answers with; `expiresAt` when it is kept for repeats. */
interface Answer { status: number; body: any; retryAfter?: number; expiresAt?: number }

const tooLarge = () => new V2Error(413, 'invalid_request', undefined, 'This request is too large. Send smaller reference images (32 MB in all at most).', { cause: 'too_large' });
const busyReading = () => new V2Error(429, 'rate_limited', IMAGE_TIMING.retryAfterSeconds, 'Too many image requests. Try again in a moment.', { cause: 'too_many_requests' });
const reused = () => new V2Error(400, 'invalid_request', undefined, 'This request id was already used for a different image request. Send it again with a new id.', { cause: 'request_reused' });
const expired = () => new V2Error(400, 'invalid_request', undefined, 'This request id has expired. Send the request again with a new id.', { cause: 'request_expired' });
const notStarted = () => new V2Error(503, 'unavailable', undefined, 'The image couldn’t start. Try again.', { cause: 'not_started' });
const refusal = (error: V2Error): Answer => ({ status: error.status, body: errorBody(error), ...(error.retryAfter !== undefined && { retryAfter: error.retryAfter }) });
const respond = (answer: Answer) => Response.json(answer.body, {
  status: answer.status, headers: { 'Cache-Control': 'private, no-store', ...(answer.retryAfter !== undefined && { 'Retry-After': String(answer.retryAfter) }) },
});
/** The response for an answer still coming; an image error it throws is answered as such. */
async function reply(answer: Promise<Answer>): Promise<Response> {
  try { return respond(await answer); } catch (error) {
    if (error instanceof V2Error) return imageRefusal(error);
    throw error;
  }
}

async function sha256(bytes: Uint8Array<ArrayBuffer>): Promise<string> {
  return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), byte => byte.toString(16).padStart(2, '0')).join('');
}

/** `promise`'s value if it settles within `ms`, else undefined. */
async function within<T>(promise: Promise<T>, ms: number): Promise<T | undefined> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try { return await Promise.race([promise, new Promise<undefined>(resolve => { timer = setTimeout(resolve, ms, undefined); })]); } finally { clearTimeout(timer); }
}

/** What a call's outcome bills (image-meter.ts), and what its usage cost at the price before the hold capped it. */
function settlementOf(result: CallResult, holdNano: number, price: ImagePrice): ImageSettlement & { cost: number } {
  if (result.kind === 'failed' || (result.kind === 'image' && !result.usage)) return { source: 'hold', usage: NO_USAGE, nanoUsd: holdNano, estimated: true, cost: holdNano };
  if (!result.usage) return { source: 'none', usage: NO_USAGE, nanoUsd: 0, estimated: false, cost: 0 };
  const cost = imageCost(price, result.usage);
  return { source: 'reported', usage: result.usage, nanoUsd: Math.min(cost, holdNano), estimated: false, cost };
}

export class AeroImage {
  /** The answer this object is giving: a call it runs, or one it finished, for the request with `hash`. */
  private current: { hash: string; answer: Promise<Answer>; done?: Answer } | null = null;
  /** A call is running in this instance (the alarm leaves it to its own deadline). */
  private running = false;
  /** A dead instance's call being finished (by a repeat or the alarm, once). */
  private finishing: Promise<Answer | null> | null = null;

  constructor(private readonly ctx: CallState, private readonly env: CloudflareBindings, private readonly data: (env: CloudflareBindings) => Data = dataFor) {}

  async fetch(request: Request): Promise<Response> {
    if (productionProblems(this.env).length) return imageRefusal(new V2Error(503, 'misconfigured'));
    const userId = request.headers.get('X-Powermove-User'), requestId = request.headers.get('X-Powermove-Request-Id'), key = request.headers.get('X-Powermove-Key');
    if (!userId || !requestId || !key) throw new Error('aero image: the Worker sends who the request is for');
    if (imageReaders >= IMAGE_BODY_READERS) {
      void request.body?.cancel().catch(() => {});
      return imageRefusal(busyReading());
    }
    imageReaders++;
    let reserved: number | null = 0;
    const body: BufferedRequest = {
      bytes: EMPTY,
      release() {
        if (reserved === null) return;
        imageBytes -= reserved;
        imageReaders--;
        reserved = null;
        body.bytes = EMPTY;
      },
    };
    try {
      body.bytes = await readBytesLimited(request, AERO_BODY_BYTES, tooLarge, capacity => {
        const total = imageBytes - reserved! + capacity;
        if (total > BUFFERED_IMAGE_BYTES) throw busyReading();
        imageBytes = total;
        reserved = capacity;
      });
      const hash = await sha256(body.bytes);
      let current = this.current;
      if (current?.done?.expiresAt !== undefined && Date.now() >= current.done.expiresAt) current = this.current = null;
      if (current) {
        body.release();
        if (current.hash !== hash) return respond(refusal(reused()));
        return await reply(within(current.answer, IMAGE_TIMING.repeatWaitMs).then(answer =>
          answer ?? refusal(new V2Error(409, 'duplicate_request', IMAGE_TIMING.retryAfterSeconds, 'This image is still being made. Ask again in a moment.'))));
      }
      const entry: NonNullable<AeroImage['current']> = { hash, answer: this.answer(body, { hash, userId, requestId, key, model: '' }) };
      this.current = entry;
      entry.answer.then((answer) => {
        if (answer.expiresAt !== undefined) entry.done = answer;
        else if (this.current === entry) this.current = null;
      }, () => { if (this.current === entry) this.current = null; });
      return await reply(entry.answer);
    } catch (error) {
      if (error instanceof V2Error) return imageRefusal(error);
      throw error;
    } finally {
      body.release();
    }
  }

  /** The answer to a request this instance has none for in hand: one it kept, the end of a call whose instance
      died, or a new call. */
  private async answer(body: BufferedRequest, claim: Claim): Promise<Answer> {
    const storage = this.ctx.storage;
    const kept = await storage.get<Kept>('answer');
    if (kept) {
      body.release();
      if (kept.hash !== claim.hash) return refusal(reused());
      return Date.now() < kept.expiresAt ? await this.load(kept) : refusal(expired());
    }
    const owner = await storage.get<Claim>('claim');
    if (owner) {
      if (owner.hash !== claim.hash) return refusal(reused());
      const finished = await this.finish(owner);
      if (finished) return finished;
    }
    let job: ImageJob;
    try {
      let raw: unknown = null;
      try {
        const text = new TextDecoder().decode(body.bytes);
        body.release();
        raw = JSON.parse(text);
      } catch { raw = null; }
      body.release();
      job = imageJob(raw);
    } catch (error) {
      if (error instanceof V2Error) return refusal(error);
      throw error;
    }
    const pricing = pricingOf(this.env);
    const price = imagePriceOf(pricing, job.model);
    const endpoint = imageEndpoint(this.env, job.model.provider);
    if (!price || !endpoint) {
      console.warn('aero image model unavailable', job.model.id, endpoint ? 'not_priced' : 'not_configured');
      return refusal(new V2Error(503, 'unavailable', undefined, `${job.model.name} isn’t available right now. Choose another image model.`, { cause: endpoint ? 'not_priced' : 'not_configured' }));
    }
    return await this.run(job, { ...claim, model: job.model.id }, price, endpoint, pricing.creditNanoUsd, pricing.version);
  }

  private async run(job: ImageJob, claim: Claim, price: ImagePrice, endpoint: Endpoint, unit: number, priceVersion: string): Promise<Answer> {
    const storage = this.ctx.storage;
    const holdNano = imageCost(price, usageBound(job));
    const globalDailyUsd = Number(this.env.AERO_GLOBAL_DAILY_USD ?? 50);
    const data = this.data(this.env);
    this.running = true;
    try {
      // The claim and the alarm come first: whatever happens once the hold commits, the alarm finds it.
      await storage.put({ claim });
      await storage.setAlarm(Date.now() + ALARM_AFTER_MS);
      let hold: ImageHold;
      try {
        hold = await reserveImage(data, {
          userId: claim.userId, key: claim.key, model: job.model, holdNano, unit, priceVersion,
          globalDailyNano: Math.round((Number.isFinite(globalDailyUsd) && globalDailyUsd >= 0 ? globalDailyUsd : 50) * 1e9),
        });
      } catch (error) {
        if (!(error instanceof V2Error)) throw error;
        // Refused: nothing is held, and the id is free again.
        await storage.deleteAll();
        await storage.deleteAlarm();
        return refusal(error);
      }
      const call: Call = { holdNano, unit, dispatchedAt: Date.now(), provider: job.model.provider };
      await storage.put({ call });
      const result = await this.dispatch(job, endpoint, claim.userId);
      const settlement = settlementOf(result, holdNano, price);
      if (settlement.cost > holdNano) {
        console.error('aero image spend over its hold: charged the hold', claim.key, settlement.cost, holdNano);
        this.emit('aero_image_over_hold', claim.userId, { model: job.model.id, cost_usd: settlement.cost / 1e9, hold_usd: holdNano / 1e9 });
      }
      let answer: Answer;
      if (result.kind === 'image') {
        const { data: image, mime, width, height } = result.image;
        answer = {
          status: 200,
          body: {
            id: claim.requestId, model: job.model.id, images: [{ data: image, mime, width, height }], revisedPrompt: result.revisedPrompt ?? job.prompt,
            credits: { charged: settlement.nanoUsd / unit, remaining: await this.remaining(data, claim.userId, hold, settlement.nanoUsd) },
          },
        };
      } else {
        console.error('aero image failed', claim.requestId, job.model.id, result.error.code, result.error.detail?.cause ?? '', result.error.detail?.status ?? 0, result.error.detail?.providerCode ?? '');
        answer = refusal(result.error);
      }
      // Kept before the spend is written: an object that dies in between still answers repeats, and its alarm writes
      // the same spend.
      answer.expiresAt = Date.now() + IMAGE_TIMING.keepMs;
      await this.keep(claim.hash, answer, settlement);
      await this.settle(data, claim, job.model.id, call, settlement);
      return answer;
    } finally {
      this.running = false;
      await data.end().catch(() => {});
    }
  }

  /** Sends the call once, under its deadline. Never throws: a failure is an outcome. */
  private async dispatch(job: ImageJob, endpoint: Endpoint, userId: string): Promise<CallResult> {
    const safetyId = (await sha256(new TextEncoder().encode(`powermove:${userId}`))).slice(0, 32);
    let { url, body } = providerRequest(job, endpoint, safetyId) as { url: string; body: string | null };
    // The reference images are in the provider request now: the job's copies go.
    for (const reference of job.references) reference.data = '';
    const abort = new AbortController();
    const deadline = setTimeout(() => abort.abort(), IMAGE_TIMING.deadlineMs);
    try {
      const sending = fetch(url, { method: 'POST', headers: endpoint.headers, body, signal: abort.signal });
      body = null;
      return await readAnswer(job.model.provider, await sending);
    } catch {
      return { kind: 'failed', error: abort.signal.aborted ? providerErrors.timeout({ provider: job.model.provider }) : providerErrors.unreachable(job.model.provider) };
    } finally {
      clearTimeout(deadline);
    }
  }

  /** The whole credits the account has left once this call's spend replaces its hold (best effort: null when the
      balance can't be read). */
  private async remaining(data: Data, userId: string, hold: ImageHold, spendNano: number): Promise<number | null> {
    try {
      const now = await spendable(data.db, userId, hold.unit);
      return Math.max(0, Math.floor((now.remainingNano + hold.holdNano - spendNano) / hold.unit));
    } catch { return null; }
  }

  /** Keeps an answer, and the settlement that bills it, for repeats. */
  private async keep(hash: string, answer: Answer, settlement: ImageSettlement): Promise<void> {
    const storage = this.ctx.storage;
    const image: string | undefined = answer.status === 200 ? answer.body.images[0].data : undefined;
    const parts = image === undefined ? 0 : Math.ceil(image.length / PART_CHARS);
    for (let first = 0; first < parts; first += 8) {
      const entries: Record<string, string> = {};
      for (let n = first; n < Math.min(parts, first + 8); n++) entries[`part:${n}`] = image!.slice(n * PART_CHARS, (n + 1) * PART_CHARS);
      await storage.put(entries);
    }
    const body = image === undefined ? answer.body : { ...answer.body, images: [{ ...answer.body.images[0], data: '' }] };
    const kept: Kept = { hash, status: answer.status, body, parts, expiresAt: answer.expiresAt!, ...(answer.retryAfter !== undefined && { retryAfter: answer.retryAfter }) };
    await storage.put({ settlement: { source: settlement.source, usage: settlement.usage, nanoUsd: settlement.nanoUsd, estimated: settlement.estimated }, answer: kept });
  }

  /** A kept answer, its image put back together. */
  private async load(kept: Kept): Promise<Answer> {
    let body = kept.body;
    if (kept.parts > 0) {
      let image = '';
      for (let n = 0; n < kept.parts; n++) image += (await this.ctx.storage.get<string>(`part:${n}`)) ?? '';
      body = { ...body, images: [{ ...body.images[0], data: image }] };
    }
    return { status: kept.status, body, expiresAt: kept.expiresAt, ...(kept.retryAfter !== undefined && { retryAfter: kept.retryAfter }) };
  }

  /** Writes the spend (once) and reports it; the alarm then deletes the answer when it expires. A write that fails is
      left to the alarm, which retries until it lands. */
  private async settle(data: Data, claim: Claim, model: string, call: Call, settlement: ImageSettlement): Promise<void> {
    const storage = this.ctx.storage;
    try {
      const wrote = await settleImage(data, { key: claim.key, userId: claim.userId, holdNano: call.holdNano, unit: call.unit }, settlement);
      if (wrote) {
        const u = settlement.usage;
        this.emit('aero_image_settled', claim.userId, {
          model, provider: call.provider, usage_source: settlement.source, estimated: settlement.estimated,
          text_input_tokens: u.textInput, image_input_tokens: u.imageInput, text_output_tokens: u.textOutput, image_output_tokens: u.imageOutput,
          cost_usd: settlement.nanoUsd / 1e9, credits: settlement.nanoUsd / call.unit, duration_ms: Date.now() - call.dispatchedAt,
        });
      }
      await storage.put({ settled: true });
      await storage.setAlarm(Date.now() + IMAGE_TIMING.keepMs);
    } catch (error) {
      console.error('aero image settle deferred', claim.key, (error as Error)?.name ?? 'unknown');
      await storage.setAlarm(Date.now() + retryDelay(0)).catch(() => {});
    }
  }

  /** Finishes a call whose instance died, once: bills it from storage and answers it (its kept answer, or
      interrupted). Null when it never held anything: the id is free, and the request runs as new. Throws when the
      spend can't be written yet. */
  private finish(claim: Claim): Promise<Answer | null> {
    this.finishing ??= (async () => {
      const storage = this.ctx.storage;
      const data = this.data(this.env);
      try {
        const call = await storage.get<Call>('call');
        if (!await storage.get<boolean>('settled')) {
          if (call) {
            // Sent: as its outcome said, or the whole hold when the object died before it knew.
            const settlement = await storage.get<ImageSettlement>('settlement') ?? { source: 'hold', usage: NO_USAGE, nanoUsd: call.holdNano, estimated: true };
            await settleImage(data, { key: claim.key, userId: claim.userId, holdNano: call.holdNano, unit: call.unit }, settlement);
          } else {
            // The call is recorded before it is sent: without one, nothing was sent. A hold that committed costs nothing.
            const held = await heldFor(data, claim.key);
            if (held === null) {
              await storage.deleteAll();
              await storage.deleteAlarm();
              return null;
            }
            await settleImage(data, { key: claim.key, userId: claim.userId, holdNano: held, unit: pricingOf(this.env).creditNanoUsd }, { source: 'none', usage: NO_USAGE, nanoUsd: 0, estimated: false });
          }
          await storage.put({ settled: true });
        }
        const kept = await storage.get<Kept>('answer');
        if (kept) return await this.load(kept);
        console.error('aero image interrupted', claim.key, call ? 'sent' : 'not sent');
        const answer: Answer = { ...refusal(call ? providerErrors.interrupted() : notStarted()), expiresAt: Date.now() + IMAGE_TIMING.keepMs };
        await this.keep(claim.hash, answer, { source: 'none', usage: NO_USAGE, nanoUsd: 0, estimated: false });
        await storage.setAlarm(answer.expiresAt!);
        return answer;
      } finally {
        await data.end().catch(() => {});
      }
    })().finally(() => { this.finishing = null; });
    return this.finishing;
  }

  /** The call's check-in. While this instance runs the call, wait (its deadline stops it). Otherwise finish a call
      whose instance died, and delete the answer once it expires; a spend that can't be written yet is retried with
      backoff. */
  async alarm(): Promise<void> {
    const storage = this.ctx.storage;
    if (this.running) { await storage.setAlarm(Date.now() + ALARM_AFTER_MS); return; }
    const claim = await storage.get<Claim>('claim');
    if (!claim) return;
    try {
      if (!await storage.get<boolean>('settled') && !await this.finish(claim)) return;
      const kept = await storage.get<Kept>('answer');
      if (kept && Date.now() < kept.expiresAt) { await storage.setAlarm(kept.expiresAt); return; }
      await storage.deleteAll();
      await storage.deleteAlarm();
      this.current = null;
    } catch (error) {
      console.error('aero image settle retry', (error as Error)?.name ?? 'unknown');
      const attempts = (await storage.get<number>('attempts')) ?? 0;
      await storage.put({ attempts: attempts + 1 });
      await storage.setAlarm(Date.now() + retryDelay(attempts));
    }
  }

  private emit(event: string, userId: string, properties: Record<string, unknown>) {
    emitter(this.env, (promise) => this.ctx.waitUntil?.(promise))(event, userId, properties);
  }
}
