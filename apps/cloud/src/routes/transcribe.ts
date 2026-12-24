/* POST /v2/transcribe: Powermove Cloud transcription (ElevenLabs Scribe v3 behind the Worker's own key), on the
   credits of the caller's workspace, the same pool as Aero's inference.

   The body is the audio as FLAC (mono, 16 kHz; never video), `Content-Type: audio/flac` with its Content-Length.
   Optional headers: `X-Powermove-Request-Id` (8–128 of `A-Za-z0-9._:-`; the ledger's request id, a repeat is
   `409 duplicate_request` and never runs or bills twice) and `X-Powermove-Language` (a tag for the provider;
   detected otherwise) and `X-Powermove-Workspace` (whose credits; the caller's own otherwise). The answer is Scribe's own JSON shape (language_code, words with start, end, type,
   speaker_id, logprob) plus `billing: {seconds, credits}`.

   Codes: 401 unauthorized; 400 invalid_request (reason: content_type, length, audio_format, request_id, language);
   413 too_large; 402 plan_required | payment_failed | credits_exhausted | extra_usage_paused; 403 account_review;
   409 duplicate_request; 429 rate_limited | too_many_calls; 502 upstream_error; 503 transcription_unavailable |
   capacity_exhausted | misconfigured. A file that carries more audio than its STREAMINFO declares, or much audio in
   another form than it declares, is an `audio_format` refusal: it is measured as it streams, and the provider never
   gets the whole of it. */
import { Hono } from 'hono';
import type { Env } from '../env';
import { clientIp, consume } from '../abuse';
import { pricingOf } from '../aero/pricing';
import { definitiveRefusal } from '../aero/meter';
import { V2Error } from '../v2-error';
import { REQUEST_ID } from '../body';
import { FrameCounter, STREAMINFO_BYTES, foreignSamples, slackSamples, streamInfo } from '../transcribe/flac';
import { type Hold, reserve, settle, billedSeconds, costNano } from '../transcribe/meter';
import { LANGUAGE, scribeEndpoint, sendToScribe, transcriptOf } from '../transcribe/scribe';
import { emitter } from '../telemetry';
import { requestWorkspace } from '../access';

/** The largest upload: under the Workers request body limit (100 MB). About an hour and a half of 16 kHz mono FLAC
    speech; the app sends longer audio in parts. */
export const MAX_UPLOAD_BYTES = 95 * 1024 * 1024;
/** The longest audio one request may carry. */
export const MAX_SECONDS = 3 * 3600;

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

export const transcribe = new Hono<Env>()
  .post('/', async (c) => {
    const session = c.var.session;
    if (!session) throw new V2Error(401, 'unauthorized');
    const userId = session.userId;
    const edge = await c.env.RL_AERO?.limit({ key: clientIp(c) });
    if (edge && !edge.success) throw new V2Error(429, 'rate_limited', 60);
    const rate = await consume(c.var.data.db, 'transcribe_user', userId);
    if (!rate.ok) throw new V2Error(429, 'rate_limited', rate.retryAfterSeconds);
    const { workspaceId } = await requestWorkspace(c);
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
    // The audio is measured by its frames as it passes; the most it may measure is what the hold covers.
    const counter = new FrameCounter(info);
    counter.push(head.subarray(STREAMINFO_BYTES));
    const most = info.totalSamples + slackSamples(length);
    const mostForeign = foreignSamples(info.totalSamples, length);
    const overlong = () => counter.samples > most || counter.foreign > mostForeign;
    const requestId = clientId ?? c.var.requestId;
    const globalDailyUsd = Number(c.env.AERO_GLOBAL_DAILY_USD ?? 50);
    let hold: Hold;
    try {
      hold = await reserve(c.var.data, {
        workspaceId, userId, key: `transcribe:${userId}:${requestId}`, seconds: most / info.sampleRate, unit: pricing.creditNanoUsd,
        globalDailyNano: Math.round((Number.isFinite(globalDailyUsd) && globalDailyUsd >= 0 ? globalDailyUsd : 50) * 1e9),
        priceVersion: 'scribe-0.20-per-hour',
      });
    } catch (error) { await reader.cancel().catch(() => {}); throw error; }
    const emit = emitter(c.env, (promise) => { try { c.executionCtx.waitUntil(promise); } catch { /* no execution context in tests */ } });
    // From here the hold is taken: every way out settles it (or leaves it to the sweep, which bills it in full).
    // What is paid for is the longest the audio is known to be (declared, measured, heard), within the hold; all of
    // the hold for an upload stopped for carrying more.
    const settleWith = async (outcome: 'transcribed' | 'refused' | 'uncertain', lastWord = 0) => {
      // Frames in another form are its audio when the stream's own don't make up its length, or there are too many;
      // otherwise they are what near-silence reads as (transcribe/flac.ts), and nobody pays for them.
      const all = counter.samples < info.totalSamples || overlong();
      const measured = (counter.samples + (all ? counter.foreign : 0)) / info.sampleRate;
      const billed = overlong() ? hold.seconds : Math.min(Math.max(seconds, measured, lastWord), hold.seconds);
      const data = c.var.openData();
      try { await settle(data, hold, outcome, billed); } catch (error) {
        console.error('transcribe settle deferred to the sweep', hold.key, (error as Error)?.name);
      } finally { await data.end().catch(() => {}); }
      if (outcome !== 'refused') emit('transcription_settled', userId, { seconds: billedSeconds(billed), cost_usd: costNano(billed) / 1e9, credits: costNano(billed) / pricing.creditNanoUsd, estimated: outcome === 'uncertain' });
      if (overlong() || lastWord > hold.seconds) {
        console.error('transcribe audio longer than its hold', requestId, seconds, measured, lastWord);
        emit('transcription_length_mismatch', userId, { declared_seconds: seconds, framed_seconds: measured, last_word: lastWord });
      }
      return billed;
    };
    let response: Response | null = null;
    try {
      response = await sendToScribe(c.env, {
        head, rest: reader, length, language: language === 'auto' ? null : language,
        accept: (chunk) => { if (chunk) counter.push(chunk); else counter.end(); return !overlong(); },
      }, c.req.raw.signal);
    } catch (error) {
      if (!overlong()) console.error('transcribe upstream unreachable', requestId, (error as Error)?.name);
    }
    // No answer, or more audio than declared (the upload was stopped; an answer that came anyway is not passed on).
    if (!response || overlong()) {
      await response?.body?.cancel().catch(() => {});
      await settleWith('uncertain');
      if (!overlong()) throw new V2Error(502, 'upstream_error');
      await reader.cancel().catch(() => {});
      throw invalid('audio_format');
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
    const lastWord = transcript.words.reduce((end, w) => Math.max(end, typeof w.end === 'number' ? w.end : 0), 0);
    const billed = await settleWith('transcribed', lastWord);
    c.header('X-Powermove-Request-Id', requestId);
    return c.json({ ...transcript, billing: { seconds: billedSeconds(billed), credits: costNano(billed) / pricing.creditNanoUsd } });
  });
