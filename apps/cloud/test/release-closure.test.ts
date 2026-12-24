import { expect, test } from 'bun:test';
import { and, eq } from 'drizzle-orm';
import { decodeLoose, encodeLoose } from '@powermove/registry/git';
import { CANONICAL } from '../src/objects/ingest';
import { createApp } from '../src/app';
import { objectLeases, objects, releaseObjects } from '../src/db/schema';
import { releaseClosure, type Finding } from '../scripts/lib/release-closure';
import { withData } from './db';
import { makeEnv } from './env';
import { files, publisher, publishRequest, uploadTree } from './publish-fixture';

async function setup(data: Parameters<Parameters<typeof withData>[0]>[0]) {
  const env = makeEnv(data), alice = await publisher(data, env, 'alice');
  const built = await uploadTree(data, env, alice, files('demo'));
  const release = (await (await publishRequest(data, env, alice, 'demo', built.commitSha)).json() as any).release;
  const app = createApp({ data: () => data });
  const run = async (apply: boolean) => {
    const found: Finding[] = [];
    await releaseClosure(data, { objects: env.OBJECTS, tars: env.TARS }, apply, (f) => found.push(f));
    return found.map((f) => [f.problem, f.sha, f.repaired]);
  };
  const objectsStatus = async () => (await app.request(`/v1/store/releases/${release.id}/objects`, {}, env)).status;
  const nested = built.snap.objects.find((o) => o.type === 'tree' && o.sha !== built.snap.treeSha)!.sha;
  return { env, built, release, run, objectsStatus, nested };
}
const forget = (data: Parameters<Parameters<typeof withData>[0]>[0], releaseId: string, sha: string) =>
  data.db.delete(releaseObjects).where(and(eq(releaseObjects.releaseId, releaseId), eq(releaseObjects.sha, sha)));

test('the preflight reports a lost reference read-only and re-adds it with --apply', () =>
  withData(async (data) => {
    const { release, run, objectsStatus, nested } = await setup(data);
    expect(await run(false)).toEqual([]);
    await forget(data, release.id, nested);
    const rows = async () => (await data.db.select().from(releaseObjects)).length;
    const before = await rows();
    expect(await run(false)).toEqual([['missing_ref', nested, false]]);
    expect([await rows(), await objectsStatus()]).toEqual([before, 404]);
    expect(await run(true)).toEqual([['missing_ref', nested, true]]);
    expect([await rows(), await objectsStatus()]).toEqual([before + 1, 200]);
    expect(await run(false)).toEqual([]);
  }));

test('a tree or blob GC took is rebuilt from the inventory or the checked archive', () =>
  withData(async (data) => {
    const { env, built, release, run, objectsStatus, nested } = await setup(data);
    const blob = built.snap.files.find((f) => f.path === 'nested/readme.md')!.sha;
    for (const sha of [nested, blob]) {
      await forget(data, release.id, sha);
      await data.db.delete(objectLeases).where(eq(objectLeases.sha, sha));
      await data.db.delete(objects).where(eq(objects.sha, sha));
      await env.OBJECTS.delete(`objects/${sha}`);
    }
    expect(await run(false)).toEqual([['missing_object', nested, false], ['missing_object', blob, false]]);
    expect(await objectsStatus()).toBe(404);
    expect(await run(true)).toEqual([['missing_object', nested, true], ['missing_object', blob, true]]);
    expect(await objectsStatus()).toBe(200);
    for (const sha of [nested, blob]) {
      const stored = await env.OBJECTS.head(`objects/${sha}`);
      expect(stored?.customMetadata?.stored).toBe(CANONICAL);
      const [row] = await data.db.select().from(objects).where(eq(objects.sha, sha));
      expect([row?.gcState, row?.sha256]).toEqual(['live', stored!.customMetadata!.sha256!]);
    }
    expect(await run(false)).toEqual([]);
    // A commit can't be rebuilt: reported, never invented.
    await forget(data, release.id, built.commitSha);
    await data.db.delete(objectLeases).where(eq(objectLeases.sha, built.commitSha));
    await data.db.delete(objects).where(eq(objects.sha, built.commitSha));
    expect(await run(true)).toEqual([['unrecoverable', built.commitSha, false]]);
  }));

test('a stored object that is not the canonical re-deflate is reported, then rewritten with --apply', () =>
  withData(async (data) => {
    const { env, built, run, objectsStatus } = await setup(data);
    const sha = built.snap.files[0]!.sha, key = `objects/${sha}`;
    const stored = new Uint8Array(await (await env.OBJECTS.get(key))!.arrayBuffer());
    const decoded = await decodeLoose(stored, 1 << 22);
    // The same object deflated as a client chose, stored before upload re-deflated.
    const raw = new Uint8Array([...new TextEncoder().encode(`blob ${decoded.body.length}\0`), ...decoded.body]);
    const chosen = new Uint8Array(await new Response(new Blob([raw]).stream().pipeThrough(new CompressionStream('deflate'))).arrayBuffer());
    await env.OBJECTS.put(key, chosen);
    expect(await run(false)).toEqual([['not_canonical', sha, false]]);
    expect(await run(true)).toEqual([['not_canonical', sha, true]]);
    expect(new Uint8Array(await (await env.OBJECTS.get(key))!.arrayBuffer())).toEqual(new Uint8Array(await encodeLoose('blob', decoded.body)));
    expect(await run(false)).toEqual([]);
    expect(await objectsStatus()).toBe(200);
  }));

test('a release with no references is reported and left to its archive', () =>
  withData(async (data) => {
    const { built, release, run } = await setup(data);
    await data.db.delete(releaseObjects).where(eq(releaseObjects.releaseId, release.id));
    expect(await run(true)).toEqual([['unindexed', built.snap.treeSha, false]]);
    expect(await data.db.select().from(releaseObjects)).toHaveLength(0);
  }));
