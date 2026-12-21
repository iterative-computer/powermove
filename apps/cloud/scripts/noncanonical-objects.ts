/* Lists the git objects the Store serves (rows of `objects`) whose stored bytes in R2 are not the canonical re-deflate
   upload writes now: stored before it did (no `stored` metadata), over the stored-object limit, unreadable by the
   strict decoder, or hashing to another sha. Read-only: one SELECT on the database and HEAD/GET on R2.

   DATABASE_URL=… R2_ENDPOINT=https://<account>.r2.cloudflarestorage.com R2_ACCESS_KEY_ID=… R2_SECRET_ACCESS_KEY=… \
     bun scripts/noncanonical-objects.ts [bucket, default powermove-objects]

   Prints `<sha>  <reason>` per object, then a count. Reasons: missing, too_large, bad_object, hash_mismatch,
   not_canonical (valid, but the bytes the uploader chose). */
import { S3Client } from 'bun';
import { asc, gt } from 'drizzle-orm';
import { decodeLoose, GitCodecError, hashObject } from '@powermove/registry/git';
import { REGISTRY_LIMITS, STORED_OBJECT_BYTES } from '@powermove/registry/limits';
import { localData } from '../src/db/client';
import { objects } from '../src/db/schema';
import { CANONICAL } from '../src/routes/objects';

const { DATABASE_URL, R2_ENDPOINT, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY } = process.env;
const [bucket = 'powermove-objects', ...extra] = process.argv.slice(2);
if (!DATABASE_URL || !R2_ENDPOINT || !R2_ACCESS_KEY_ID || !R2_SECRET_ACCESS_KEY || extra.length) {
  console.error('Usage: DATABASE_URL=… R2_ENDPOINT=… R2_ACCESS_KEY_ID=… R2_SECRET_ACCESS_KEY=… bun scripts/noncanonical-objects.ts [bucket]');
  process.exit(2);
}
const r2 = new S3Client({ endpoint: R2_ENDPOINT, accessKeyId: R2_ACCESS_KEY_ID, secretAccessKey: R2_SECRET_ACCESS_KEY, bucket, region: 'auto' });

async function problem(sha: string): Promise<string | null> {
  const key = `objects/${sha}`;
  // A presigned HEAD returns the object's custom metadata as `x-amz-meta-*`.
  const head = await fetch(r2.presign(key, { method: 'HEAD', expiresIn: 300 }), { method: 'HEAD' });
  if (head.status === 404) return 'missing';
  if (!head.ok) throw new Error(`HEAD ${key}: HTTP ${head.status}`);
  if (Number(head.headers.get('content-length')) > STORED_OBJECT_BYTES) return 'too_large';
  if (head.headers.get('x-amz-meta-stored') === CANONICAL) return null;
  try {
    const decoded = await decodeLoose(await r2.file(key).bytes(), REGISTRY_LIMITS.fileBytes + 64 * 1024);
    return await hashObject(decoded.type, decoded.body) === sha ? 'not_canonical' : 'hash_mismatch';
  } catch (error) {
    if (error instanceof GitCodecError) return 'bad_object';
    throw error;
  }
}

const data = localData(DATABASE_URL);
let found = 0, checked = 0, after = '';
try {
  while (true) {
    const page = await data.db.select({ sha: objects.sha }).from(objects).where(gt(objects.sha, after)).orderBy(asc(objects.sha)).limit(500);
    if (!page.length) break;
    let next = 0;
    await Promise.all(Array.from({ length: 8 }, async () => {
      while (next < page.length) {
        const { sha } = page[next++]!;
        const reason = await problem(sha);
        if (reason) { found++; console.log(`${sha}  ${reason}`); }
      }
    }));
    checked += page.length;
    after = page.at(-1)!.sha;
  }
  console.log(`${found} of ${checked} stored object(s) are not canonical (${bucket}).`);
} finally {
  await data.end();
}
