/* Image generation: what a client may ask for (POST /v2/aero/images), what each provider is asked for it, and what
   its answer comes to. Reference images are judged by their own bytes (images.ts), never by a declared type. A
   provider's error text never leaves this file: a failure is a code, a reason written for a person, and structured
   detail (a cause, the provider, its status and its error code).

   Sizes. GPT Image gets the aspect at a fixed size, every side a multiple of 16: about 1.3 megapixels at low quality
   and 2.4 otherwise (16:9 is 1536x864, or 2048x1152). Gemini gets the aspect as it is, and the quality as its image
   size (low 1K, medium 2K, high 4K; no quality sends none, the provider's 1K). With no aspect, the image takes the
   supported aspect nearest the first reference image's, or 1:1.

   Holds. A call holds the most it can cost before it is sent (image-meter.ts), from the bounds below: the prompt's
   bytes (a token covers at least one) and a provider allowance; each reference image at a fixed bound (neither
   provider publishes a hard one: 12,288 tokens for GPT Image 2.6, which counted at most about 6,800 for gpt-image-1;
   2,240 for Gemini, its highest media resolution); GPT Image's output at the requested size and quality by
   OpenAI's own calculator (at `max` when the quality is left to the provider: its `auto` may choose up to that);
   Gemini's one image at its size plus 8,192 tokens of thinking (it takes no output limit). */
import type { ImageMetered, ImageModel, ImageProvider } from './catalogue';
import { imageModelById } from './catalogue';
import { type ImageType, IMAGE_LIMITS, imageInfo } from './images';
import { definitiveRefusal } from './meter';
import type { Endpoint } from './providers';
import { readBytesLimited } from '../body';
import { V2Error, type V2Detail, v2Body } from '../v2-error';

export const ASPECTS = ['1:1', '2:3', '3:2', '3:4', '4:3', '4:5', '5:4', '9:16', '16:9', '21:9'] as const;
export const QUALITIES = ['low', 'medium', 'high'] as const;
export type Aspect = typeof ASPECTS[number];
export type Quality = typeof QUALITIES[number];
type ReferenceType = 'image/png' | 'image/jpeg' | 'image/webp';
const REFERENCE_TYPES = new Set<string>(['image/png', 'image/jpeg', 'image/webp']);

/** Bounds on a request: the prompt's length, the reference images, and the base64 a provider takes (one OpenAI data
    URL; all of Gemini's inline data, under its 20 MB request limit). */
export const IMAGE_REQUEST_LIMITS = { prompt: 32_000, references: 4, openaiDataUrl: 20_971_520, googleBase64: 19 * 1024 * 1024 } as const;

export interface Reference { data: string; type: ReferenceType; width: number; height: number }
/** A request ready to send: the model, the prompt, the reference images, and the aspect and quality it asks for
    (`null` quality: the provider's default). */
export interface ImageJob { model: ImageModel; prompt: string; references: Reference[]; aspect: Aspect; quality: Quality | null }

const invalid = (cause: string, reason: string) => new V2Error(400, 'invalid_request', undefined, reason, { cause });
const listed = (items: readonly string[]) => `${items.slice(0, -1).join(', ')} or ${items.at(-1)}`;
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/;

function reference(entry: unknown): Reference {
  const { data, mime } = (entry && typeof entry === 'object' ? entry : {}) as Record<string, unknown>;
  if (typeof data !== 'string' || !data || typeof mime !== 'string') throw invalid('images', 'Each reference image needs its base64 data and its MIME type.');
  if (!REFERENCE_TYPES.has(mime)) throw invalid('image_type', 'Reference images must be PNG, JPEG or WebP.');
  if (data.length % 4 !== 0 || !BASE64.test(data)) throw invalid('image_undecodable', 'A reference image isn’t valid base64. Send it again as standard base64.');
  const info = imageInfo(data);
  if (!info) throw invalid('image_undecodable', 'A reference image couldn’t be read. Send it as a PNG, JPEG or WebP file.');
  if (!REFERENCE_TYPES.has(info.type)) throw invalid('image_type', 'Reference images must be PNG, JPEG or WebP.');
  if (info.width > IMAGE_LIMITS.maxSide || info.height > IMAGE_LIMITS.maxSide || info.width * info.height > IMAGE_LIMITS.maxPixels) {
    throw invalid('image_too_large', 'A reference image is too large. Keep each one under 8,000 pixels on a side and 40 megapixels.');
  }
  return { data, type: info.type as ReferenceType, width: info.width, height: info.height };
}

