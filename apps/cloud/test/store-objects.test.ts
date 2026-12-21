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
    expect(response.headers.get('Cache-Control')).toBe('public, max-age=300');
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
test('objects route serves only release_objects and refuses, before any body, a release missing a row', () =>
  withData(async (data) => {
    const { env, built, release, app } = await published(data);
    const request = () => app.request(`/v1/store/releases/${release.id}/objects`, {}, env);
    // The commit's row alone gone: no partial 200 without the commit.
    await data.db.delete(releaseObjects).where(and(eq(releaseObjects.releaseId, release.id), eq(releaseObjects.sha, built.commitSha)));
    let response = await request();
    expect(response.status).toBe(500);
    expect(await json(response)).toEqual({ error: 'internal' });
    // A file's blob gone.
    await data.db.insert(releaseObjects).values({ releaseId: release.id, sha: built.commitSha });
    expect((await request()).status).toBe(200);
    await data.db.delete(releaseObjects).where(and(eq(releaseObjects.releaseId, release.id), eq(releaseObjects.sha, built.snap.files[0]!.sha)));
    expect((await request()).status).toBe(500);
    // No rows at all: no Git walk, so no 200 that GC can later break.
    await data.db.delete(releaseObjects).where(eq(releaseObjects.releaseId, release.id));
    response = await request();
    expect(response.status).toBe(500);
    expect(await json(response)).toEqual({ error: 'internal' });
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
    expect(first.headers.get('Cache-Control')).toBe('public, max-age=300');
    await data.db.update(abuseCounters).set({ count: 1200 }).where(eq(abuseCounters.scope, 'objects_ip'));
    const over = await read('203.0.113.7');
    expect(over.status).toBe(429);
    expect(over.headers.get('Retry-After')).not.toBeNull();
    expect((await read('203.0.113.8')).status).toBe(200);
  }));
