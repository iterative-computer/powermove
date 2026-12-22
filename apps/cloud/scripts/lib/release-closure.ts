/* Preflight and repair for the Store's git objects, run before GC relies on them (scripts/release-closure.ts).

   Releases: every release's `release_objects` rows must hold its whole closure (its commit, every tree its file
   inventory makes, every blob), as GC counts only those reachable and `/objects` serves only a whole closure. A
   missing reference to an object still stored is re-added; a missing tree is rebuilt from the inventory and a missing
   blob read from the release's archive (checked by its hash), then stored as upload stores it. A release with no rows
   (stored before its objects were) is reported and left to its archive.

   Objects: every stored object must be the canonical re-deflate upload writes now; one that decodes to its sha is
   rewritten canonical. Nothing changes without `apply`. */
import { and, asc, eq, gt, inArray } from 'drizzle-orm';
import { decodeLoose, encodeLoose, GitCodecError, hashObject, sha256Hex, type GitObjectType } from '@powermove/registry/git';
import { REGISTRY_LIMITS, STORED_OBJECT_BYTES } from '@powermove/registry/limits';
import { SnapshotError, treesOf } from '@powermove/registry/snapshot';
import { readTarGz } from '@powermove/registry/tar';
import type { Data } from '../../src/db/client';
import { objects, releaseObjects, releases } from '../../src/db/schema';
import { CANONICAL } from '../../src/routes/objects';

/** The R2 calls this needs: a Worker binding, or the S3 adapter the script makes. */
export interface Bucket {
  head(key: string): Promise<{ size: number; customMetadata?: Record<string, string> } | null>;
  get(key: string): Promise<{ arrayBuffer(): Promise<ArrayBuffer> } | null>;
  put(key: string, value: Uint8Array, options: { customMetadata: Record<string, string> }): Promise<unknown>;
}
export type Problem =
  /** A release with no `release_objects` rows: served from its archive. */
  | 'unindexed'
  /** A release whose file inventory doesn't make its recorded tree. */
  | 'tree_mismatch'
  /** An object of a release's closure, stored, that the release doesn't reference. */
  | 'missing_ref'
  /** An object of a release's closure that isn't stored, rebuilt from the inventory or the archive. */
  | 'missing_object'
  /** An object of a release's closure that is neither stored nor rebuildable (a commit, a blob its archive lacks). */
  | 'unrecoverable'
  /** A stored object that decodes to its sha but isn't the canonical re-deflate. */
  | 'not_canonical'
  | 'bad_object' | 'hash_mismatch' | 'too_large';
export interface Finding { problem: Problem; sha: string; release?: string; repaired: boolean }

const encoder = new TextEncoder();
const key = (sha: string) => `objects/${sha}`;

/** What upload stores for an object: its canonical bytes, its `objects` row and its R2 metadata. */
async function stored(type: GitObjectType, body: Uint8Array) {
  const header = encoder.encode(`${type} ${body.length}\0`);
  const raw = new Uint8Array(header.length + body.length);
  raw.set(header);
  raw.set(body, header.length);
  const sha256 = await sha256Hex(raw);
  return {
    bytes: await encodeLoose(type, body),
    row: { type, size: body.length, sha256 },
    meta: { type, size: String(body.length), sha256, stored: CANONICAL },
  };
}

/** Stores `body` as upload would and makes its `objects` row live, unless GC is already deleting it. */
async function restore(data: Data, bucket: Bucket, sha: string, type: GitObjectType, body: Uint8Array): Promise<boolean> {
  const object = await stored(type, body);
  return data.tx(async (tx) => {
    const [row] = await tx.select().from(objects).where(eq(objects.sha, sha)).for('update').limit(1);
    if (row?.gcState === 'deleting') return false;
    await bucket.put(key(sha), object.bytes, { customMetadata: object.meta });
    if (row) await tx.update(objects).set({ gcState: 'live', lastSeenAt: new Date() }).where(eq(objects.sha, sha));
    else await tx.insert(objects).values({ sha, ...object.row, gcState: 'live' });
    return true;
  });
}

/** Adds a release's reference to a stored object, which keeps it from GC; refused while GC is deleting it. */
async function reference(data: Data, releaseId: string, sha: string): Promise<boolean> {
  return data.tx(async (tx) => {
    const [row] = await tx.select({ gcState: objects.gcState }).from(objects).where(eq(objects.sha, sha)).for('update').limit(1);
    if (!row || row.gcState === 'deleting') return false;
    await tx.update(objects).set({ gcState: 'live', lastSeenAt: new Date() }).where(eq(objects.sha, sha));
    await tx.insert(releaseObjects).values({ releaseId, sha }).onConflictDoNothing();
    return true;
  });
}