/** The job a request body asks for, or a 400 `invalid_request` whose reason says what to change. */
export function imageJob(body: unknown): ImageJob {
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw invalid('body', 'The request must be a JSON object with a model and a prompt.');
  const { model: id, prompt, images, aspect, quality } = body as Record<string, unknown>;
  if (typeof id !== 'string' || !id) throw invalid('model', 'Choose an image model.');
  const model = imageModelById(id);
  if (!model) throw invalid('model', 'This image model isn’t available. Choose another one.');
  if (typeof prompt !== 'string' || !prompt.trim()) throw invalid('prompt', 'Describe the image to make.');
  if (prompt.length > IMAGE_REQUEST_LIMITS.prompt) throw invalid('prompt', 'The prompt is too long. Keep it under 32,000 characters.');
  if (aspect != null && !(ASPECTS as readonly unknown[]).includes(aspect)) throw invalid('aspect', `The aspect must be ${listed(ASPECTS)}.`);
  if (quality != null && !(QUALITIES as readonly unknown[]).includes(quality)) throw invalid('quality', `The quality must be ${listed(QUALITIES)}.`);
  if (images != null && !Array.isArray(images)) throw invalid('images', 'Reference images must be a list.');
  const entries = (images ?? []) as unknown[];
  if (entries.length > IMAGE_REQUEST_LIMITS.references) throw invalid('images', `Send at most ${IMAGE_REQUEST_LIMITS.references} reference images.`);
  const references = entries.map(reference);
  if (model.provider === 'openai' && references.some(r => `data:${r.type};base64,`.length + r.data.length > IMAGE_REQUEST_LIMITS.openaiDataUrl)) {
    throw invalid('image_too_large', 'A reference image is too large for this model. Keep each one under 15 MB.');
  }
  if (model.provider === 'google' && references.reduce((sum, r) => sum + r.data.length, 0) > IMAGE_REQUEST_LIMITS.googleBase64) {
    throw invalid('image_too_large', 'The reference images are too large for Nano Banana. Keep them under 14 MB in all.');
  }
  const first = references[0];
  return {
    model, prompt, references,
    aspect: (aspect as Aspect | null | undefined) ?? (first ? nearestAspect(first.width, first.height) : '1:1'),
    quality: (quality as Quality | null | undefined) ?? null,
  };
}

const ratioOf = (aspect: Aspect) => { const [w, h] = aspect.split(':').map(Number); return w! / h!; };
/** The supported aspect nearest an image's (closest in the ratio of their ratios). */
export function nearestAspect(width: number, height: number): Aspect {
  const ratio = Math.log(width / height);
  let best: Aspect = '1:1';
  for (const aspect of ASPECTS) if (Math.abs(Math.log(ratioOf(aspect)) - ratio) < Math.abs(Math.log(ratioOf(best)) - ratio)) best = aspect;
  return best;
}

/** GPT Image sizes by aspect: the exact ratio, every side a multiple of 16, inside the model's limits (655,360 to
    8,294,400 pixels, no side over 3,840, at most 3:1). */
