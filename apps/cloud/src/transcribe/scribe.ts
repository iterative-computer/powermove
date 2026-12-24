/* ElevenLabs Scribe v3 (`POST /v1/speech-to-text`) with the Worker's own key. The upload streams through: the
   multipart request is the fields, then the client's FLAC as it arrives, then the closing boundary, so the Worker
   never holds a whole file in memory. */
import { isLoopback } from '../loopback';
import { V2Error } from '../v2-error';

export const SCRIBE_MODEL = 'scribe_v3';

/** Where the calls go and the key they carry; 503 `transcription_unavailable` without a key. A development base URL
    (the simulator) must be a loopback host, so the key never leaves for anywhere else. */
export function scribeEndpoint(env: CloudflareBindings): { url: string; key: string } {
  const key = env.ELEVENLABS_API_KEY;
  if (!key) throw new V2Error(503, 'transcription_unavailable');
  const raw = env.ELEVENLABS_BASE_URL;
  if (raw) {
    if (!isLoopback(new URL(raw))) throw new V2Error(503, 'transcription_unavailable');
    return { url: `${raw.replace(/\/$/, '')}/v1/speech-to-text`, key };
  }
  return { url: 'https://api.elevenlabs.io/v1/speech-to-text', key };
}

/** A tag ElevenLabs takes as `language_code` (ISO 639-1/3, maybe with a region). */
export const LANGUAGE = /^[a-z]{2,3}(-[A-Za-z0-9]{2,8})?$/;

export interface Upload {
  /** The bytes already read (STREAMINFO and maybe more). */
  head: Uint8Array;
  /** The rest of the client's body. */
  rest: ReadableStreamDefaultReader<Uint8Array>;
  /** The client's whole body length (head + rest). */
  length: number;
  language: string | null;
  /** Asked about each chunk of `rest` before it goes on, and with null once the body has ended, before the request
      is closed. False stops the upload there: the provider never gets a whole request. */
  accept(chunk: Uint8Array | null): boolean;
}

const encoder = new TextEncoder();

/** The multipart request's fields before the file, and the end after it. */
function parts(boundary: string, language: string | null): { before: Uint8Array; after: Uint8Array } {
  const fields: Array<[string, string]> = [
    ['model_id', SCRIBE_MODEL],
    ['timestamps_granularity', 'word'],
    ['tag_audio_events', 'true'],
    ['diarize', 'true'],
    ...(language ? [['language_code', language] as [string, string]] : []),
  ];
  let text = '';
  for (const [name, value] of fields) text += `--${boundary}\r\nContent-Disposition: form-data; name="${name}"\r\n\r\n${value}\r\n`;
  text += `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="audio.flac"\r\nContent-Type: audio/flac\r\n\r\n`;
  return { before: encoder.encode(text), after: encoder.encode(`\r\n--${boundary}--\r\n`) };
}

/** Sends the upload to Scribe. Resolves with the provider's response (the caller reads and settles it); rejects
    when the request never got an answer (a cut connection, the client gone: the cost is uncertain). */
export async function sendToScribe(env: CloudflareBindings, upload: Upload, signal?: AbortSignal, fetcher: typeof fetch = fetch): Promise<Response> {
  const { url, key } = scribeEndpoint(env);
  const boundary = `powermove-${crypto.randomUUID()}`;
  const { before, after } = parts(boundary, upload.language);
  const total = before.length + upload.length + after.length;
  let received = upload.head.length;
  let stage: 'before' | 'head' | 'rest' | 'after' | 'done' = 'before';
  const body = new ReadableStream<Uint8Array>({
    async pull(controller) {
      if (stage === 'before') { controller.enqueue(before); stage = 'head'; return; }
      if (stage === 'head') { controller.enqueue(upload.head); stage = 'rest'; return; }
      if (stage === 'rest') {
        const { value, done } = await upload.rest.read();
        if (done) {
          // A body shorter than its declared length would make the multipart a lie.
          if (received !== upload.length) { controller.error(new Error('upload length mismatch')); return; }
          if (!upload.accept(null)) { controller.error(new Error('upload refused')); return; }
          stage = 'after';
        } else {
          received += value.byteLength;
          if (received > upload.length) { controller.error(new Error('upload length mismatch')); return; }
          if (!upload.accept(value)) { controller.error(new Error('upload refused')); return; }
          controller.enqueue(value);
          return;
        }
      }
      if (stage === 'after') { controller.enqueue(after); stage = 'done'; controller.close(); }
    },
    cancel(reason) { void upload.rest.cancel(reason).catch(() => {}); },
  });
  // Workers send a stream of known length with a Content-Length through FixedLengthStream; elsewhere (tests, Bun)
  // the stream goes chunked.
  const Fixed = (globalThis as { FixedLengthStream?: new (length: number) => TransformStream<Uint8Array, Uint8Array> }).FixedLengthStream;
  let stream: ReadableStream<Uint8Array> = body;
  if (Fixed) { const fixed = new Fixed(total); void body.pipeTo(fixed.writable).catch(() => {}); stream = fixed.readable; }
  return fetcher(url, {
    method: 'POST',
    headers: { 'xi-api-key': key, 'content-type': `multipart/form-data; boundary=${boundary}` },
    body: stream,
    signal,
    // @ts-expect-error: a streamed request body (Bun and undici need it; Workers ignore it).
    duplex: 'half',
  });
}

/** A Scribe answer as the app's `pm_transcribe::cloud::parse_scribe` reads it: the language and each word, spacing
    and sound tag with its times, speaker and log-probability. Anything else the provider sends stays out. */
export function transcriptOf(body: any): { language_code: string | null; language_probability: number | null; text: string; words: Array<Record<string, unknown>> } | null {
  if (!body || typeof body !== 'object' || !Array.isArray(body.words)) return null;
  const words = body.words.filter((w: any) => w && typeof w === 'object' && typeof w.text === 'string').map((w: any) => ({
    text: w.text,
    start: typeof w.start === 'number' ? w.start : null,
    end: typeof w.end === 'number' ? w.end : null,
    type: typeof w.type === 'string' ? w.type : 'word',
    ...(typeof w.speaker_id === 'string' && { speaker_id: w.speaker_id }),
    ...(typeof w.logprob === 'number' && { logprob: w.logprob }),
  }));
  return {
    language_code: typeof body.language_code === 'string' ? body.language_code : null,
    language_probability: typeof body.language_probability === 'number' ? body.language_probability : null,
    text: typeof body.text === 'string' ? body.text : '',
    words,
  };
}
