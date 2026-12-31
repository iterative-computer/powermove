import { expect, test } from 'bun:test';
import { and, eq } from 'drizzle-orm';
import { bytesToHex, decodeLoose, encodeLoose, hashObject } from '@powermove/registry/git';
import { createApp } from '../src/app';
import { abuseCounters, releaseObjects, releases, repos } from '../src/db/schema';
import { withData } from './db';
import { makeEnv } from './env';
import { files, publisher, publishRequest, uploadTree } from './publish-fixture';
const json = async (response: Response) => response.json() as Promise<any>;
/** Splits the body into frames and checks every object re-hashes to its sha. */
async function decodeFrames(response: Response) {
  const bytes = new Uint8Array(await response.arrayBuffer());
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const frames: { sha: string; type: string; stored: Uint8Array }[] = [];
  let offset = 0;
  while (offset < bytes.length) {
    const sha = bytesToHex(bytes.subarray(offset, offset + 20)), length = view.getUint32(offset + 20);
    const stored = bytes.slice(offset + 24, offset + 24 + length);
    expect(stored.length).toBe(length);
    const decoded = await decodeLoose(stored, 4 * 1024 * 1024);
    expect(await hashObject(decoded.type, decoded.body)).toBe(sha);
    frames.push({ sha, type: decoded.type, stored });
    offset += 24 + length;
  }
  return frames;
}
async function published(data: Parameters<Parameters<typeof withData>[0]>[0]) {
  const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
  const built = await uploadTree(data, env, alice, files('demo'));
  const release = (await json(await publishRequest(data, env, alice, 'demo', built.commitSha))).release;
  return { env, alice, bob, built, release, app: createApp({ data: () => data }) };
}
test('objects route streams every release object as verified frames', () =>
  withData(async (data) => {
    const { env, built, release, app } = await published(data);
    const response = await app.request(`/v1/store/releases/${release.id}/objects`, {}, env);
    expect(response.status).toBe(200);
    expect(response.headers.get('Content-Type')).toBe('application/x-powermove-objects');
    expect(response.headers.get('X-Commit-Sha')).toBe(built.commitSha);
    expect(response.headers.get('X-Tree-Sha')).toBe(built.snap.treeSha);
    expect(response.headers.get('Cache-Control')).toBe('public, no-cache');
    expect(response.headers.get('ETag')).toBe(`"${built.commitSha}"`);
    const frames = await decodeFrames(response);
    const rows = await data.db.select().from(releaseObjects).where(eq(releaseObjects.releaseId, release.id));
    expect(frames.map((f) => f.sha).sort()).toEqual(rows.map((r) => r.sha).sort());
    expect(new Set(frames.map((f) => f.sha)).size).toBe(frames.length);
    // Commit first, then trees (root and nested/), then blobs.
    expect(frames.map((f) => f.type)).toEqual(['commit', 'tree', 'tree', 'blob', 'blob', 'blob']);
    expect(frames[0]!.sha).toBe(built.commitSha);
    // What goes out is the stored canonical re-deflate.
    for (const frame of frames) {
      const decoded = await decodeLoose(frame.stored, 4 * 1024 * 1024);
      expect(frame.stored).toEqual(await encodeLoose(decoded.type, decoded.body));
    }
  }));
test('objects route serves a release whole or not at all: a reference missing from its closure sends the app to the archive', () =>
  withData(async (data) => {
    const { env, built, release, app } = await published(data);
    const request = () => app.request(`/v1/store/releases/${release.id}/objects`, {}, env);
    const archive = async () => (await app.request(`/v1/store/releases/${release.id}/tar`, {}, env)).status;
    const nested = built.snap.objects.find((o) => o.type === 'tree' && o.sha !== built.snap.treeSha)!.sha;
    for (const sha of [built.commitSha, built.snap.treeSha, nested, built.snap.files.at(-1)!.sha]) {
      await data.db.delete(releaseObjects).where(and(eq(releaseObjects.releaseId, release.id), eq(releaseObjects.sha, sha)));
      // No partial 200 (a nested folder's tree gone was one, and GC could reclaim it): the app installs from the tar.
      const response = await request();
      expect([sha, response.status]).toEqual([sha, 404]);
      expect(await json(response)).toEqual({ error: 'not_found' });
      expect(await archive()).toBe(200);
      await data.db.insert(releaseObjects).values({ releaseId: release.id, sha });
      expect((await request()).status).toBe(200);
    }
    // No rows at all, as a release stored before its objects were: the archive, not a 500.
    await data.db.delete(releaseObjects).where(eq(releaseObjects.releaseId, release.id));
    expect((await request()).status).toBe(404);
    expect(await archive()).toBe(200);
  }));