const OPENAI_SIZES: Record<Aspect, { low: readonly [number, number]; standard: readonly [number, number] }> = {
  '1:1': { low: [1152, 1152], standard: [1536, 1536] },
  '2:3': { low: [928, 1392], standard: [1248, 1872] },
  '3:2': { low: [1392, 928], standard: [1872, 1248] },
  '3:4': { low: [1008, 1344], standard: [1344, 1792] },
  '4:3': { low: [1344, 1008], standard: [1792, 1344] },
  '4:5': { low: [1024, 1280], standard: [1344, 1680] },
  '5:4': { low: [1280, 1024], standard: [1680, 1344] },
  '9:16': { low: [864, 1536], standard: [1152, 2048] },
  '16:9': { low: [1536, 864], standard: [2048, 1152] },
  '21:9': { low: [1792, 768], standard: [2352, 1008] },
};
export const openaiSize = (aspect: Aspect, quality: Quality | null) => OPENAI_SIZES[aspect][quality === 'low' ? 'low' : 'standard'];
/** Gemini's image size for a quality; none for the provider's default (1K). */
export const googleSize = (quality: Quality | null) => (quality === null ? null : ({ low: '1K', medium: '2K', high: '4K' } as const)[quality]);

/** The image output tokens GPT Image 2.6 bills for one image, by OpenAI's calculator: a grid with `GRID` cells on
    the long side (the short side in proportion, halves rounded to even), scaled by the pixel count, times the
    quality's factor. `xhigh` and `max` are qualities only the provider's `auto` chooses here. */
const GRID = { low: 16, medium: 24, high: 48, xhigh: 64, max: 96 } as const;
const FACTOR = { low: 4.2, medium: 3.3, high: 1, xhigh: 1, max: 1 } as const;
export function openaiOutputTokens(width: number, height: number, quality: keyof typeof GRID): number {
  const long = GRID[quality];
  const exact = long / (Math.max(width, height) / Math.min(width, height));
  const floor = Math.floor(exact);
  const short = exact - floor === 0.5 ? floor + (floor % 2) : Math.round(exact);
  return Math.ceil(Math.ceil(long * short * (2_000_000 + width * height) / 4_000_000) * FACTOR[quality]);
}

/** Bounds where the providers publish none (see the header). */
const PROMPT_OVERHEAD = 256;
const OPENAI_REFERENCE_TOKENS = 12_288;
const GOOGLE_REFERENCE_TOKENS = 2_240;
const GOOGLE_THINKING_TOKENS = 8_192;

/** The most tokens of each kind a job can be billed for. */
export function usageBound(job: ImageJob): ImageMetered {
  const textInput = new TextEncoder().encode(job.prompt).length + PROMPT_OVERHEAD;
  if (job.model.provider === 'openai') {
    const [width, height] = openaiSize(job.aspect, job.quality);
    return { textInput, imageInput: job.references.length * OPENAI_REFERENCE_TOKENS, textOutput: 0, imageOutput: openaiOutputTokens(width, height, job.quality ?? 'max') };
  }
  return { textInput, imageInput: job.references.length * GOOGLE_REFERENCE_TOKENS, textOutput: GOOGLE_THINKING_TOKENS, imageOutput: job.model.imageTokens![googleSize(job.quality) ?? '1K'] };
}

/** The image output tokens of a prompt-only image at the provider's defaults (16:9; GPT Image counted at medium):
    the picker's per-image estimate, before the prompt, references and thinking. */
export function typicalImageTokens(model: ImageModel): number {
  if (model.provider === 'openai') { const [width, height] = openaiSize('16:9', null); return openaiOutputTokens(width, height, 'medium'); }
  return model.imageTokens!['1K'];
}

/** The provider request for a job: where it goes and its JSON body. `safetyId` is the account's stable, hashed id
    for the provider's abuse monitoring (OpenAI's `safety_identifier`). */
