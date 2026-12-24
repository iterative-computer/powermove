/* Git objects of shared projects and their extensions, from a request's bytes to the store. What a workspace holds
   (`workspace_objects`) is recorded last, when the bytes are stored and what they name is known, so a push has only the
   database to ask. The object store itself is the Store's: one copy of an object for everyone, under its hash. */
import { sql } from 'drizzle-orm';
import { decodeLoose, encodeLoose, GitCodecError, sha256Hex, type GitObjectType, type InflateMeter } from '@powermove/registry/git';
import { SYNC_LIMITS } from '@powermove/registry/wire';
import { Sha1 } from '@powermove/registry/sha1';
import { Sha256 } from '@powermove/registry/sha256';
import type { Place } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { admit, coming, leaseEnd } from '../storage';
import { syncError } from '../v2-error';
import { readable } from './closure';
import { linksOf, UnsafeName, type Links } from './links';

/** R2 metadata of an object stored as this server's re-deflate; `scripts/release-closure.ts` finds (and with `--apply` rewrites) those without it. */
export const CANONICAL = 'canonical-v1';
export type Rejection = 'hash_mismatch' | 'bad_object' | 'bad_tree' | 'too_large' | 'object_conflict' | 'try_again';
/** An object read and checked, not stored yet. `size` is its content's, `stored` what the bucket gets. */
export interface ReadObject { sha: string; type: GitObjectType; size: number; sha256: string; stored: Uint8Array | Blob; links: Links | null }

/** The object's one header and content, as Git hashes them. */
export function whole(type: GitObjectType, body: Uint8Array): Uint8Array {
  return joined([new TextEncoder().encode(`${type} ${body.length}\0`), body]);
}

/** Reads one loose object named `sha`, or says why it can't be taken. Every inflated byte counts in `meter`. */
export async function readObject(sha: string, bytes: Uint8Array, meter: InflateMeter): Promise<ReadObject | Rejection> {
  try {
    const { type, body } = await decodeLoose(bytes, SYNC_LIMITS.objectBytes + 64, meter);
    if (body.length > SYNC_LIMITS.objectBytes) return 'too_large';
    const content = whole(type, body), hash = new Sha1().update(content);
    if (hash.digest() !== sha) return 'hash_mismatch';
    if (hash.collision) return 'object_conflict';
    // What is stored, and what a fetch serves, is this server's re-deflate: never the bytes the client chose.
    return { sha, type, size: body.length, sha256: await sha256Hex(content), stored: await encodeLoose(type, body), links: linksOf(type, body) };
  } catch (error) {
    if (error instanceof UnsafeName) return 'bad_tree';
    if (error instanceof GitCodecError) return error.code === 'too_large' ? 'too_large' : 'bad_object';
    throw error;
  }
}

/** A commit or tree, or a JSON file that may name others, is read whole up to here. */
const READ_BYTES = 8 * 1024 * 1024;
/** Reads an object too large for a request of many. It is inflated, hashed and deflated again as it streams, since a
    Worker can't hold it twice. */
export async function readLarge(sha: string, source: ReadableStream<Uint8Array>): Promise<ReadObject | Rejection> {
  const deflate = new CompressionStream('deflate'), writer = deflate.writable.getWriter(), stored = new Response(deflate.readable).blob();
  stored.catch(() => undefined);
  try {
    const sha1 = new Sha1(), sha256 = new Sha256(), kept: Uint8Array[] = [];
    let head = new Uint8Array(), type: GitObjectType | undefined, size = 0, read = 0;
    for await (let chunk of chunksOf(source.pipeThrough(new DecompressionStream('deflate') as ReadableWritablePair<Uint8Array, Uint8Array>))) {
      sha1.update(chunk); sha256.update(chunk);
      await writer.write(chunk as BufferSource);
      if (!type) {
        head = joined([head, chunk]);
        const nul = head.indexOf(0), match = nul >= 0 && /^(blob|tree|commit) (0|[1-9][0-9]*)$/.exec(new TextDecoder().decode(head.subarray(0, nul)));
        if (!match) { if (nul < 0 && head.length < 32) continue; return 'bad_object'; }
        type = match[1] as GitObjectType; size = Number(match[2]); chunk = head.subarray(nul + 1);
        if (size > SYNC_LIMITS.largeObjectBytes || (type !== 'blob' && size > READ_BYTES)) return 'too_large';
      }
      read += chunk.length;
      if (read > size) return 'bad_object';
      if (size <= READ_BYTES) kept.push(chunk);
    }
    if (!type || read !== size) return 'bad_object';
    await writer.close();
    if (sha1.digest() !== sha) return 'hash_mismatch';
    if (sha1.collision) return 'object_conflict';
    return { sha, type, size, sha256: sha256.digest(), stored: await stored, links: size <= READ_BYTES ? linksOf(type, joined(kept)) : null };
  } catch (error) {
    return error instanceof UnsafeName ? 'bad_tree' : 'bad_object';
  } finally { await writer.abort().catch(() => undefined); }
}

