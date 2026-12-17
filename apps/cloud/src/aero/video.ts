// The SDK doesn't model Responses video items yet. Keep libfx's internal
// function envelope on the desktop link only, and replay native items (including
// compression and timestamps) on the stateless Responses link.
import { z } from 'zod';
import { imageInfo, IMAGE_LIMITS } from './images';
import type { ChatRequest } from './translate';
import { pcmBytes, MAX_PCM_BASE64 } from './audio';

export const VIDEO_TOOL = 'pm_video';
export const VideoId = z.string().min(1).max(64).refine(id => new TextEncoder().encode(id).length <= 64);
const id = z.string().min(1).max(256);
const base = { execution: z.literal('client'), id, call_id: id, video_id: VideoId };
const size = { width: z.number().int().positive(), height: z.number().int().positive() };
const seconds = z.number().finite().nonnegative();
export const VideoCall = z.discriminatedUnion('type', [
  z.object({ ...base, type: z.literal('video_metadata_call') }),
  z.object({ ...base, type: z.literal('video_read_call'), status: z.literal('completed'),
    start_seconds: seconds, end_seconds: seconds, compression: z.number().finite().nullish(),
    modalities: z.array(z.enum(['audio', 'frames'])).min(1).max(2),
    frames: z.object({ fps: z.number().finite().positive(), size: z.object(size).nullish(),
      crop: z.object({ ...size, x: z.number().int().nonnegative(), y: z.number().int().nonnegative() }).nullish() }).nullish(),
  }),
]);
const metadata = z.object({ ...size, duration_seconds: seconds, source_fps: z.number().finite().positive(), has_audio: z.boolean() });
const samples = z.object({
  frames: z.array(z.object({ timestamp_seconds: seconds, jpeg: z.string().max(1_048_576).regex(/^[A-Za-z0-9+/]+={0,2}$/) })).max(16),
  pcm16: z.string().max(MAX_PCM_BASE64).optional(),
});
export const VideoResult = z.union([metadata, samples, z.string().min(1).max(512)]);
type Call = z.infer<typeof VideoCall>;
type Result = z.infer<typeof VideoResult>;
interface Replay { call: Call; result?: Result }
export interface Video { ids: Set<string>; replay: Map<string, Replay>; frameCount: number; frameBytes: number; audioCount: number }

export function prepareVideo(request: ChatRequest): Video | null {
  // Turning to a different model keeps the text history. Only Astra can
  // receive payloads or native video references.
  if (request.model !== 'openai/gpt-6.3-astra') {
    if (request.video_ids?.length || request.messages.some(m => m.role === 'tool' && m.video !== undefined)) throw Error();
    return null;
  }
  const ids = new Set(request.video_ids);
  const replay = new Map<string, Replay>();
  let count = 0, bytes = 0, audio = 0;
  const used = new Set<string>();
  for (const message of request.messages) {
    if (message.role === 'assistant') {
      for (const tool of message.tool_calls ?? []) {
        if (used.has(tool.id) && (replay.has(tool.id) || tool.function.name === VIDEO_TOOL)) throw Error();
        used.add(tool.id);
        if (tool.function.name !== VIDEO_TOOL) continue;
        const call = VideoCall.parse(JSON.parse(tool.function.arguments));
        if (call.call_id !== tool.id || replay.has(tool.id)) throw Error();
        replay.set(tool.id, { call });
        ids.add(call.video_id);
      }
    }
    if (message.role !== 'tool') continue;
    const entry = replay.get(message.tool_call_id);
    const result = message.video;
    if (!entry && result === undefined) continue;
    if (!entry || entry.result !== undefined || message.pcm16 !== undefined) throw Error();
    entry.result = result ?? 'This earlier read has expired. Request the range again if needed.';
    if (typeof entry.result === 'string') continue;
    const { call } = entry;
    if (call.type === 'video_metadata_call') {
      if (!('source_fps' in entry.result)) throw Error();
      continue;
    }
    if (!('frames' in entry.result) || call.end_seconds <= call.start_seconds) throw Error();
    const { frames, pcm16 } = entry.result;
    if (!frames.length && !pcm16) throw Error();
    if (pcm16 !== undefined && (!call.modalities.includes('audio') || !pcmBytes(pcm16) || ++audio > 4)) throw Error();
    let previous = -1;
    for (const { timestamp_seconds: t, jpeg } of frames) {
      if (!call.modalities.includes('frames') || !call.frames || t < call.start_seconds || t >= call.end_seconds || t <= previous) throw Error();
      previous = t;
      const info = imageInfo(jpeg);
      if (!info || info.type !== 'image/jpeg' || info.width > 2048 || info.height > 2048 ||
        (call.frames.size && (call.frames.size.width !== info.width || call.frames.size.height !== info.height))) throw Error();
      bytes += jpeg.length;
      if (++count > IMAGE_LIMITS.count || bytes > IMAGE_LIMITS.totalBase64Bytes) throw Error();
    }
  }
  if (!ids.size) return null;
  if (ids.size > 128 || [...replay.values()].some(v => v.result === undefined)) throw Error();
  return { ids, replay, frameCount: count, frameBytes: bytes, audioCount: audio };
}

// Build the WAV header here so that untrusted callers can't lie to the meter
// about duration, channels or sample rate.
function wav(pcm: string): string {
  const n = pcmBytes(pcm);
  const le = (x: number) => String.fromCharCode(x & 255, x >>> 8 & 255, x >>> 16 & 255, x >>> 24 & 255);
  const le16 = (x: number) => String.fromCharCode(x & 255, x >>> 8 & 255);
  const header = 'RIFF' + le(n + 36) + 'WAVEfmt ' + le(16) + le16(1) + le16(1)
    + le(16000) + le(32000) + le16(2) + le16(16) + 'data' + le(n);
  return 'data:audio/wav;base64,' + btoa(header + atob(pcm));
}

function output({ call, result }: Replay) {
  const common = { execution: 'client', call_id: call.call_id };
  if (call.type === 'video_metadata_call') return { ...common, type: 'video_metadata_call_output', output: result };
  const data = result && typeof result !== 'string' && 'frames' in result ? {
    ...(result.frames.length && { frames: result.frames.map(f => ({ timestamp_seconds: f.timestamp_seconds, image_url: 'data:image/jpeg;base64,' + f.jpeg })) }),
    ...(result.pcm16 && { audio: { start_seconds: call.start_seconds, audio_url: wav(result.pcm16) } }),
  } : result;
  return { ...common, type: 'video_read_call_output', status: 'completed', output: data };
}

export function applyVideo(body: Record<string, any>, video: Video | null) {
  if (body.tools) body.tools = body.tools.filter((t: any) => t.type !== 'function' || t.name !== VIDEO_TOOL);
  if (!video) return;
  (body.tools ??= []).push({ type: 'video_read', execution: 'client' });
  body.input = body.input.map((item: any) => {
    const entry = video.replay.get(item.call_id);
    if (!entry) return item;
    if (item.type === 'function_call' && item.name === VIDEO_TOOL) return entry.call;
    if (item.type === 'function_call_output') return output(entry);
    throw Error('Unexpected video replay');
  });
  const refs = [...video.ids].map(video_id => ({ type: 'input_video_reference', execution: 'client', video_id }));
  const first = body.input.findIndex((item: any) => item.role !== 'developer' && item.role !== 'system');
  body.input.splice(Math.max(0, first), 0, { role: 'user', content: refs });
}