export function providerRequest(job: ImageJob, endpoint: Endpoint, safetyId: string): { url: string; body: string } {
  if (job.model.provider === 'openai') {
    const [width, height] = openaiSize(job.aspect, job.quality);
    const edit = job.references.length > 0;
    return {
      url: `${endpoint.base}/images/${edit ? 'edits' : 'generations'}`,
      body: JSON.stringify({
        model: job.model.providerModel, prompt: job.prompt, n: 1, size: `${width}x${height}`, ...(job.quality && { quality: job.quality }),
        output_format: 'png', safety_identifier: safetyId,
        ...(edit && { images: job.references.map(r => ({ image_url: `data:${r.type};base64,${r.data}` })) }),
      }),
    };
  }
  const size = googleSize(job.quality);
  return {
    url: `${endpoint.base}/models/${job.model.providerModel}:generateContent`,
    body: JSON.stringify({
      contents: [{ role: 'user', parts: [{ text: job.prompt }, ...job.references.map(r => ({ inlineData: { mimeType: r.type, data: r.data } }))] }],
      generationConfig: { responseModalities: ['TEXT', 'IMAGE'], imageConfig: { aspectRatio: job.aspect, ...(size && { imageSize: size }) } },
    }),
  };
}

export interface GeneratedImage { data: string; mime: ImageType; width: number; height: number }
/** What a provider call came to, by how it is billed:
    - `image`: the image, billed at its reported usage (at the hold without a report);
    - `answered`: a definitive answer without an image (a refusal before any work, a content block, no image with
      its usage reported): billed at its reported usage, or nothing without one;
    - `failed`: an outcome that says nothing of the provider's work (a 5xx, a cut connection, the deadline):
      billed at the hold. */
export type CallResult =
  | { kind: 'image'; image: GeneratedImage; usage: ImageMetered | null; revisedPrompt: string | null }
  | { kind: 'answered'; error: V2Error; usage: ImageMetered | null }
  | { kind: 'failed'; error: V2Error };

const count = (value: unknown) => (typeof value === 'number' && Number.isInteger(value) && value >= 0 ? value : null);
const identifier = (value: unknown) => (typeof value === 'string' && /^[A-Za-z0-9_.-]{1,64}$/.test(value) ? value : null);
const MAY_STILL_COST = 'Try again; the attempt may still use credits.';

/** The failures a provider call can come to, as image errors. */
export const providerErrors = {
  failed: (detail: V2Detail) => new V2Error(502, 'provider_error', undefined, `The image model failed before it finished. ${MAY_STILL_COST}`, { cause: 'provider_failed', ...detail }),
  timeout: (detail: V2Detail) => new V2Error(504, 'timeout', undefined, `The image model took too long to answer. ${MAY_STILL_COST}`, { cause: 'provider_timeout', ...detail }),
  unreachable: (provider: ImageProvider) => new V2Error(502, 'provider_error', undefined, `Powermove couldn’t reach the image model. ${MAY_STILL_COST}`, { cause: 'provider_unreachable', provider }),
  interrupted: () => new V2Error(502, 'provider_error', undefined, `The image was interrupted before it finished. ${MAY_STILL_COST}`, { cause: 'interrupted' }),
  noImage: (detail: V2Detail) => new V2Error(502, 'provider_error', undefined, 'The image model didn’t return an image. Try a different prompt or another model.', { cause: 'no_image', ...detail }),
  refused: (detail: V2Detail) => new V2Error(502, 'provider_error', undefined, 'The image model couldn’t make this image. Try again, or choose another model.', { cause: 'provider_refused', ...detail }),
  policy: (stage: 'input' | 'output' | null, detail: V2Detail) => new V2Error(422, 'content_policy', undefined,
    stage === 'output' ? 'The image model blocked the image it made (content policy). Change the prompt and try again.'
      : stage === 'input' ? 'The image model refused this prompt or its reference images (content policy). Change them and try again.'
        : 'The image model refused this request (content policy). Change the prompt or the reference images and try again.', { cause: 'content_policy', ...detail }),
  unusable: (detail: V2Detail) => new V2Error(400, 'invalid_request', undefined, 'The image model couldn’t use this prompt or these reference images. Change them and try again.', { cause: 'provider_rejected', ...detail }),
  busy: (retryAfter: number, detail: V2Detail) => new V2Error(429, 'rate_limited', retryAfter, 'The image model is busy right now. Try again in a moment.', { cause: 'provider_rate_limit', ...detail }),
  unavailable: (cause: string, detail: V2Detail) => new V2Error(503, 'unavailable', undefined, 'Image generation isn’t available right now. Try again later, or contact Powermove support.', { cause, ...detail }),
};

