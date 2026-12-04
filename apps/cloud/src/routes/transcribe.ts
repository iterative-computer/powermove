/* POST /v2/transcribe: Powermove Cloud transcription (ElevenLabs Scribe v3 behind the Worker's own key), on the
   account's credits, the same pool as Aero's inference.

   The body is the audio as FLAC (mono, 16 kHz; never video), `Content-Type: audio/flac` with its Content-Length.
   Optional headers: `X-Powermove-Request-Id` (8–128 of `A-Za-z0-9._:-`; the ledger's request id, a repeat is
   `409 duplicate_request` and never runs or bills twice) and `X-Powermove-Language` (a tag for the provider;
   detected otherwise). The answer is Scribe's own JSON shape (language_code, words with start, end, type,
   speaker_id, logprob) plus `billing: {seconds, credits}`.

   Codes: 401 unauthorized; 400 invalid_request (reason: content_type, length, audio_format, request_id, language);
   413 too_large; 402 plan_required | payment_failed | credits_exhausted | extra_usage_paused; 403 account_review;
   409 duplicate_request; 429 rate_limited | too_many_calls; 502 upstream_error; 503 transcription_unavailable |
   capacity_exhausted | misconfigured. */
import { Hono } from 'hono';
import type { Env } from '../env';
import { clientIp, consume } from '../abuse';
import { pricingOf } from '../aero/pricing';
import { definitiveRefusal } from '../aero/meter';
import { V2Error } from '../v2-error';
import { STREAMINFO_BYTES, framesEnd, streamInfo } from '../transcribe/flac';
import { type Hold, reserve, settle, billedSeconds } from '../transcribe/meter';
import { LANGUAGE, scribeEndpoint, sendToScribe, transcriptOf } from '../transcribe/scribe';
import { emitter } from '../telemetry';

const REQUEST_ID = /^[A-Za-z0-9._:-]{8,128}$/;
/** The largest upload: under the Workers request body limit (100 MB). About an hour and a half of 16 kHz mono FLAC
    speech; the app sends longer audio in parts. */
export const MAX_UPLOAD_BYTES = 95 * 1024 * 1024;
/** The longest audio one request may carry. */
export const MAX_SECONDS = 3 * 3600;
/** The bytes kept from the end of the upload to read its last frame headers. */
const TAIL_BYTES = 64 * 1024;

const invalid = (reason: string) => new V2Error(400, 'invalid_request', undefined, reason);

/** Reads from `reader` until at least `count` bytes have come (or the body ends). */
async function readHead(reader: ReadableStreamDefaultReader<Uint8Array>, count: number): Promise<Uint8Array> {
  const chunks: Uint8Array[] = [];
  let size = 0;
  while (size < count) {
    const { value, done } = await reader.read();
    if (done) break;
    chunks.push(value);
    size += value.byteLength;
  }
  const head = new Uint8Array(size);
  let at = 0;
  for (const chunk of chunks) { head.set(chunk, at); at += chunk.byteLength; }
  return head;
}

/** The last `TAIL_BYTES` of what passed through. */
class Tail {
  private buffer = new Uint8Array(0);
  push(chunk: Uint8Array) {
    const joined = new Uint8Array(Math.min(TAIL_BYTES, this.buffer.length + chunk.length));
    const fromChunk = Math.min(chunk.length, joined.length);
    const fromBuffer = joined.length - fromChunk;
    joined.set(this.buffer.subarray(this.buffer.length - fromBuffer), 0);
    joined.set(chunk.subarray(chunk.length - fromChunk), fromBuffer);
    this.buffer = joined;
  }
  get bytes() { return this.buffer; }
}