function joined(parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) { out.set(part, at); at += part.length; }
  return out;
}

export async function* chunksOf(stream: ReadableStream<Uint8Array>): AsyncGenerator<Uint8Array> {
  const reader = stream.getReader();
  try {
    for (let next = await reader.read(); !next.done; next = await reader.read()) yield next.value;
  } finally { await reader.cancel().catch(() => undefined); }
}

/** Of `shas`, what the caller must send. What needn't be sent is kept for another day. */
export async function missingObjects(db: Db, access: Place, shas: string[]): Promise<string[]> {
  const missing = rowsOf<{ sha: string }>(await db.execute(sql`select distinct n.sha from jsonb_array_elements_text(${JSON.stringify(shas)}::jsonb) n(sha) where not ${readable(access, sql`n.sha`)}`)).map((row) => row.sha);
  const left = new Set(missing), kept = shas.filter((sha) => !left.has(sha));
  if (kept.length) {
    await db.execute(sql`update workspace_objects set leased_until = ${leaseEnd} where workspace_id = ${access.workspaceId}::uuid and leased_until is not null and sha in ${list(kept)}`);
    if (access.as === 'guest') await db.execute(sql`update project_objects set leased_until = ${leaseEnd} where project_id = ${access.projectId}::uuid and leased_until is not null and sha in ${list(kept)}`);
  }
  return missing;
}

/** The most a workspace's edits, history and extensions may come to. */
const OBJECT_BYTES = 5e9;
/** At most this many bucket writes at once: a Worker has six connections. */
const AT_ONCE = 6;
/** Runs `work` on every item, a few at a time. The first failure stops it. */
export async function each<T>(items: readonly T[], work: (item: T) => Promise<void>): Promise<void> {
  let next = 0;
  await Promise.all(Array.from({ length: Math.min(AT_ONCE, items.length) }, async () => { while (next < items.length) await work(items[next++]!); }));
}

/** Stores objects for a project's workspace, kept for a day unless a push wants them. `upload`: the one they came in, which
    counts until they do. */
