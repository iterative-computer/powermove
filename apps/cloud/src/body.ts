/* Request bodies read under a byte cap before anything parses them: a declared Content-Length over the cap is
   refused outright, and a body streamed without one is cut off the moment it passes the cap. */
import type { Context } from 'hono';
import type { Env } from './env';
import { V2Error } from './v2-error';

/** Aero bodies: a long visual thread from an older app resends every image it has seen, so the cap is generous; the
    route keeps only the newest images (`leaveOutOldImages`) before anything else holds the request. */
export const AERO_BODY_BYTES = 32 * 1024 * 1024;
export const WEBHOOK_BODY_BYTES = 512 * 1024;

/** A body as bytes, at most `max`; `tooLarge` (413 `too_large` by default) past that.
    `reserve` can reject an allocation, counting both buffers if they temporarily overlap.
    A budgeted reader goes straight to the cap once it outgrows a small buffer. */
export async function readBytesLimited(request: Pick<Request, 'headers' | 'body'>, max: number,
  tooLarge: () => Error = () => new V2Error(413, 'too_large'), reserve?: (capacity: number) => void): Promise<Uint8Array<ArrayBuffer>> {
  const declared = request.headers.get('content-length');
  const body = request.body;
  if (declared !== null && (!/^\d+$/.test(declared) || Number(declared) > max)) {
    void body?.cancel().catch(() => {});
    throw tooLarge();
  }
  if (!body) return new Uint8Array(0);
  const reader = body.getReader();
  let bytes = new Uint8Array(0);
  let size = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return bytes.subarray(0, size);
      const next = size + value.byteLength;
      if (next > max) throw tooLarge();
      if (next > bytes.byteLength) {
        const grow = Math.max(next, bytes.byteLength * 2, 1024);
        const capacity = reserve && grow > 1024 * 1024 ? max : Math.min(max, grow);
        reserve?.(bytes.byteLength + capacity);
        const grown = new Uint8Array(capacity);
        grown.set(bytes.subarray(0, size));
        bytes = grown;
        reserve?.(capacity);
      }
      bytes.set(value, size);
      size = next;
    }
  } catch (error) {
    void reader.cancel().catch(() => {});
    throw error;
  } finally {
    reader.releaseLock();
  }
}

/** The body as text, at most `max` bytes; 413 past that. */
export async function readLimited(c: Context<Env>, max: number): Promise<string> {
  return new TextDecoder().decode(await readBytesLimited(c.req.raw, max));
}

/** The body as JSON under the cap, or null when it isn't JSON. */
export async function readJsonLimited(c: Context<Env>, max: number): Promise<unknown> {
  const text = await readLimited(c, max);
  try { return JSON.parse(text); } catch { return null; }
}
