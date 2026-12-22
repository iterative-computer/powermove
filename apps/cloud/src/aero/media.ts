import { applyVideo, type Video } from './video';
import type { Fetch } from './providers';

const prefix = 'data:audio/pcm;base64,';

// The pinned SDK doesn't serialize Responses video or inline audio yet.
// Adapt only the specific tool results, before the meter sees the final body.
export function withMedia(fetch: Fetch, audio: Map<string, string>, video: Video | null, bridge: boolean): Fetch {
  if (!audio.size && !video && !bridge) return fetch;
  return async (url, init) => {
    if (typeof init?.body !== 'string') throw new Error('Expected Responses request');
    const body = JSON.parse(init.body);
    applyVideo(body, video);
    const pending = new Map(audio);
    for (const item of body.input) {
      if (item.type !== 'function_call_output') continue;
      const data = pending.get(item.call_id);
      if (!data) continue;
      if (typeof item.output !== 'string') throw new Error('Expected text media result');
      item.output = [
        { type: 'input_text', text: item.output },
        { type: 'input_audio', audio_url: prefix + data, format: { type: 'audio/pcm', sample_rate: 16000 } },
      ];
      pending.delete(item.call_id);
    }
    if (pending.size) throw new Error('Unmatched media result');
    return fetch(url, { ...init, body: JSON.stringify(body) });
  };
}