/** The provider's Retry-After in whole seconds, or null. */
function retryAfterOf(response: Response): number | null {
  const seconds = Number(response.headers.get('retry-after'));
  return Number.isFinite(seconds) && seconds > 0 ? Math.ceil(seconds) : null;
}

/** A provider's non-2xx answer. A 4xx (other than a timeout) refused the call before any work: billed nothing. */
function httpFailure(provider: ImageProvider, response: Response, code: string | null, type: string | null, stage: string | null): CallResult {
  const status = response.status;
  const detail: V2Detail = { provider, status, ...(code && { providerCode: code }) };
  if (!definitiveRefusal(status)) return { kind: 'failed', error: status === 504 || status === 408 ? providerErrors.timeout(detail) : providerErrors.failed(detail) };
  let error: V2Error;
  if (code === 'moderation_blocked') error = providerErrors.policy(stage === 'input' || stage === 'output' ? stage : null, detail);
  else if (status === 401 || status === 402 || status === 403 || code === 'insufficient_quota' || code === 'FAILED_PRECONDITION') error = providerErrors.unavailable('provider_access', detail);
  else if (status === 404) error = providerErrors.unavailable('provider_model', detail);
  else if (status === 429) error = providerErrors.busy(retryAfterOf(response) ?? 30, detail);
  else if (type === 'image_generation_user_error') error = providerErrors.unusable(detail);
  else error = providerErrors.refused(detail);
  return { kind: 'answered', error, usage: null };
}

/** The image a provider's base64 holds (its type and size from its own bytes), or null. */
function generated(data: unknown): GeneratedImage | null {
  if (typeof data !== 'string' || !data) return null;
  const info = imageInfo(data);
  return info ? { data, mime: info.type, width: info.width, height: info.height } : null;
}

/** OpenAI's usage: tokens its details don't place count at the dearer rate (image input, image output). */
function openaiUsage(usage: any): ImageMetered | null {
  const input = count(usage?.input_tokens), output = count(usage?.output_tokens);
  if (input === null || output === null) return null;
  const textInput = Math.min(count(usage.input_tokens_details?.text_tokens) ?? 0, input);
  const textOutput = Math.min(count(usage.output_tokens_details?.text_tokens) ?? 0, output);
  return { textInput, imageInput: input - textInput, textOutput, imageOutput: output - textOutput };
}

const tokensOf = (details: unknown, modality: string) => (Array.isArray(details) ? details.reduce((sum, d: any) => sum + (d?.modality === modality ? count(d.tokenCount) ?? 0 : 0), 0) : 0);
/** Gemini's usage: thinking counts as text output; candidate tokens its details don't place count as image output. */
function googleUsage(usage: any): ImageMetered | null {
  const prompt = count(usage?.promptTokenCount);
  if (prompt === null) return null;
  const candidates = count(usage.candidatesTokenCount) ?? 0, thoughts = count(usage.thoughtsTokenCount) ?? 0;
  const textInput = Math.min(tokensOf(usage.promptTokensDetails, 'TEXT'), prompt);
  const textOutput = Math.min(tokensOf(usage.candidatesTokensDetails, 'TEXT'), candidates);
  return { textInput, imageInput: prompt - textInput, textOutput: textOutput + thoughts, imageOutput: candidates - textOutput };
}

