/* Preflight, and on request repair, of the Store's git objects before GC relies on them (lib/release-closure.ts):
   every release references its whole closure, and every stored object is the canonical re-deflate upload writes.
   Read-only unless `--apply`: then it re-adds missing references, rebuilds missing trees and blobs and rewrites
   non-canonical objects. Run it read-only first and read what it prints.

   DATABASE_URL=… R2_ENDPOINT=https://<account>.r2.cloudflarestorage.com R2_ACCESS_KEY_ID=… R2_SECRET_ACCESS_KEY=… \
     bun scripts/release-closure.ts [--apply] [--objects-bucket powermove-objects] [--tars-bucket powermove-tars]

   Prints `<problem>  <sha>  [release <id>]  [repaired]` per finding, then counts. Problems: unindexed (served from its
   archive), tree_mismatch, missing_ref, missing_object, unrecoverable, not_canonical, bad_object, hash_mismatch,
   too_large. Exits 1 when anything is left to repair. */
import { S3Client } from 'bun';
import { parseArgs } from 'node:util';
import { localData } from '../src/db/client';
import { checkBucket, database } from './lib/environment';
import { releaseClosure, type Bucket, type Finding } from './lib/release-closure';

const { values, positionals } = parseArgs({
  options: { apply: { type: 'boolean', default: false }, 'objects-bucket': { type: 'string', default: 'powermove-objects' }, 'tars-bucket': { type: 'string', default: 'powermove-tars' } },
  allowPositionals: true,
});
const DATABASE_URL = await database(), { R2_ENDPOINT, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY } = process.env;
if (!DATABASE_URL || !R2_ENDPOINT || !R2_ACCESS_KEY_ID || !R2_SECRET_ACCESS_KEY || positionals.length) {
  console.error('Usage: DATABASE_URL=… R2_ENDPOINT=… R2_ACCESS_KEY_ID=… R2_SECRET_ACCESS_KEY=… bun scripts/release-closure.ts [--apply] [--objects-bucket name] [--tars-bucket name]');
  process.exit(2);
}

const hex = (bytes: ArrayBuffer) => Array.from(new Uint8Array(bytes), (b) => b.toString(16).padStart(2, '0')).join('');
const sha256 = async (bytes: Uint8Array | string) => hex(await crypto.subtle.digest('SHA-256', typeof bytes === 'string' ? new TextEncoder().encode(bytes) : new Uint8Array(bytes)));
const hmac = async (secret: ArrayBuffer, text: string) =>
  crypto.subtle.sign('HMAC', await crypto.subtle.importKey('raw', secret, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']), new TextEncoder().encode(text));

/** R2 over its S3 API. Writes are signed here (AWS SigV4) because they carry the metadata upload writes. */
function bucket(name: string): Bucket {
  const client = new S3Client({ endpoint: R2_ENDPOINT, accessKeyId: R2_ACCESS_KEY_ID, secretAccessKey: R2_SECRET_ACCESS_KEY, bucket: name, region: 'auto' });
  return {
    async head(key) {
      // A presigned HEAD returns custom metadata as `x-amz-meta-*`.
      const response = await fetch(client.presign(key, { method: 'HEAD', expiresIn: 300 }), { method: 'HEAD' });
      if (response.status === 404) return null;
      if (!response.ok) throw new Error(`HEAD ${name}/${key}: HTTP ${response.status}`);
      const customMetadata: Record<string, string> = {};
      response.headers.forEach((value, header) => { if (header.startsWith('x-amz-meta-')) customMetadata[header.slice(11)] = value; });
      return { size: Number(response.headers.get('content-length')), customMetadata };
    },
    async get(key) {
      const file = client.file(key);
      return (await file.exists()) ? { arrayBuffer: () => file.arrayBuffer() } : null;
    },
    async put(key, value, { customMetadata }) {
      const url = new URL(`${R2_ENDPOINT!.replace(/\/$/, '')}/${name}/${key.split('/').map(encodeURIComponent).join('/')}`);
      const date = new Date().toISOString().replace(/[-:]|\.\d{3}/g, ''), day = date.slice(0, 8), scope = `${day}/auto/s3/aws4_request`;
      const headers: Record<string, string> = { host: url.host, 'x-amz-content-sha256': await sha256(value), 'x-amz-date': date };
      for (const [k, v] of Object.entries(customMetadata)) headers[`x-amz-meta-${k.toLowerCase()}`] = v;
      const names = Object.keys(headers).sort();
      const canonical = ['PUT', url.pathname, '', ...names.map((h) => `${h}:${headers[h]!.trim()}`), '', names.join(';'), headers['x-amz-content-sha256']].join('\n');
      let signing = new TextEncoder().encode(`AWS4${R2_SECRET_ACCESS_KEY}`).buffer as ArrayBuffer;
      for (const part of [day, 'auto', 's3', 'aws4_request']) signing = await hmac(signing, part);
      const signature = hex(await hmac(signing, ['AWS4-HMAC-SHA256', date, scope, await sha256(canonical)].join('\n')));
      const { host: _, ...sent } = headers;
      const response = await fetch(url, {
        method: 'PUT', body: new Uint8Array(value),
        headers: { ...sent, authorization: `AWS4-HMAC-SHA256 Credential=${R2_ACCESS_KEY_ID}/${scope}, SignedHeaders=${names.join(';')}, Signature=${signature}` },
      });
      if (!response.ok) throw new Error(`PUT ${name}/${key}: HTTP ${response.status} ${await response.text()}`);
    },
  };
}

for (const name of [values['objects-bucket']!, values['tars-bucket']!]) await checkBucket(name, new S3Client({ endpoint: R2_ENDPOINT, accessKeyId: R2_ACCESS_KEY_ID, secretAccessKey: R2_SECRET_ACCESS_KEY, bucket: name, region: 'auto' }));
const data = localData(DATABASE_URL);
const findings: Finding[] = [];
try {
  const checked = await releaseClosure(data, { objects: bucket(values['objects-bucket']!), tars: bucket(values['tars-bucket']!) }, values.apply!, (finding) => {
    findings.push(finding);
    console.log([finding.problem, finding.sha, finding.release ? `release ${finding.release}` : '', finding.repaired ? 'repaired' : ''].filter(Boolean).join('  '));
  });
  const left = findings.filter((f) => !f.repaired && f.problem !== 'unindexed').length;
  console.log(`${checked.releases} release(s) and ${checked.objects} object(s) checked: ${findings.length} finding(s), ${findings.filter((f) => f.repaired).length} repaired, ${left} left${values.apply ? '' : ' (read-only: pass --apply to repair)'}.`);
  process.exitCode = left ? 1 : 0;
} finally {
  await data.end();
}
