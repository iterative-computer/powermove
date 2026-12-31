/* A link's files, straight from the bucket. */
import { answer, EVERY, refuse } from './headers';

/** What the cloud says of a file that may be had now. */
export interface Found { key: string; size: number; video: boolean; title: string; download: boolean }
/** The most one answer to a range holds: what still arrives after a link was turned off. A browser asks for the next by itself. */
export const PIECE = 4 * 1024 * 1024;
/** The same for one answer with the whole file, which can't ask as often: a Worker's request may only ask so many times. */
export const STRETCH = 64 * 1024 * 1024;

/** `find` asks whether the file may be had, each time. */
export async function serve(request: Request, bucket: R2Bucket, id: string, save: boolean, find: () => Promise<Found | Response>): Promise<Response> {
  const found = await find();
  if (found instanceof Response) return request.method === 'HEAD' ? new Response(null, answer(found)) : answer(found);
  const { key, size, video, title, download } = found, etag = `"${id}"`;
  // To keep it as a file is the sender's to allow. That it can be seen can't be helped, and that is the same bytes.
  if (save && !(video && download)) return refuse(403, 'bad_request');
  const headers: Record<string, string> = {
    ...EVERY, 'Content-Type': video ? 'video/mp4' : 'image/jpeg', ETag: etag, 'Accept-Ranges': 'bytes',
    // A picture is kept, and asked about before it is shown again. A film isn't kept.
    'Cache-Control': video ? 'private, no-store' : 'private, no-cache', 'Content-Security-Policy': "default-src 'none'; sandbox",
    ...save && { 'Content-Disposition': `attachment; filename="video.mp4"; filename*=UTF-8''${encodeURIComponent(fileName(title))}` },
  };
  if (matches(request.headers.get('If-None-Match'), etag)) return new Response(null, { status: 304, headers });
  const asked = rangeOf(request.headers.get('Range'), request.headers.get('If-Range'), etag, size);
  if (asked === 'none') return new Response(null, { status: 416, headers: { ...headers, 'Content-Range': `bytes */${size}` } });
  if (!asked) {
    if (request.method === 'HEAD') return new Response(null, { headers: { ...headers, 'Content-Length': String(size) } });
    return new Response(whole(bucket, key, size, find), { headers: { ...headers, 'Content-Length': String(size) } });
  }
  const length = Math.min(asked.end - asked.start + 1, PIECE);
  Object.assign(headers, { 'Content-Range': `bytes ${asked.start}-${asked.start + length - 1}/${size}`, 'Content-Length': String(length) });
  if (request.method === 'HEAD') return new Response(null, { status: 206, headers });
  const part = await bucket.get(key, { range: { offset: asked.start, length } });
  return part ? new Response(part.body, { status: 206, headers }) : refuse(404, 'gone');
}

const matches = (asked: string | null, etag: string) => asked !== null && (asked.trim() === '*' || asked.split(',').some((one) => one.trim().replace(/^W\//, '') === etag));
/** The one range asked for; null for the whole file (several at once, or of another file, count as that); `none` when it is past
    the end. */
export function rangeOf(range: string | null, ifRange: string | null, etag: string, size: number): { start: number; end: number } | 'none' | null {
  const [, first, last] = /^bytes=(\d*)-(\d*)$/.exec(range?.trim() ?? '') ?? [];
  if (first === undefined || last === undefined || first === '' && last === '' || ifRange !== null && ifRange.trim() !== etag) return null;
  if (first === '') return Number(last) === 0 ? 'none' : { start: Math.max(0, size - Number(last)), end: size - 1 };
  if (last !== '' && Number(last) < Number(first)) return null;
  return Number(first) >= size ? 'none' : { start: Number(first), end: last === '' ? size - 1 : Math.min(Number(last), size - 1) };
}

/** All of it, a stretch at a time, as fast as it is read. It breaks off once it may no longer be had. */
function whole(bucket: R2Bucket, key: string, size: number, find: () => Promise<Found | Response>): ReadableStream {
  const pieces = new FixedLength(size);
  void (async () => {
    try {
      for (let at = 0; at < size; at += STRETCH) {
        if (at > 0 && await find() instanceof Response) throw new Error('gone');
        const part = await bucket.get(key, { range: { offset: at, length: Math.min(STRETCH, size - at) } });
        if (!part) throw new Error('gone');
        await part.body.pipeTo(pieces.writable, { preventClose: true });
      }
      await pieces.writable.close();
    } catch (error) { await pieces.writable.abort(error).catch(() => undefined); }
  })();
  return pieces.readable;
}
/** With its length known, the browser shows how far a download is, and that one that broke off is not whole. */
const FixedLength = typeof FixedLengthStream === 'function' ? FixedLengthStream : class extends TransformStream { constructor(_length: number) { super(); } };
const fileName = (title: string) => `${title.replace(/[/\\:*?"<>|]/g, '-').replace(/^\.+/, '').trim() || 'video'}.mp4`;