export const transcribe = new Hono<Env>()
  .post('/', async (c) => {
    const session = c.var.session;
    if (!session) throw new V2Error(401, 'unauthorized');
    const userId = session.userId;
    const edge = await c.env.RL_AERO?.limit({ key: clientIp(c) });
    if (edge && !edge.success) throw new V2Error(429, 'rate_limited', 60);
    const rate = await consume(c.var.data.db, 'transcribe_user', userId);
    if (!rate.ok) throw new V2Error(429, 'rate_limited', rate.retryAfterSeconds);
    const pricing = pricingOf(c.env);
    scribeEndpoint(c.env);
    const type = (c.req.header('content-type') ?? '').split(';')[0]!.trim().toLowerCase();
    if (type !== 'audio/flac' && type !== 'audio/x-flac') throw invalid('content_type');
    const declared = c.req.header('content-length');
    if (declared === undefined || !/^\d+$/.test(declared)) throw invalid('length');
    const length = Number(declared);
    if (length > MAX_UPLOAD_BYTES) throw new V2Error(413, 'too_large');
    if (length < STREAMINFO_BYTES) throw invalid('audio_format');
    const clientId = c.req.header('X-Powermove-Request-Id');
    if (clientId !== undefined && !REQUEST_ID.test(clientId)) throw invalid('request_id');
    const language = c.req.header('X-Powermove-Language')?.trim() || null;
    if (language !== null && language !== 'auto' && !LANGUAGE.test(language)) throw invalid('language');
    const body = c.req.raw.body;
    if (!body) throw invalid('audio_format');
    const reader = body.getReader();
    const head = await readHead(reader, STREAMINFO_BYTES);
    const info = streamInfo(head);
    // Speech as the app sends it: mono 16 kHz FLAC with its length in STREAMINFO. Nothing else is forwarded.
    if (!info || info.channels !== 1 || info.sampleRate !== 16_000 || info.totalSamples === 0) {
      await reader.cancel().catch(() => {});
      throw invalid('audio_format');
    }
    const seconds = info.totalSamples / info.sampleRate;
    if (seconds > MAX_SECONDS) { await reader.cancel().catch(() => {}); throw new V2Error(413, 'too_large'); }
    const requestId = clientId ?? c.var.requestId;
    const globalDailyUsd = Number(c.env.AERO_GLOBAL_DAILY_USD ?? 50);
    let hold: Hold;
    try {
      hold = await reserve(c.var.data, {
        userId, key: `transcribe:${userId}:${requestId}`, seconds, unit: pricing.creditNanoUsd,
        globalDailyNano: Math.round((Number.isFinite(globalDailyUsd) && globalDailyUsd >= 0 ? globalDailyUsd : 50) * 1e9),
        priceVersion: 'scribe-0.20-per-hour',
      });
    } catch (error) { await reader.cancel().catch(() => {}); throw error; }
    const emit = emitter(c.env, (promise) => { try { c.executionCtx.waitUntil(promise); } catch { /* no execution context in tests */ } });
    // From here the hold is taken: every way out settles it (or leaves it to the sweep, which bills it in full).
    const settleWith = async (outcome: 'transcribed' | 'refused' | 'uncertain') => {
      const data = c.var.openData();
      try { await settle(data, hold, outcome); } catch (error) {
        console.error('transcribe settle deferred to the sweep', hold.key, (error as Error)?.name);
      } finally { await data.end().catch(() => {}); }
      if (outcome !== 'refused') emit('transcription_settled', userId, { seconds: billedSeconds(seconds), cost_usd: hold.holdNano / 1e9, credits: hold.holdNano / pricing.creditNanoUsd, estimated: outcome === 'uncertain' });
    };
    const tail = new Tail();
    let response: Response;
    try {
      response = await sendToScribe(c.env, { head, rest: reader, length, language: language === 'auto' ? null : language, observe: chunk => tail.push(chunk) }, c.req.raw.signal);
    } catch (error) {
      console.error('transcribe upstream unreachable', requestId, (error as Error)?.name);
      await settleWith('uncertain');
      throw new V2Error(502, 'upstream_error');
    }
    if (!response.ok) {
      const refused = definitiveRefusal(response.status);
      console.error('transcribe upstream refused', requestId, response.status);
      await response.body?.cancel().catch(() => {});
      await settleWith(refused ? 'refused' : 'uncertain');
      // Our key or our quota, never the person's request: the service is unavailable.
      if (response.status === 401 || response.status === 403 || response.status === 429) throw new V2Error(503, 'transcription_unavailable');
      if (refused) throw invalid('audio_format');
      throw new V2Error(502, 'upstream_error');
    }
    let transcript: ReturnType<typeof transcriptOf> = null;
    try { transcript = transcriptOf(await response.json()); } catch { transcript = null; }
    if (!transcript) {
      await settleWith('uncertain');
      throw new V2Error(502, 'upstream_error');
    }
    // The audio's real end, by its last frames and its last word: a STREAMINFO that understates it is logged (the
    // hold, already the most this request may cost, is what it pays).
    const framed = framesEnd(tail.bytes, info);
    const lastWord = transcript.words.reduce((end, w) => Math.max(end, typeof w.end === 'number' ? w.end : 0), 0);
    if ((framed !== null && framed > info.totalSamples + info.maxBlock) || lastWord > seconds + 2) {
      console.error('transcribe audio longer than its STREAMINFO', requestId, info.totalSamples, framed, lastWord);
      emit('transcription_length_mismatch', userId, { declared_seconds: seconds, framed_seconds: framed === null ? null : framed / info.sampleRate, last_word: lastWord });
    }
    await settleWith('transcribed');
    c.header('X-Powermove-Request-Id', requestId);
    return c.json({ ...transcript, billing: { seconds: billedSeconds(seconds), credits: hold.holdNano / pricing.creditNanoUsd } });
  });