type Release = typeof releases.$inferSelect;
async function archiveFiles(tars: Bucket, release: Release): Promise<Map<string, Uint8Array>> {
  const object = await tars.get(release.tarKey);
  const bytes = object && new Uint8Array(await object.arrayBuffer());
  if (!bytes || await sha256Hex(bytes) !== release.tarSha256) return new Map();
  return new Map((await readTarGz(bytes)).map((file) => [file.path, file.bytes]));
}

async function checkRelease(data: Data, buckets: { objects: Bucket; tars: Bucket }, release: Release, apply: boolean, report: (f: Finding) => void) {
  const rows = await data.db.select({ sha: releaseObjects.sha }).from(releaseObjects).where(eq(releaseObjects.releaseId, release.id));
  const found = (problem: Problem, sha: string, repaired = false) => report({ problem, sha, release: release.id, repaired });
  if (!rows.length) return found('unindexed', release.treeSha);
  let built;
  try {
    built = await treesOf(release.files);
  } catch (error) {
    if (error instanceof SnapshotError) return found('tree_mismatch', release.treeSha);
    throw error;
  }
  if (built.treeSha !== release.treeSha) return found('tree_mismatch', release.treeSha);
  const have = new Set(rows.map((row) => row.sha));
  const want = new Map<string, { type: GitObjectType; body?: Uint8Array; path?: string }>([[release.commitSha, { type: 'commit' }]]);
  for (const tree of built.trees) want.set(tree.sha, { type: 'tree', body: tree.body });
  for (const file of release.files) if (!want.has(file.sha)) want.set(file.sha, { type: 'blob', path: file.path });
  const missing = [...want].filter(([sha]) => !have.has(sha));
  if (!missing.length) return;
  const known = new Map((await data.db.select().from(objects).where(inArray(objects.sha, missing.map(([sha]) => sha)))).map((row) => [row.sha, row]));
  let archive: Map<string, Uint8Array> | undefined;
  for (const [sha, object] of missing) {
    const row = known.get(sha);
    if (row && row.type === object.type && row.gcState !== 'deleting' && await buckets.objects.head(key(sha))) {
      found('missing_ref', sha, apply && await reference(data, release.id, sha));
      continue;
    }
    let body = object.body;
    if (object.path) body = (archive ??= await archiveFiles(buckets.tars, release)).get(object.path);
    if (!body || await hashObject(object.type, body) !== sha) {
      found('unrecoverable', sha);
      continue;
    }
    found('missing_object', sha, apply && await restore(data, buckets.objects, sha, object.type, body) && await reference(data, release.id, sha));
  }
}

async function checkObject(data: Data, bucket: Bucket, row: typeof objects.$inferSelect, apply: boolean, report: (f: Finding) => void) {
  const found = (problem: Problem, repaired = false) => report({ problem, sha: row.sha, repaired });
  const head = await bucket.head(key(row.sha));
  if (!head) return found('missing_object');
  if (head.size > STORED_OBJECT_BYTES) return found('too_large');
  if (head.customMetadata?.stored === CANONICAL) return;
  const object = await bucket.get(key(row.sha));
  if (!object) return found('missing_object');
  let decoded;
  try {
    decoded = await decodeLoose(new Uint8Array(await object.arrayBuffer()), REGISTRY_LIMITS.fileBytes + 64 * 1024);
  } catch (error) {
    if (error instanceof GitCodecError) return found('bad_object');
    throw error;
  }
  if (await hashObject(decoded.type, decoded.body) !== row.sha || decoded.type !== row.type) return found('hash_mismatch');
  found('not_canonical', apply && await restore(data, bucket, row.sha, decoded.type, decoded.body));
}

/** Checks every release's closure, then every stored object; repairs what it can when `apply`. */
export async function releaseClosure(data: Data, buckets: { objects: Bucket; tars: Bucket }, apply: boolean, report: (f: Finding) => void) {
  let releasesChecked = 0, objectsChecked = 0;
  for (let after = '00000000-0000-0000-0000-000000000000'; ;) {
    const page = await data.db.select().from(releases).where(gt(releases.id, after)).orderBy(asc(releases.id)).limit(100);
    if (!page.length) break;
    for (const release of page) await checkRelease(data, buckets, release, apply, report);
    releasesChecked += page.length;
    after = page.at(-1)!.id;
  }
  for (let after = ''; ;) {
    const page = await data.db.select().from(objects).where(and(gt(objects.sha, after), eq(objects.gcState, 'live'))).orderBy(asc(objects.sha)).limit(500);
    if (!page.length) break;
    let next = 0;
    await Promise.all(Array.from({ length: 8 }, async () => {
      while (next < page.length) await checkObject(data, buckets.objects, page[next++]!, apply, report);
    }));
    objectsChecked += page.length;
    after = page.at(-1)!.sha;
  }
  return { releases: releasesChecked, objects: objectsChecked };
}