/** Gemini's reasons for a block that are its content policy. */
const GOOGLE_POLICY = new Set(['SAFETY', 'PROHIBITED_CONTENT', 'BLOCKLIST', 'SPII', 'RECITATION', 'IMAGE_SAFETY', 'IMAGE_PROHIBITED_CONTENT', 'IMAGE_RECITATION']);

const IMAGE_RESPONSE_BYTES = 24 * 1024 * 1024;
const RESPONSE_TOO_LARGE = new Error('Provider image response exceeds the byte cap');

/** What a provider's answer comes to (reading its body, which the deadline can still cut short). */
export async function readAnswer(provider: ImageProvider, response: Response): Promise<CallResult> {
  let body: any = null;
  let text: string;
  try { text = new TextDecoder().decode(await readBytesLimited(response, IMAGE_RESPONSE_BYTES, () => RESPONSE_TOO_LARGE)); }
  catch (error) {
    if (error !== RESPONSE_TOO_LARGE) throw error;
    return response.ok
      ? { kind: 'failed', error: providerErrors.failed({ provider, status: response.status }) }
      : httpFailure(provider, response, null, null, null);
  }
  try { body = JSON.parse(text); } catch { body = null; }
  if (!response.ok) {
    const error = body?.error;
    if (provider === 'openai') return httpFailure(provider, response, identifier(error?.code) ?? identifier(error?.type), identifier(error?.type), identifier(error?.moderation_details?.moderation_stage));
    return httpFailure(provider, response, identifier(error?.status), null, null);
  }
  const detail: V2Detail = { provider, status: response.status };
  if (provider === 'openai') {
    const usage = body?.usage ? openaiUsage(body.usage) : null;
    const item = Array.isArray(body?.data) ? body.data[0] : null;
    const image = generated(item?.b64_json);
    if (image) return { kind: 'image', image, usage, revisedPrompt: typeof item.revised_prompt === 'string' && item.revised_prompt ? item.revised_prompt : null };
    return usage ? { kind: 'answered', error: providerErrors.noImage(detail), usage } : { kind: 'failed', error: providerErrors.noImage(detail) };
  }
  const usage = body?.usageMetadata ? googleUsage(body.usageMetadata) : null;
  const candidate = Array.isArray(body?.candidates) ? body.candidates[0] : null;
  const parts: any[] = Array.isArray(candidate?.content?.parts) ? candidate.content.parts : [];
  // Thought images are drafts: the answer is the last image outside the thinking.
  const final = parts.filter(part => !part?.thought && (part?.inlineData ?? part?.inline_data)).at(-1);
  const image = generated((final?.inlineData ?? final?.inline_data)?.data);
  if (image) return { kind: 'image', image, usage, revisedPrompt: null };
  const blocked = identifier(body?.promptFeedback?.blockReason);
  const finish = identifier(candidate?.finishReason);
  const why = blocked ?? finish;
  const policy = why !== null && GOOGLE_POLICY.has(why);
  const error = policy ? providerErrors.policy(blocked ? 'input' : why.startsWith('IMAGE_') ? 'output' : null, { ...detail, providerCode: why })
    : providerErrors.noImage({ ...detail, ...(why && { providerCode: why }) });
  return usage || blocked || policy ? { kind: 'answered', error, usage } : { kind: 'failed', error };
}

/** An image error's answer: `{"error": {"code", "reason", "retryAfter"?, "detail"?}}`, the retry time in the body as
    well as the header (the app's HTTP client sees only the body). */
export const errorBody = (error: V2Error) => ({ error: { ...v2Body(error).error, ...(error.retryAfter !== undefined && { retryAfter: error.retryAfter }) } });
export const imageRefusal = (error: V2Error) => Response.json(errorBody(error), {
  status: error.status, headers: { 'Cache-Control': 'private, no-store', ...(error.retryAfter !== undefined && { 'Retry-After': String(error.retryAfter) }) },
});
