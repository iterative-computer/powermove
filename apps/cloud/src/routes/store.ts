import { Hono } from 'hono';
import { and, asc, desc, eq, gt, ilike, inArray, isNotNull, isNull, lt, lte, or, sql } from 'drizzle-orm';
import { ApiError, Category, clientApi, type ProfileDto, Store } from '@powermove/registry/wire';
import { EXTENSION_API_VERSION } from '@powermove/registry/manifest';
import { base64url } from '../base64url';
import { clientIp, enforce, rateLimited } from '../abuse';
import { decodeLoose, hashObject, hexToBytes, sha256Hex } from '@powermove/registry/git';
import { diffTrees } from '@powermove/registry/diff';
import { normalizePath, SnapshotError, treesOf } from '@powermove/registry/snapshot';
import { readTarGz } from '@powermove/registry/tar';
import { REGISTRY_LIMITS, STORED_OBJECT_BYTES } from '@powermove/registry/limits';
import type { Context } from 'hono';
import type { Env } from '../env';
import type { Db } from '../db/client';
import { extensions, featured, objects, publishers, refs, releaseObjects, releases, repos } from '../db/schema';
import { latestColumns, lineageFor, lineagesFor, releaseColumns, toDetail, toListing, toPublisher, toRelease } from '../dto';
import { canBrowse, canReadFiles, canViewDetail, updateOffered, type Viewer } from '../lifecycle';
type Release = typeof releases.$inferSelect;
type ListingRow = Awaited<ReturnType<typeof listingQuery>>[number];
/** A shelf of the Store's front page shows this many listings. */
const SHELF = 12;
/** A publisher's page lists at most this many extensions, most installed first. */
const PROFILE_LISTINGS = 200;
/** and this many of their releases, newest first. */
const PROFILE_RELEASES = 8;
/** The detail page lists at most this many releases, newest first. */
const DETAIL_RELEASES = 200;
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const bad = () => new ApiError({ error: 'bad_request' });
const missing = () => new ApiError({ error: 'not_found' });
function decision(value: ReturnType<typeof canReadFiles>) {
  if (value === 'ok') {
    return;
  }
  if (value === 'not_found') {
    throw missing();
  }
  throw new ApiError({
    error: 'gone',
    reason: value === 'gone_removed' ? 'removed' : value === 'gone_tombstoned' ? 'tombstoned' : 'yanked',
  });
}
/**
 * Remembers at the edge that a release is gone, so asking again signed out never reaches the database: apps already out
 * there ask about an installed release that was removed every 10 minutes, which kept the database awake all day. One put
 * back may read as gone for up to `GONE_SECONDS`.
 */
const GONE_SECONDS = 6 * 60 * 60;
async function rememberGone<T>(c: Context<Env>, releaseId: string, read: () => Promise<T>): Promise<T> {
  const edge = c.var.session ? undefined : (globalThis.caches as { default?: Cache } | undefined)?.default;
  const key = new URL(`/gone/releases/${releaseId.toLowerCase()}`, c.req.url).href;
  const known = await edge?.match(key);
  if (known) {
    throw new ApiError(await known.json());
  }
  try {
    return await read();
  } catch (error) {
    if (edge && error instanceof ApiError && error.body.error === 'gone') {
      await edge.put(key, Response.json(error.body, { headers: { 'Cache-Control': `public, max-age=${GONE_SECONDS}` } }));
    }
    throw error;
  }
}
async function viewer(c: Context<Env>): Promise<Viewer> {
  const session = c.var.session;
  if (!session) {
    return { publisherId: null, admin: false };
  }
  const [publisher] = await c.var.data.db.select({ id: publishers.id }).from(publishers).where(
    eq(publishers.userId, session.userId),
  ).limit(1);
  return { publisherId: publisher?.id ?? null, admin: false };
}
/**
 * Listings with `latest` the newest release an app running `api` can install (null: none), as its summary columns:
 * a catalog read never loads a release's manifest or file inventory.
 */