test('a release with no git objects still reads its tree and files, from its checked archive', () =>
  withData(async (data) => {
    const { env, built, release, app } = await published(data);
    await data.db.delete(releaseObjects).where(eq(releaseObjects.releaseId, release.id));
    for (const object of built.snap.objects) await env.OBJECTS.delete(`objects/${object.sha}`);
    const base = '/v1/store/x/alice/demo/r/1.0.0';
    expect((await json(await app.request(`${base}/tree`, {}, env))).files).toEqual(built.snap.files);
    const file = await app.request(`${base}/file/nested/readme.md`, {}, env);
    expect([file.status, await file.text()]).toEqual([200, 'nested file\n']);
    expect((await app.request(`/v1/store/releases/${release.id}/objects`, {}, env)).status).toBe(404);
    // An archive that isn't the release's is never read from.
    const key = (await data.db.select().from(releases).where(eq(releases.id, release.id)))[0]!.tarKey;
    await env.TARS.put(key, new Uint8Array([1, 2, 3]));
    expect((await app.request(`${base}/file/index.ts`, {}, env)).status).toBe(500);
  }));
test('public bytes are revalidated on every use, so a withdrawal holds at once', () =>
  withData(async (data) => {
    const { env, alice, built, release, app } = await published(data);
    const paths = [`/v1/store/releases/${release.id}/tar`, `/v1/store/releases/${release.id}/objects`, '/v1/store/x/alice/demo/r/1.0.0/file/index.ts'];
    const tags = new Map<string, string>();
    for (const path of paths) {
      const first = await app.request(path, {}, env);
      expect([path, first.headers.get('Cache-Control')]).toEqual([path, 'public, no-cache']);
      tags.set(path, first.headers.get('ETag')!);
      const again = await app.request(path, { headers: { 'If-None-Match': tags.get(path)! } }, env);
      expect([path, again.status, again.headers.get('ETag'), await again.text()]).toEqual([path, 304, tags.get(path)!, '']);
    }
    expect(tags.get(paths[1]!)).toBe(`"${built.commitSha}"`);
    expect((await app.request('/v1/repos/alice/demo/releases/1.0.0/yank', { method: 'POST', headers: alice.headers }, env)).status).toBe(200);
    for (const path of paths) {
      const stale = await app.request(path, { headers: { 'If-None-Match': tags.get(path)! } }, env);
      expect([path, stale.status]).toEqual([path, 410]);
    }
  }));
test('objects are read from storage several at a time, a few at most, and still sent in order', () =>
  withData(async (data) => {
    const { env, release, app } = await published(data);
    const path = `/v1/store/releases/${release.id}/objects`;
    const before = (await decodeFrames(await app.request(path, {}, env))).map((f) => f.sha);
    const bucket = env.OBJECTS, get = bucket.get.bind(bucket);
    let now = 0, most = 0;
    bucket.get = (async (key: string) => {
      most = Math.max(most, ++now);
      await new Promise((done) => setTimeout(done, 5));
      now--;
      return get(key);
    }) as typeof bucket.get;
    const frames = await decodeFrames(await app.request(path, {}, env));
    expect(frames.map((f) => f.sha)).toEqual(before);
    expect(most).toBeGreaterThan(1);
    expect(most).toBeLessThanOrEqual(6);
  }));