export async function storeObjects(data: Data, bucket: R2Bucket, access: Place, userId: string, objects: ReadObject[], upload?: { id: string; size: number }): Promise<{ stored: string[]; rejected: { sha: string; code: Rejection }[] }> {
  const unique = [...new Map(objects.map((object) => [object.sha, object])).values()];
  if (!unique.length) return { stored: [], rejected: [] };
  const { db } = data, length = (object: ReadObject) => object.stored instanceof Blob ? object.stored.size : object.stored.length;
  // Refused before anything is written when it can't fit; asked again, for certain, when it is recorded.
  const added = async (tx: Db, some: ReadObject[]) => {
    const held = new Map(rowsOf<{ sha: string; dropped: boolean }>(await tx.execute(sql`select sha, dropped_at is not null as dropped from workspace_objects where workspace_id = ${access.workspaceId}::uuid and sha in ${list(some.map((o) => o.sha))}`)).map((row) => [row.sha, row.dropped]));
    return coming(some, ({ sha }) => held.get(sha), length);
  };
  await data.tx(async (tx) => { const { bytes, back } = await added(tx, unique); await admit(tx, access, userId, { bytes: bytes - (upload?.size ?? 0), back }); });
  // The row comes before the bytes, so cleanup knows of everything in the bucket. A referenced object has its bytes.
  const known = new Map(rowsOf<{ sha: string; type: string; size: number; sha256: string; gc_state: string; kept: boolean }>(await db.execute(sql`
    insert into objects (sha, type, size, sha256) select r.sha, r.type, r.size, r.sha256 from ${rows(unique.map(({ sha, type, size, sha256 }) => ({ sha, type, size, sha256 })), 'sha text, type text, size int, sha256 text')} order by r.sha
    on conflict (sha) do update set last_seen_at = now(), gc_state = case objects.gc_state when 'deleting' then 'deleting' else 'live' end::object_gc_state
    returning sha, type, size, sha256, gc_state, exists (select 1 from workspace_objects w where w.sha = objects.sha) as kept`)).map((row) => [row.sha, row]));
  const rejected: { sha: string; code: Rejection }[] = [], good: ReadObject[] = [];
  await each(unique, async (object) => {
    const row = known.get(object.sha);
    let code: Rejection | null = !row || row.gc_state === 'deleting' ? 'try_again'
      : row.type !== object.type || Number(row.size) !== object.size || row.sha256 !== object.sha256 ? 'object_conflict' : null;
    if (!code && !row!.kept) {
      const metadata = { type: object.type, size: String(object.size), sha256: object.sha256, stored: CANONICAL }, key = `objects/${object.sha}`;
      if (!await bucket.put(key, object.stored, { onlyIf: { etagDoesNotMatch: '*' }, customMetadata: metadata })) {
        const there = (await bucket.head(key))?.customMetadata;
        if (there?.type !== metadata.type || there.size !== metadata.size || there.sha256 !== metadata.sha256) code = 'object_conflict';
      }
    }
    if (code === 'object_conflict') console.warn('object_conflict', { sha: object.sha, type: object.type, size: object.size, sha256: object.sha256 });
    if (code) rejected.push({ sha: object.sha, code });
    else good.push(object);
  });
  if (!good.length) return { stored: [], rejected };
  const stored = await data.tx(async (tx) => {
    if (upload) await tx.execute(sql`update uploads set size = 0 where id = ${upload.id}::uuid`);
    const more = await added(tx, good);
    await admit(tx, access, userId, more);
    // They stay when a plan ends, so there is an end to them: far past what edits and extensions come to.
    const [{ kept: all }] = rowsOf<{ kept: string }>(await tx.execute(sql`select coalesce(sum(size), 0) as kept from workspace_objects where workspace_id = ${access.workspaceId}::uuid`)) as [{ kept: string }];
    if (more.bytes > 0 && Number(all) + more.bytes > OBJECT_BYTES) throw syncError({ code: 'storage_full', used: access.as === 'guest' ? 0 : Number(all), limit: access.as === 'guest' ? 0 : OBJECT_BYTES, needed: more.bytes });
    // Locked: cleanup can't take one between here and the row that keeps it.
    const live = new Set(rowsOf<{ sha: string }>(await tx.execute(sql`select sha from objects where sha in ${list(good.map((o) => o.sha))} and gc_state <> 'deleting' order by sha for share`)).map((row) => row.sha));
    const kept = good.filter((object) => live.has(object.sha));
    rejected.push(...good.filter((object) => !live.has(object.sha)).map(({ sha }) => ({ sha, code: 'try_again' as const })));
    const linked = kept.filter((object) => object.links).map(({ sha, links }) => ({ sha, ...links }));
    await tx.execute(sql`insert into object_links (sha, tree, parents, folders, files, media, facts)
      select r.sha, r.tree, r.parents, r.folders, r.files, r.media, nullif(r.facts, 'null'::jsonb) from ${rows(linked, 'sha text, tree text, parents text[], folders text[], files text[], media text[], facts jsonb')} on conflict do nothing`);
    const guest = access.as === 'guest';
    await tx.execute(sql`insert into workspace_objects (workspace_id, sha, size, added_by, by_guest, leased_until)
      select ${access.workspaceId}::uuid, r.sha, r.size, ${userId}, ${guest}, ${leaseEnd} from ${rows(kept.map((o) => ({ sha: o.sha, size: length(o) })), 'sha text, size int')} order by r.sha
      on conflict (workspace_id, sha) do update set dropped_at = null,
        leased_until = case when workspace_objects.leased_until is null and workspace_objects.dropped_at is null then null else excluded.leased_until end`);
    if (guest) {
      await tx.execute(sql`insert into project_objects (project_id, sha, leased_until) select ${access.projectId}::uuid, r.sha, ${leaseEnd} from ${rows(kept.map(({ sha }) => ({ sha })), 'sha text')} order by r.sha
        on conflict (project_id, sha) do update set leased_until = case when project_objects.leased_until is null then null else excluded.leased_until end`);
    }
    return kept.map(({ sha }) => sha);
  });
  return { stored, rejected };
}