export function listingQuery(db: Db, api: number) {
  return db.select({ repo: repos, extension: extensions, owner: publishers, latest: latestColumns })
    .from(repos).innerJoin(extensions, eq(extensions.repoId, repos.id))
    .innerJoin(publishers, eq(publishers.id, repos.ownerId))
    .leftJoin(releases, compatibleLatest(api));
}
/** The newest release that is not yanked and needs no newer extension API than `api`. */
function compatibleLatest(api: number) {
  return sql`${releases.id} = (
    select r.id from releases r where r.repo_id = ${repos.id} and r.yanked_at is null and r.api_version <= ${api}
    order by r.published_at desc, r.id desc limit 1
  )`;
}
/** True when a repo has releases but none an app running `api` can run: it is hidden from that app. */
export async function onlyNewer(db: Db, repoId: string, api: number) {
  const [row] = await db.select({
    newer: sql<boolean>`bool_and(${releases.apiVersion} > ${api})`,
  }).from(releases).where(eq(releases.repoId, repoId));
  return row?.newer === true;
}
/** The rows as listings, in order; their fork lineage is one query for all of them. */
async function listings(db: Db, rows: ListingRow[]) {
  const lineage = await lineagesFor(db, rows.map((row) => row.repo));
  return rows.map((row) => toListing(row.repo, row.extension, row.owner, row.latest, lineage.get(row.repo.id) ?? null));
}
// JS Dates have millisecond precision; sort and seek on that same precision.
const newTime = sql<Date>`date_trunc('milliseconds', ${repos.updatedAt})`;
/** Listings an app is offered: public, and with a release it can run (`listingQuery`'s `latest`). */
function browseFilter() {
  return and(
    eq(repos.visibility, 'public'),
    eq(repos.moderation, 'none'),
    sql`${repos.tombstonedAt} is null`,
    isNotNull(releases.id),
  );
}
/** The app's extension API (`api` query, `clientApi`); an app that sends none predates apiVersion 4. */
export function apiOf(c: Context<Env>) {
  const api = clientApi(c.req.query('api'));
  if (api === null) {
    throw new ApiError({ error: 'bad_request', detail: 'invalid api' });
  }
  return api;
}
function encodeCursor(value: string | number, id: string) {
  return base64url(new TextEncoder().encode(JSON.stringify([value, id])));
}
function decodeCursor(raw: string, sort: 'new' | 'installs' | 'name'): [
  string | number,
  string,
] {
  try {
    if (!/^[A-Za-z0-9_-]+$/.test(raw)) {
      throw bad();
    }
    const parsed: unknown = JSON.parse(
      new TextDecoder('utf-8', { fatal: true }).decode(
        Uint8Array.from(atob(raw.replace(/-/g, '+').replace(/_/g, '/')), (char) => char.charCodeAt(0)),
      ),
    );
    if (!Array.isArray(parsed) || parsed.length !== 2 || typeof parsed[1] !== 'string' || !uuid.test(parsed[1])) {
      throw bad();
    }
    if (sort === 'installs' ? !Number.isSafeInteger(parsed[0]) || parsed[0] < 0 : typeof parsed[0] !== 'string') {
      throw bad();
    }
    if (sort === 'new' && Number.isNaN(Date.parse(parsed[0] as string))) {
      throw bad();
    }
    return [parsed[0] as string | number, parsed[1]];
  } catch {
    throw bad();
  }
}
async function coordinate(db: Db, handle: string, slug: string, v: Viewer, api: number = EXTENSION_API_VERSION) {
  const [row] = await listingQuery(db, api).where(and(eq(publishers.handle, handle), eq(repos.slug, slug))).limit(1);
  if (!row) {
    throw missing();
  }
  decision(canViewDetail(row.repo, v));
  return row;
}
/** A release read directly, by id or version: one that needs a newer extension API than the app's `api` is not there for it. */
async function releaseById(db: Db, id: string, v: Viewer, api: number) {
  const [row] = await db.select({ repo: repos, release: releases, owner: publishers })
    .from(releases).innerJoin(repos, eq(repos.id, releases.repoId))
    .innerJoin(publishers, eq(publishers.id, repos.ownerId)).where(eq(releases.id, id)).limit(1);
  if (!row || row.release.apiVersion > api) {
    throw missing();
  }
  decision(canReadFiles(row.repo, row.release, v));
  return row;
}
async function coordinateRelease(db: Db, handle: string, slug: string, version: string, v: Viewer, api: number) {
  const row = await coordinate(db, handle, slug, v);
  const [release] = await db.select().from(releases).where(
    and(eq(releases.repoId, row.repo.id), eq(releases.version, version)),
  ).limit(1);
  if (!release || release.apiVersion > api) {
    throw missing();
  }
  decision(canReadFiles(row.repo, release, v));
  return { ...row, release };
}
/**
 * Bytes named by their hash (`etag`) behind a mutable decision (moderation, a yank): every use is revalidated, so a
 * withdrawal holds at once, and a revalidation that still may read them is a 304 without the body.
 */
