/* Git objects in one body, as the Store and shared projects both send them: a 20-byte raw SHA-1, a u32 big-endian length,
   then that many bytes of the loose object, for each. */
import { hexToBytes } from '@powermove/registry/git';

// Small objects are read this many at a time, whole, ahead of their turn: one after another, a release of many small
// files took a round trip each. Larger ones are streamed when their turn comes, so memory stays bounded.
const AHEAD = 6, SMALL_OBJECT = 256 * 1024;
export interface StoredObject {
  sha: string;
  size: number;
}
async function* frames(bucket: R2Bucket, stored: StoredObject[]) {
  const gone = (sha: string) => new Error(`object ${sha} disappeared`);
  const ahead = new Map<string, Promise<Uint8Array>>();
  for (const [i, { sha }] of stored.entries()) {
    for (const next of stored.slice(i, i + AHEAD)) {
      if (next.size <= SMALL_OBJECT && !ahead.has(next.sha)) {
        const read = bucket.get(`objects/${next.sha}`).then(async (object) => {
          if (!object) {
            throw gone(next.sha);
          }
          return new Uint8Array(await object.arrayBuffer());
        });
        // Reported when its turn comes; the stream may end before it does.
        read.catch(() => undefined);
        ahead.set(next.sha, read);
      }
    }
    const small = ahead.get(sha);
    if (small) {
      const bytes = await small;
      ahead.delete(sha);
      const frame = new Uint8Array(24 + bytes.byteLength);
      frame.set(hexToBytes(sha));
      new DataView(frame.buffer).setUint32(20, bytes.byteLength);
      frame.set(bytes, 24);
      yield frame;
      continue;
    }
    const object = await bucket.get(`objects/${sha}`);
    if (!object) {
      throw gone(sha);
    }
    const header = new Uint8Array(24);
    header.set(hexToBytes(sha));
    new DataView(header.buffer).setUint32(20, object.size);
    yield header;
    const reader = object.body.getReader();
    let read = 0;
    try {
      for (let next = await reader.read(); !next.done; next = await reader.read()) {
        const chunk: Uint8Array = next.value;
        read += chunk.byteLength;
        yield chunk;
      }
    } finally {
      // No-op after the body ends; releases the R2 body when the client goes away mid-object.
      await reader.cancel().catch(() => undefined);
    }
    if (read !== object.size) {
      throw new Error(`object ${sha} is ${read} bytes, not ${object.size}`);
    }
  }
}
export function objectFrames(bucket: R2Bucket, stored: StoredObject[]) {
  const source = frames(bucket, stored);
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      const next = await source.next();
      if (next.done) {
        controller.close();
      } else {
        controller.enqueue(next.value);
      }
    },
    async cancel() {
      await source.return(undefined);
    },
  });
}
