import { APICallError } from 'ai';
import { V2Error } from '../v2-error';

export const streamHeaders = {
  'content-type': 'text/event-stream; charset=utf-8',
  'cache-control': 'private, no-store, no-transform',
  'x-accel-buffering': 'no',
};

export class Replay {
  private frames: Uint8Array[] = [];
  private size = 0;
  private expires = Infinity;
  private listeners = new Set<() => void>();

  append(frame: Uint8Array) {
    this.size += frame.byteLength;
    if (this.size > 4 << 20) {
      this.frames = [];
      this.expires = 0;
    } else {
      this.frames.push(frame);
    }
    this.notify();
  }

  close(onExpire: () => void) {
    this.expires = Math.min(this.expires, Date.now() + 90_000);
    this.notify();
    const timer = setTimeout(() => {
      this.frames = [];
      this.expires = 0;
      onExpire();
    }, 90_000);
    if (typeof timer === 'object') (timer as { unref?: () => void }).unref?.();
  }

  private notify() {
    for (const wake of this.listeners) wake();
    this.listeners.clear();
  }

  resume(index: number) {
    if (this.expires <= Date.now() || !Number.isSafeInteger(index) || index < 0 || index > this.frames.length) {
      throw new V2Error(409, 'stream_unavailable');
    }
    let waiting: (() => void) | undefined;
    return new Response(new ReadableStream<Uint8Array>({
      pull: async controller => {
        if (index === this.frames.length && this.expires === Infinity) {
          await new Promise<void>(resolve => { this.listeners.add(waiting = resolve); });
          if (!waiting) return;
          waiting = undefined;
        }
        const frame = this.frames[index++];
        if (frame) controller.enqueue(frame.slice());
        else if (this.expires === 0) controller.error();
        else controller.close();
      },
      cancel: () => {
        if (waiting) {
          this.listeners.delete(waiting);
          waiting();
          waiting = undefined;
        }
      },
    }), { headers: streamHeaders });
  }
}

export function providerFailure(status: number | undefined, error: unknown) {
  if (status === 429) return 'provider_rate_limit';
  if (status === 401 || status === 403) return 'provider_access';
  if (status === 404) return 'provider_model';
  if (status === 413) return 'provider_context';
  if (status === 400 || status === 422) {
    const message = APICallError.isInstance(error) ? error.message : '';
    if (/credit balance|billing|payment required|insufficient.quota/i.test(message)) return 'provider_access';
    if (/signature|thinking|reasoning|encrypted/i.test(message)) return 'provider_history';
    if (/context|too (?:many|long|large)|token limit/i.test(message)) return 'provider_context';
    return 'provider_invalid_request';
  }
  if (status === 408 || status === 504) return 'provider_timeout';
  if (status && status >= 500) return 'provider_unavailable';
  return 'provider_interrupted';
}
