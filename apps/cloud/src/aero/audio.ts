// Only mono 16 kHz PCM16. The byte count bounds playback duration exactly.
// No arbitrary URLs, uploaded file ids, or compressed media on this route.
export const MAX_PCM_BASE64 = 30 * 32_000 * 4 / 3;
export function pcmBytes(data: string): number {
  if (data.length > MAX_PCM_BASE64 || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(data)) return 0;
  const bytes = data.length / 4 * 3 - (data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0);
  return bytes >= 400 && bytes % 2 === 0 ? bytes : 0;
}

const prefix = 'data:audio/pcm;base64,';

export function audioAdjustment(part: any): number {
  if (part?.type !== 'input_audio' || part.format?.type !== 'audio/pcm' || part.format.sample_rate !== 16000 ||
      typeof part.audio_url !== 'string' || !part.audio_url.startsWith(prefix)) return 0;
  const data = part.audio_url.slice(prefix.length);
  const bytes = pcmBytes(data);
  // 20 billable tokens/s, round up and allow a full extra second for framing.
  return bytes ? 20 * (1 + Math.ceil(bytes / 32_000)) - data.length : 0;
}