test('objects route has the same read authorization as tar', () =>
  withData(async (data) => {
    const { env, alice, bob, release, app } = await published(data);
    const paths = [`/v1/store/releases/${release.id}/objects`, `/v1/store/releases/${release.id}/tar`];
    const statuses = async (headers: Record<string, string> = {}) =>
      Promise.all(paths.map(async (path) => (await app.request(path, { headers }, env)).status));
    expect(await statuses()).toEqual([200, 200]);
    await data.db.update(repos).set({ moderation: 'hidden' }).where(eq(repos.id, release.repoId));
    expect(await statuses(bob.headers)).toEqual([404, 404]);
    expect(await statuses()).toEqual([404, 404]);
    const owner = await app.request(paths[0]!, { headers: alice.headers }, env);
    expect(owner.status).toBe(200);
    expect(owner.headers.get('Cache-Control')).toBe('private, no-store');
    expect(owner.headers.get('ETag')).toBeNull();
    await data.db.update(repos).set({ moderation: 'removed' }).where(eq(repos.id, release.repoId));
    expect(await statuses(alice.headers)).toEqual([410, 410]);
    expect(await json(await app.request(paths[0]!, {}, env))).toEqual({ error: 'gone', reason: 'removed' });
    await data.db.update(repos).set({ moderation: 'none' }).where(eq(repos.id, release.repoId));
    await data.db.update(releases).set({ yankedAt: new Date() }).where(eq(releases.id, release.id));
    expect(await statuses()).toEqual([410, 410]);
    const unknown = await app.request(`/v1/store/releases/${crypto.randomUUID()}/objects`, {}, env);
    expect(unknown.status).toBe(404);
    expect(await json(unknown)).toEqual({ error: 'not_found' });
    expect((await app.request('/v1/store/releases/not-a-uuid/objects', {}, env)).status).toBe(400);
  }));
test('objects route fails before streaming when an object is missing from R2', () =>
  withData(async (data) => {
    const { env, built, release, app } = await published(data);
    const blob = built.snap.files[0]!.sha;
    await env.OBJECTS.delete(`objects/${blob}`);
    const response = await app.request(`/v1/store/releases/${release.id}/objects`, {}, env);
    expect(response.status).toBe(500);
    expect(await json(response)).toEqual({ error: 'internal' });
  }));

test('objects reads have a per-address budget; the cache headers stay', () =>
  withData(async (data) => {
    const { env, release, app } = await published(data);
    const read = (ip: string) => app.request(`/v1/store/releases/${release.id}/objects`, { headers: { 'cf-connecting-ip': ip } }, env);
    const first = await read('203.0.113.7');
    expect(first.status).toBe(200);
    expect(first.headers.get('Cache-Control')).toBe('public, no-cache');
    await data.db.update(abuseCounters).set({ count: 1200 }).where(eq(abuseCounters.scope, 'objects_ip'));
    const over = await read('203.0.113.7');
    expect(over.status).toBe(429);
    expect(over.headers.get('Retry-After')).not.toBeNull();
    expect((await read('203.0.113.8')).status).toBe(200);
  }));
test('a removed release asked for again signed out never reaches the database', () =>
  withData(async (data) => {
    const { env, release, app, alice } = await published(data);
    await data.db.update(repos).set({ moderation: 'removed' }).where(eq(repos.id, release.repoId));
    const kept = new Map<string, Response>(), before = Object.getOwnPropertyDescriptor(globalThis, 'caches');
    Object.defineProperty(globalThis, 'caches', { configurable: true, value: { default: {
      match: async (key: string) => kept.get(key)?.clone(), put: async (key: string, value: Response) => void kept.set(key, value) } } });
    try {
      const path = `/v1/store/releases/${release.id}?api=4`, gone = { error: 'gone', reason: 'removed' };
      expect(await json(await app.request(path, {}, env))).toEqual(gone);
      expect([...kept.values()].map((answer) => answer.headers.get('Cache-Control'))).toEqual(['public, max-age=21600']);
      const asleep = createApp({ data: () => ({ ...data, get db(): never { throw new Error('the database was woken'); } }) });
      const again = await asleep.request(path, {}, env);
      expect([again.status, again.headers.get('Cache-Control'), await json(again)]).toEqual([410, 'no-cache', gone]);
      // Signed in, the answer is always the database's own; a release still there is never remembered.
      await data.db.update(repos).set({ moderation: 'none' }).where(eq(repos.id, release.repoId));
      expect((await app.request(path, { headers: alice.headers }, env)).status).toBe(200);
      kept.clear();
      expect((await app.request(path, {}, env)).status).toBe(200);
      expect(kept.size).toBe(0);
    } finally {
      if (before) Object.defineProperty(globalThis, 'caches', before);
      else delete (globalThis as { caches?: unknown }).caches;
    }
  }));
