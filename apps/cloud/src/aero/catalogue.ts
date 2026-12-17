/* The curated Aero catalogue: the public facts of each model (ids, names, efforts, the default, context and output
   sizes), chat and image generation. What a model costs is not here: it comes from the AERO_PRICING secret
   (pricing.ts). */
export type Provider = 'openai' | 'anthropic';
export interface AeroModel {
  id: `${Provider}/${string}`;
  name: string;
  provider: Provider;
  providerModel: string;
  efforts: string[];
  defaultEffort: string;
  default?: true;
  context: number;
  /** The most output (reasoning included) one request can produce. */
  maxOutput: number;
}
export const MODELS: readonly AeroModel[] = [
  { id: 'openai/gpt-6.2-sol', name: 'GPT-6.2 Sol', provider: 'openai', providerModel: 'gpt-6.2-sol', efforts: ['none', 'low', 'medium', 'high', 'xhigh'], defaultEffort: 'medium', default: true, context: 1_050_000, maxOutput: 128_000 },
  { id: 'openai/gpt-6.3-astra', name: 'GPT-6.3 Astra', provider: 'openai', providerModel: 'gpt-6.3-astra', efforts: ['low', 'medium', 'high', 'xhigh', 'max'], defaultEffort: 'medium', context: 1_050_000, maxOutput: 128_000 },
  { id: 'openai/gpt-6.2-astra', name: 'GPT-6.2 Astra', provider: 'openai', providerModel: 'gpt-6.2-astra', efforts: ['none', 'low', 'medium', 'high', 'xhigh'], defaultEffort: 'medium', context: 1_050_000, maxOutput: 128_000 },
  { id: 'openai/gpt-6-luna', name: 'GPT-6 Luna', provider: 'openai', providerModel: 'gpt-6-luna', efforts: ['none', 'low', 'medium', 'high'], defaultEffort: 'low', context: 1_050_000, maxOutput: 128_000 },
  { id: 'anthropic/claude-opus-5-5', name: 'Claude Opus 5.5', provider: 'anthropic', providerModel: 'claude-opus-5-5', efforts: ['low', 'medium', 'high', 'xhigh', 'max'], defaultEffort: 'medium', context: 1_000_000, maxOutput: 128_000 },
  { id: 'anthropic/claude-sonnet-5-5', name: 'Claude Sonnet 5.5', provider: 'anthropic', providerModel: 'claude-sonnet-5-5', efforts: ['low', 'medium', 'high', 'xhigh', 'max'], defaultEffort: 'medium', context: 1_000_000, maxOutput: 128_000 },
];
export const modelById = (id: string): AeroModel | undefined => MODELS.find(model => model.id === id);

/** Image generation models (POST /v2/aero/images). Their ids are bare: the app lists them from GET /v2/aero/models
    and sends one back as `model`. */
export type ImageProvider = 'openai' | 'google';
export interface ImageModel {
  id: string;
  name: string;
  provider: ImageProvider;
  providerModel: string;
  default?: true;
  /** Google: the output tokens one image costs at each size (the provider's published counts). */
  imageTokens?: { '1K': number; '2K': number; '4K': number };
}
export const IMAGE_MODELS: readonly ImageModel[] = [
  { id: 'gpt-image-2.6-sunburst', name: 'GPT Image 2.6 Sunburst', provider: 'openai', providerModel: 'gpt-image-2.6-sunburst', default: true },
  { id: 'gpt-image-2.6-flare', name: 'GPT Image 2.6 Flare', provider: 'openai', providerModel: 'gpt-image-2.6-flare' },
  { id: 'nano-banana-3', name: 'Nano Banana 3', provider: 'google', providerModel: 'gemini-nano-banana-3', imageTokens: { '1K': 1120, '2K': 1680, '4K': 3780 } },
  { id: 'nano-banana-pro', name: 'Nano Banana Pro', provider: 'google', providerModel: 'gemini-3-pro-image', imageTokens: { '1K': 1120, '2K': 1120, '4K': 2000 } },
];
export const imageModelById = (id: string): ImageModel | undefined => IMAGE_MODELS.find(model => model.id === id);

/** Token counts as the provider reported them. `input` is the total, cache reads and writes included; `cacheWrite`
    is every cache write, `cacheWriteLong` the part of it written at the long TTL; `output` includes reasoning. */
export interface Metered { input: number; cacheRead: number; cacheWrite: number; cacheWriteLong: number; output: number }
/** An image call's tokens by what they are: text and image input, text (thinking included) and image output. */
export interface ImageMetered { textInput: number; imageInput: number; textOutput: number; imageOutput: number }
