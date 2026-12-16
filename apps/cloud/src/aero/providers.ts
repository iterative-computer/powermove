/* Where Aero's provider calls go: chat (OpenAI, Anthropic) and image generation (OpenAI, Google). */
import type { LanguageModel } from 'ai';
import { createAnthropic } from '@ai-sdk/anthropic';
import { createOpenAI } from '@ai-sdk/openai';
import type { AeroModel, ImageProvider, Provider } from './catalogue';
import { V2Error } from '../v2-error';

export type Fetch = (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;

const LOCAL_HOSTS = new Set(['localhost', '127.0.0.1', '[::1]']);
/** A development base URL (the AI simulator). Only loopback hosts, so a provider key can't leave for anywhere else. */
function localBase(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const url = new URL(raw);
  if (!LOCAL_HOSTS.has(url.hostname)) throw new V2Error(503, 'inference_unavailable');
  return raw.replace(/\/$/, '');
}

export interface Endpoint { base: string; headers: Record<string, string> }
/** The provider's API base and the headers our own (non-SDK) calls to it carry. */
export function endpointFor(env: CloudflareBindings, provider: Provider): Endpoint {
  if (provider === 'openai') {
    if (!env.OPENAI_API_KEY) throw new V2Error(503, 'inference_unavailable');
    return { base: localBase(env.AERO_OPENAI_BASE_URL) ?? 'https://api.openai.com/v1', headers: { authorization: `Bearer ${env.OPENAI_API_KEY}`, 'content-type': 'application/json' } };
  }
  if (!env.ANTHROPIC_API_KEY) throw new V2Error(503, 'inference_unavailable');
  return { base: localBase(env.AERO_ANTHROPIC_BASE_URL) ?? 'https://api.anthropic.com/v1', headers: { 'x-api-key': env.ANTHROPIC_API_KEY, 'anthropic-version': '2023-06-01', 'content-type': 'application/json' } };
}

/** Where an image model's calls go and the headers they carry, or null without the provider's key (its models are
    then unavailable). */
export function imageEndpoint(env: CloudflareBindings, provider: ImageProvider): Endpoint | null {
  if (provider === 'openai') return env.OPENAI_API_KEY ? endpointFor(env, 'openai') : null;
  if (!env.GEMINI_API_KEY) return null;
  return { base: localBase(env.AERO_GEMINI_BASE_URL) ?? 'https://generativelanguage.googleapis.com/v1', headers: { 'x-goog-api-key': env.GEMINI_API_KEY, 'content-type': 'application/json' } };
}

/** The provider model, every call through `fetch` (the meter's: it reserves, caps and records the request). */
export function languageModel(env: CloudflareBindings, model: AeroModel, fetch: Fetch): LanguageModel {
  const { base } = endpointFor(env, model.provider);
  if (model.provider === 'openai') return createOpenAI({ apiKey: env.OPENAI_API_KEY, baseURL: base, fetch: fetch as typeof globalThis.fetch }).responses(model.providerModel);
  return createAnthropic({ apiKey: env.ANTHROPIC_API_KEY, baseURL: base, fetch: fetch as typeof globalThis.fetch })(model.providerModel);
}
