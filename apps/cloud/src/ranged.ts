/** A file from a bucket, whole or the one range asked for, for the app alone to read. */
export async function ranged(request: Request, bucket: R2Bucket, { key, size, type, etag }: { key: string; size: number; type: string; etag: string }): Promise<Response> {
  const headers: Record<string, string> = { 'Content-Type': type, 'X-Content-Type-Options': 'nosniff', 'Content-Disposition': 'attachment', 'Cache-Control': 'private, no-store', 'Accept-Ranges': 'bytes', ETag: etag };
  const asked = /^bytes=(\d+)-(\d*)$/.exec(request.headers.get('range') ?? ''), offset = Number(asked?.[1] ?? 0), end = Math.min(asked?.[2] ? Number(asked[2]) : size - 1, size - 1);
  if (asked && (offset >= size || end < offset)) return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${size}` } });
  const object = await bucket.get(key, asked ? { range: { offset, length: end - offset + 1 } } : undefined);
  if (!object) return Response.json({ error: { code: 'not_found' } }, { status: 404 });
  if (asked) headers['Content-Range'] = `bytes ${offset}-${end}/${size}`;
  return new Response(object.body, { status: asked ? 206 : 200, headers: { ...headers, 'Content-Length': String(end - offset + 1) } });
}