function immutableBytes(c: Context<Env>, etag: string, ownerOnly: boolean, headers: Record<string, string>, body: () => BodyInit | Promise<BodyInit>) {
  if (ownerOnly) {
    return (async () => new Response(await body(), { headers: { ...headers, 'Cache-Control': 'private, no-store' } }))();
  }
  const cache = { 'Cache-Control': 'public, no-cache', 'ETag': `"${etag}"` };
  if (c.req.header('If-None-Match')?.split(',').some((tag) => tag.trim().replace(/^W\//, '') === cache.ETag)) {
    return Promise.resolve(new Response(null, { status: 304, headers: cache }));
  }
  return (async () => new Response(await body(), { headers: { ...headers, ...cache } }))();
}
function tree(release: Release) {
  return { treeSha: release.treeSha, files: release.files };
}
async function tar(c: Context<Env>, release: Release, slug: string, ownerOnly: boolean) {
  return immutableBytes(c, release.tarSha256, ownerOnly, {
    'Content-Type': 'application/gzip',
    'X-Tar-Sha256': release.tarSha256,
    'X-Tree-Sha': release.treeSha,
    'Content-Disposition': `attachment; filename="${slug}-${release.version}.tar.gz"`,
  }, async () => {
    const object = await c.env.TARS.get(release.tarKey);
    if (!object) {
      throw new ApiError({ error: 'internal' });
    }
    return object.body;
  });
}
/** A release's files from its archive, checked against the archive hash the release records: for releases stored before their git objects were. */
async function archived(c: Context<Env>, release: Release) {
  const object = await c.env.TARS.get(release.tarKey);
  const bytes = object && new Uint8Array(await object.arrayBuffer());
  if (!bytes || await sha256Hex(bytes) !== release.tarSha256) {
    throw broken();
  }
  return readTarGz(bytes);
}
// Publish walks at most files * 2 + 1 tree entries under the root tree, plus the commit.
const maxObjects = REGISTRY_LIMITS.files * 2 + 3;
// The tree budget plus trees, the commit and deflate overhead.
const maxStoredTotal = REGISTRY_LIMITS.treeBytes + 1024 * 1024;
const broken = () => new ApiError({ error: 'internal' });
/**
 * Commit, then trees, then blobs, by sha: the release's whole object closure (its commit, every tree the file
 * inventory makes, every blob), which its `release_objects` rows must hold, as GC counts only those reachable. A
 * release whose rows don't (one stored before its objects were, or with a reference lost) has no objects to serve:
 * `not_found`, which sends the app to the release's archive, checked by its own hash. `scripts/release-closure.ts`
 * finds and repairs such releases.
 */
async function releaseShas(c: Context<Env>, release: Release) {
  const rows = await c.var.data.db.select({ sha: releaseObjects.sha, type: objects.type }).from(releaseObjects)
    .leftJoin(objects, eq(objects.sha, releaseObjects.sha)).where(eq(releaseObjects.releaseId, release.id))
    .orderBy(sql`case ${objects.type} when 'commit' then 0 when 'tree' then 1 else 2 end`, asc(releaseObjects.sha));
  const types = new Map(rows.map((row) => [row.sha, row.type]));
  const { treeSha, trees } = await treesOf(release.files);
  const expected = [[release.commitSha, 'commit'], ...trees.map((tree) => [tree.sha, 'tree']), ...release.files.map((file) => [file.sha, 'blob'])];
  if (treeSha !== release.treeSha || expected.some(([sha, type]) => types.get(sha!) !== type)) {
    if (rows.length) {
      console.error(`release ${release.id}: release_objects miss part of its closure`);
    }
    throw missing();
  }
  return rows.map((row) => row.sha);
}
// Small objects are read this many at a time, whole, ahead of their turn: one after another, a release of many small
// files took a round trip each. Larger ones are streamed when their turn comes, so memory stays bounded.
const AHEAD = 6, SMALL_OBJECT = 256 * 1024;
interface StoredObject {
  sha: string;
  size: number;
}
async function* frames(bucket: R2Bucket, stored: StoredObject[]) {
  const gone = (sha: string) => new Error(`object ${sha} disappeared`);
  const ahead = new Map<string, Promise<Uint8Array>>();
  for (const [i, { sha, size }] of stored.entries()) {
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
      if (bytes.byteLength !== size) {
        throw new Error(`object ${sha} is ${bytes.byteLength} bytes, not ${size}`);
      }
      const frame = new Uint8Array(24 + size);
      frame.set(hexToBytes(sha));
      new DataView(frame.buffer).setUint32(20, size);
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
async function objectStream(c: Context<Env>, release: Release, ownerOnly: boolean) {
  const shas = await releaseShas(c, release);
  if (shas.length > maxObjects) {
    throw broken();
  }
  return immutableBytes(c, release.commitSha, ownerOnly, {
    'Content-Type': 'application/x-powermove-objects',
    'X-Commit-Sha': release.commitSha,
    'X-Tree-Sha': release.treeSha,
  }, async () => {
    // Check every object before the 200: a failure mid-stream can only cut the body short.
    let total = 0;
    const stored: StoredObject[] = [];
    for (let i = 0; i < shas.length; i += 8) {
      const batch = shas.slice(i, i + 8);
      const heads = await Promise.all(batch.map((sha) => c.env.OBJECTS.head(`objects/${sha}`)));
      for (const [at, head] of heads.entries()) {
        if (!head || head.size > STORED_OBJECT_BYTES || (total += head.size) > maxStoredTotal) {
          throw broken();
        }
        stored.push({ sha: batch[at]!, size: head.size });
      }
    }
    return stream(c.env.OBJECTS, stored);
  });
}
function stream(bucket: R2Bucket, stored: StoredObject[]) {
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
/** `requested` is the route's path parameter, already URL-decoded. */
async function file(c: Context<Env>, release: Release, requested: string, ownerOnly: boolean) {
  let path: string;
  try {
    path = normalizePath(requested);
  } catch (e) {
    if (e instanceof SnapshotError) {
      throw bad();
    }
    throw e;
  }
  const entry = release.files.find((f) => f.path === path);
  if (!entry) {
    throw missing();
  }
  if (entry.size > REGISTRY_LIMITS.fileBytes) {
    throw new ApiError({ error: 'too_large', limit: 'file_too_large' });
  }
  return immutableBytes(c, entry.sha, ownerOnly, {
    'Content-Type': 'text/plain; charset=utf-8',
    'X-Content-Type-Options': 'nosniff',
    'Content-Security-Policy': 'sandbox',
  }, async () => {
    // A release stored before its git objects were reads the file from its archive.
    const object = await c.env.OBJECTS.get(`objects/${entry.sha}`);
    const body = object
      ? await decodeLoose(new Uint8Array(await object.arrayBuffer()), REGISTRY_LIMITS.fileBytes + 64).then((d) => d.type === 'blob' ? d.body : null)
      : (await archived(c, release)).find((f) => f.path === path)?.bytes;
    if (!body || body.length !== entry.size || await hashObject('blob', body) !== entry.sha) {
      throw new ApiError({ error: 'internal' });
    }
    return new Uint8Array(body).buffer;
  });
}
export const storeRoutes = new Hono<Env>()
  // One `api` parser for every Store route: no route, direct reads included, serves an app a release that needs a
  // newer extension API than it sends. Metadata (JSON) changes with every publish, yank and moderation decision: it is
  // revalidated on every use, and kept by no cache when read signed in (the owner's head, hidden repos).
  .use('*', async (c, next) => {
    // Most of these routes are read signed out, icons and reports included (they share this path): an address is held
    // to a pace no app reaches, a first visit's icons counted.
    if (!(await c.env.RL_STORE.limit({ key: clientIp(c) })).success) {
      rateLimited(c, 60);
    }
    apiOf(c);
    await next();
    if (!c.res.headers.has('Cache-Control')) {
      c.res.headers.set('Cache-Control', c.var.session ? 'private, no-store' : 'no-cache');
    }
    c.res.headers.append('Vary', 'Authorization, Cookie');
  })
  .get('/browse', async (c) => {
    const db = c.var.data.db, v = await viewer(c), api = apiOf(c);
    const pinned = await db.select().from(featured).where(inArray(featured.section, ['featured', 'picks'])).orderBy(
      asc(featured.position),
    );
    // The database cuts each shelf: the newest overall and in each category, and the pinned ones. A front page
    // loads at most that many listings, whatever the catalog holds.
    const newest = sql`${newTime} desc, ${repos.id} desc`;
    const ranked = db.select({
      repoId: repos.id,
      overall: sql<number>`row_number() over (order by ${newest})`.as('overall'),
      inCategory: sql<number>`row_number() over (partition by ${extensions.category} order by ${newest})`.as('in_category'),
    }).from(repos).innerJoin(extensions, eq(extensions.repoId, repos.id)).leftJoin(releases, compatibleLatest(api))
      .where(browseFilter()).as('ranked');
    const rows = await listingQuery(db, api).innerJoin(ranked, eq(ranked.repoId, repos.id)).where(or(
      lte(ranked.overall, SHELF),
      lte(ranked.inCategory, SHELF),
      pinned.length ? inArray(repos.id, pinned.map((p) => p.repoId)) : undefined,
    )).orderBy(newest);
    const items = await listings(db, rows.filter((row) => canBrowse(row.repo, v) && row.latest));
    const shelf = (id: 'featured' | 'picks') =>
      pinned.filter((p) => p.section === id).flatMap((p) => items.find((item) => item.repoId === p.repoId) ?? []);
    const sections: {
      id: 'featured' | 'picks' | 'new' | typeof Category.options[number];
      title: string;
      items: typeof items;
    }[] = [{ id: 'featured', title: 'Featured', items: shelf('featured') }, { id: 'picks', title: 'Picks', items: shelf('picks') }, {
      id: 'new',
      title: 'New',
      items: items.slice(0, SHELF),
    }];
    for (const category of Category.options) {
      const inCategory = items.filter((item) => item.category === category).slice(0, SHELF);
      if (inCategory.length) {
        sections.push({ id: category, title: category[0]!.toUpperCase() + category.slice(1), items: inCategory });
      }
    }
    return c.json({ sections });
  })
  .get('/extensions', async (c) => {
    const query = Store.Extensions.Req.shape.query.parse(c.req.query());
    const db = c.var.data.db, v = await viewer(c), sort = query.sort ?? 'new', limit = query.limit ?? 24;
    const cursor = query.cursor ? decodeCursor(query.cursor, sort) : null;
    const column = sort === 'new' ? newTime : sort === 'installs' ? extensions.installCount : extensions.name;
    const value = cursor ? sort === 'new' ? new Date(cursor[0] as string) : cursor[0] : null;
    const keyset = cursor
      ? sort === 'name'
        ? or(gt(extensions.name, value as string), and(eq(extensions.name, value as string), gt(repos.id, cursor[1])))
        : sort === 'installs'
        ? or(
          lt(extensions.installCount, value as number),
          and(eq(extensions.installCount, value as number), lt(repos.id, cursor[1])),
        )
        : or(lt(newTime, value as Date), and(eq(newTime, value as Date), lt(repos.id, cursor[1])))
      : undefined;
    const q = query.q?.trim();
    if (q && q.length > 200) {
      throw bad();
    }
    const escaped = q?.replace(/[\\%_]/g, '\\$&');
    const search = q
      ? or(
        sql`${extensions.search} @@ websearch_to_tsquery('simple', ${q})`,
        ilike(extensions.name, `${escaped}%`),
        ilike(extensions.slug, `${escaped}%`),
        ilike(extensions.handle, `${escaped}%`),
      )
      : undefined;
    const rows = await listingQuery(db, apiOf(c)).where(
      and(browseFilter(), query.category ? eq(extensions.category, query.category) : undefined, search, keyset),
    )
      .orderBy(sort === 'name' ? asc(extensions.name) : desc(column), sort === 'name' ? asc(repos.id) : desc(repos.id))
      .limit(limit + 1);
    const visible = rows.filter((row) => canBrowse(row.repo, v) && row.latest);
    const page = visible.slice(0, limit);
    const last = page.at(-1);
    const sortValue = last &&
      (sort === 'new'
        ? last.repo.updatedAt.toISOString()
        : sort === 'installs'
        ? last.extension.installCount
        : last.extension.name);
    return c.json({
      items: await listings(db, page),
      nextCursor: visible.length > limit && last ? encodeCursor(sortValue!, last.repo.id) : null,
    });
  })
  .get('/publishers/:handle', async (c) => {
    const { handle } = Store.Publisher.Req.shape.params.parse(c.req.param());
    const db = c.var.data.db;
    const [owner] = await db.select().from(publishers).where(eq(publishers.handle, handle)).limit(1);
    if (!owner || owner.tombstonedAt) {
      throw missing();
    }
    // The page is the same for everyone, its owner included: their unlisted extensions are in Made by You.
    const rows = await listingQuery(db, apiOf(c)).where(and(eq(repos.ownerId, owner.id), browseFilter()))
      .orderBy(desc(extensions.installCount), desc(repos.id)).limit(PROFILE_LISTINGS);
    const recent = rows.length ? await db.select({
      repoId: releases.repoId, version: releases.version, notes: releases.notes, publishedAt: releases.publishedAt,
    }).from(releases).where(and(
      inArray(releases.repoId, rows.map((row) => row.repo.id)), isNull(releases.yankedAt), lte(releases.apiVersion, apiOf(c)),
    )).orderBy(desc(releases.publishedAt), desc(releases.id)).limit(PROFILE_RELEASES) : [];
    return c.json({
      ...toPublisher(owner), bio: owner.bio, link: owner.link, joinedAt: owner.claimedAt.toISOString(),
      items: await listings(db, rows),
      releases: recent.map((release) => ({ ...release, publishedAt: release.publishedAt.toISOString() })),
    } satisfies ProfileDto);
  })
  .get('/x/:handle/:slug', async (c) => {
    const { handle, slug } = Store.Detail.Req.shape.params.parse(c.req.param());
    const db = c.var.data.db, api = apiOf(c), v = await viewer(c), row = await coordinate(db, handle, slug, v, api);
    // The owner publishes the next release on this page: it lists withdrawn releases and ones newer than `api` too, so
    // the next version goes above them, with the head it must name as its parent. Every viewer gets the newest
    // `DETAIL_RELEASES`, without their file inventories.
    const owner = v.publisherId === row.repo.ownerId;
    if (!owner && await onlyNewer(db, row.repo.id, api)) {
      throw missing();
    }
    const releaseRows = await db.select(releaseColumns).from(releases).where(
      and(eq(releases.repoId, row.repo.id), owner ? undefined : lte(releases.apiVersion, api)),
    ).orderBy(
      desc(releases.publishedAt),
      desc(releases.id),
    ).limit(DETAIL_RELEASES);
    // The release on offer is always among them, also below that many withdrawn or too-new ones.
    const offered = row.latest?.id;
    if (offered && !releaseRows.some(({ id }) => id === offered)) {
      releaseRows.splice(-1, 1, ...await db.select(releaseColumns).from(releases).where(eq(releases.id, offered)));
    }
    const detail = toDetail(row.repo, row.extension, row.owner, row.latest, await lineageFor(db, row.repo), releaseRows);
    if (owner) {
      const [main] = await db.select({ sha: refs.sha }).from(refs).where(and(eq(refs.repoId, row.repo.id), eq(refs.name, 'main')))
        .limit(1);
      return c.json({ ...detail, head: main?.sha });
    }
    return c.json(detail);
  })
  .get('/x/:handle/:slug/r/:version', async (c) => {
    const p = Store.Release.Req.shape.params.parse(c.req.param());
    return c.json(
      toRelease((await coordinateRelease(c.var.data.db, p.handle, p.slug, p.version, await viewer(c), apiOf(c))).release),
    );
  })
  .get('/x/:handle/:slug/r/:version/tree', async (c) => {
    const p = Store.Tree.Req.shape.params.parse(c.req.param());
    return c.json(tree((await coordinateRelease(c.var.data.db, p.handle, p.slug, p.version, await viewer(c), apiOf(c))).release));
  })
  .get('/x/:handle/:slug/r/:version/tar', async (c) => {
    const p = Store.Tar.Req.shape.params.parse(c.req.param());
    const row = await coordinateRelease(c.var.data.db, p.handle, p.slug, p.version, await viewer(c), apiOf(c));
    return tar(c, row.release, p.slug, row.repo.moderation === 'hidden');
  })
  .get('/x/:handle/:slug/r/:version/file/:path{.+}', async (c) => {
    const p = Store.File.Req.shape.params.parse(c.req.param());
    const row = await coordinateRelease(c.var.data.db, p.handle, p.slug, p.version, await viewer(c), apiOf(c));
    return file(c, row.release, p.path, row.repo.moderation === 'hidden');
  })
  .get('/releases/:releaseId', async (c) => {
    const { releaseId } = Store.ReleaseById.Req.shape.params.parse(c.req.param());
    const row = await rememberGone(c, releaseId, async () => releaseById(c.var.data.db, releaseId, await viewer(c), apiOf(c)));
    return c.json({ ...toRelease(row.release), handle: row.owner.handle, slug: row.repo.slug });
  })
  .get('/releases/:releaseId/tree', async (c) => {
    const { releaseId } = Store.TreeById.Req.shape.params.parse(c.req.param());
    return c.json(tree((await releaseById(c.var.data.db, releaseId, await viewer(c), apiOf(c))).release));
  })
  .get('/releases/:releaseId/tar', async (c) => {
    const { releaseId } = Store.TarById.Req.shape.params.parse(c.req.param());
    const row = await releaseById(c.var.data.db, releaseId, await viewer(c), apiOf(c));
    return tar(c, row.release, row.repo.slug, row.repo.moderation === 'hidden');
  })
  .get('/releases/:releaseId/objects', async (c) => {
    const { releaseId } = Store.ObjectsById.Req.shape.params.parse(c.req.param());
    await enforce(c, 'objects_ip', clientIp(c));
    const row = await releaseById(c.var.data.db, releaseId, await viewer(c), apiOf(c));
    return objectStream(c, row.release, row.repo.moderation === 'hidden');
  })
  .get('/compare', async (c) => {
    const { base, head } = Store.Compare.Req.shape.query.parse(c.req.query());
    const v = await viewer(c), db = c.var.data.db;
    const api = apiOf(c);
    const [a, b] = await Promise.all([releaseById(db, base, v, api), releaseById(db, head, v, api)]);
    return c.json({ baseReleaseId: base, headReleaseId: head, ...diffTrees(a.release.files, b.release.files) });
  })
  .post('/versions', async (c) => {
    const { items } = Store.Versions.Req.shape.body.parse(await c.req.json().catch(() => null));
    if (!items.length) {
      return c.json({ items: [] });
    }
    const db = c.var.data.db, v = await viewer(c), api = apiOf(c);
    const rows = await listingQuery(db, api).where(inArray(repos.id, [...new Set(items.map((item) => item.repoId))]));
    const byRepo = new Map(rows.map((row) => [row.repo.id, row]));
    const current = await db.select({ id: releases.id, repoId: releases.repoId, yankedAt: releases.yankedAt }).from(
      releases,
    ).where(inArray(releases.id, [...new Set(items.map((item) => item.releaseId))]));
    const byRelease = new Map(current.map((row) => [row.id, row]));
    return c.json({
      items: items.map((item) => {
        const row = byRepo.get(item.repoId), existing = byRelease.get(item.releaseId);
        const detail = row && canViewDetail(row.repo, v);
        // A listing the viewer may not open is answered like an id that was never a listing: its id tells nobody that
        // it is hidden or removed, nor whose it was. One its owner deleted says that and no more.
        if (!row || detail !== 'ok') {
          return {
            repoId: item.repoId,
            state: detail === 'gone_tombstoned' ? 'tombstoned' as const : 'removed' as const,
            ownerPublisherId: null,
            current: { yanked: false },
            latest: null,
            handle: null,
            slug: null,
          };
        }
        const state = row.repo.moderation === 'hidden' ? 'hidden' as const : 'ok' as const;
        const latest = row.latest && updateOffered(row.repo, row.latest)
          ? {
            releaseId: row.latest.id,
            version: row.latest.version,
            treeSha: row.latest.treeSha,
            tarSha256: row.latest.tarSha256,
            apiVersion: row.latest.apiVersion,
          }
          : null;
        return {
          repoId: item.repoId,
          state,
          ownerPublisherId: row.owner.id,
          current: { yanked: existing?.repoId === item.repoId && existing.yankedAt !== null },
          latest,
          handle: row.owner.handle,
          slug: row.repo.slug,
        };
      }),
    });
  });
