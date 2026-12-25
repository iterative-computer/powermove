import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { ListingDto, ReleaseDto } from '@powermove/registry/wire';
import { encodeCommit, encodeLoose, encodeTree, hashObject, sha256Hex } from '@powermove/registry/git';
import { extensions, moderationLog, objectLeases, refs, releaseObjects, releases, reports, repos } from '../src/db/schema';
import { createApp } from '../src/app';
import { RULES } from '../src/abuse';
import { ICON_MAX_SIDE, storeIcon } from '../src/objects/icon';
import { presentShas } from '../src/objects/presence';
import { withData } from './db';
import { makeEnv } from './env';
import { seedAdmin } from './helpers';
import { files, iconPng, publisher, publishRequest, uploadTree, v4Files } from './publish-fixture';
import { FakeR2 } from './r2';
const txt = (s: string) => new TextEncoder().encode(s);
test('rejects a reserved extension slug at publish', () =>
  withData(async data => {
    const env = makeEnv(data), actor = await publisher(data, env, 'alice');
    const built = await uploadTree(data, env, actor, files('project'));
    const response = await publishRequest(data, env, actor, 'project', built.commitSha);
    expect(response.status).toBe(400);
    expect(await response.json() as unknown).toEqual({ error: 'manifest_invalid', detail: 'reserved id' });
  }));
test('first publish stores canonical release, tar, refs and reachable objects', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), built = await uploadTree(data, env, a, files());
    const r = await publishRequest(data, env, a, 'demo', built.commitSha);
    expect(r.status).toBe(201);
    const body = await r.json() as any;
    ListingDto.parse(body.repo);
    ReleaseDto.parse(body.release);
    expect(body.repo.latest.id).toBe(body.release.id);
    const tar = await env.TARS.get(`tars/${body.release.id}.tar.gz`);
    expect(tar).not.toBeNull();
    expect(await sha256Hex(new Uint8Array(await tar!.arrayBuffer()))).toBe(body.release.tarSha256);
    expect((await data.db.select().from(refs))[0]?.sha).toBe(built.commitSha);
    expect(await data.db.select().from(releaseObjects)).toHaveLength(built.snap.objects.length + 1);
    const mine = await createApp({ data: () => data }).request('/v1/me/repos', { headers: a.headers }, env);
    expect((await mine.json() as any).items).toHaveLength(1);
  }));
test('publish requires declared capabilities and exposes permissions', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const source = { path: 'network.ts', bytes: txt('fetch("https://example.com")\n') };
    const undeclared = await uploadTree(data, env, a, files('demo', '1.0.0', [source]));
    const rejected = await publishRequest(data, env, a, 'demo', undeclared.commitSha);
    expect(rejected.status).toBe(422);
    expect(await rejected.json() as any).toEqual({
      error: 'permission_undeclared', findings: [{ path: 'network.ts', line: 1, capability: 'network' }],
      detail: 'network.ts:1 needs the network permission, which manifest.json doesn\'t declare. Add `permissions: ["network"]` to manifest.json.'
    });
    const declared = await uploadTree(data, env, a, files('demo', '1.0.0', [source], ['network']));
    const accepted = await publishRequest(data, env, a, 'demo', declared.commitSha);
    expect(accepted.status).toBe(201);
    const body = await accepted.json() as any;
    expect(body.repo.permissions).toEqual(['network']);
    expect(body.release.manifest.permissions).toEqual(['network']);
    expect(body.release.apiVersion).toBe(3);
    expect((await data.db.select().from(releases))[0]?.permissions).toEqual(['network']);
  }));
test('apiVersion 2 code that uses a capability is told to move to apiVersion 3 and declare it', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const source = { path: 'panel.ts', bytes: txt('fetch("https://example.com");\n') };
    const legacy = files('demo', '1.0.0', [source]).map((file) => file.path === 'manifest.json'
      ? { path: file.path, bytes: txt(JSON.stringify({ id: 'demo', name: 'Demo', version: '1.0.0', apiVersion: 2, description: 'A test extension' })) }
      : file);
    const built = await uploadTree(data, env, a, legacy);
    const rejected = await publishRequest(data, env, a, 'demo', built.commitSha);
    expect(rejected.status).toBe(422);
    expect(await rejected.json() as any).toEqual({
      error: 'permission_undeclared', findings: [{ path: 'panel.ts', line: 1, capability: 'network' }],
      detail: 'panel.ts:1 needs the network permission, which manifest.json doesn\'t declare. Set `apiVersion: 3` and add `permissions: ["network"]` to manifest.json.'
    });
  }));
test('apiVersion 4 publishes a TSX surface and declares what its pm calls need', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const source = 'export function activate(api) {\n  api.commands.register("hi", () => {});\n  api.fs.readText("/etc/hosts");\n  api.clipboard.writeText("x");\n};\n';
    const undeclared = await uploadTree(data, env, a, v4Files('panel', '1.0.0', source));
    const rejected = await publishRequest(data, env, a, 'panel', undeclared.commitSha);
    expect(rejected.status).toBe(422);
    expect((await rejected.json() as any).findings).toEqual([
      { path: 'index.tsx', line: 3, capability: 'full-access' },
      { path: 'index.tsx', line: 4, capability: 'clipboard' },
    ]);
    const declared = await uploadTree(data, env, a, v4Files('panel', '1.0.0', source, ['clipboard', 'full-access']));
    const accepted = await publishRequest(data, env, a, 'panel', declared.commitSha);
    expect(accepted.status).toBe(201);
    const body = await accepted.json() as any;
    expect(body.release.apiVersion).toBe(4);
    expect(body.release.manifest.contributes).toEqual(['panels']);
    expect(body.repo.permissions).toEqual(['clipboard', 'full-access']);
  }));
test('reading the project needs no permission, at any apiVersion', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const source = { path: 'panel.ts', bytes: txt('api.events.on("project:changed", async () => render(await api.project.get()));\napi.on("selection", draw);\n') };
    const current = await uploadTree(data, env, a, files('demo', '1.0.0', [source]));
    const accepted = await publishRequest(data, env, a, 'demo', current.commitSha);
    expect(accepted.status).toBe(201);
    expect((await accepted.json() as any).repo.permissions).toEqual([]);
    const legacy = files('legacy', '1.0.0', [source]).map((file) => file.path === 'manifest.json'
      ? { path: file.path, bytes: txt(JSON.stringify({ id: 'legacy', name: 'Legacy', version: '1.0.0', apiVersion: 2, description: 'A test extension' })) }
      : file);
    const built = await uploadTree(data, env, a, legacy);
    expect((await publishRequest(data, env, a, 'legacy', built.commitSha)).status).toBe(201);
  }));
test('parent, version, author, objects, manifest and scanner failures', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const first = await uploadTree(data, env, a, files());
    expect((await publishRequest(data, env, a, 'demo', first.commitSha)).status).toBe(201);
    const wrong = await uploadTree(data, env, a, files('demo', '2.0.0', [{ path: 'new.txt', bytes: txt('new') }]), {
      parents: ['0'.repeat(40)],
    });
    let r = await publishRequest(data, env, a, 'demo', wrong.commitSha, { version: '2.0.0' });
    expect((await r.json() as any).error).toBe('head_moved');
    const second = await uploadTree(data, env, a, files('demo', '1.0.0', [{ path: 'new.txt', bytes: txt('new') }]), {
      parents: [first.commitSha],
    });
    r = await publishRequest(data, env, a, 'demo', second.commitSha);
    expect((await r.json() as any).error).toBe('version_exists');
    const badAuthor = await uploadTree(data, env, a, files('other'), { author: 'mallory' });
    r = await publishRequest(data, env, a, 'other', badAuthor.commitSha);
    expect((await r.json() as any).error).toBe('author_mismatch');
    r = await publishRequest(data, env, a, 'other', 'a'.repeat(40));
    expect((await r.json() as any).error).toBe('commit_missing');
    const manifestSha = first.snap.files.find((x) => x.path === 'manifest.json')!.sha;
    const treeBody = encodeTree([{ mode: '100644', name: '.hidden', sha: manifestSha }, {
      mode: '100644',
      name: 'manifest.json',
      sha: manifestSha,
    }]);
    const treeSha = await hashObject('tree', treeBody);
    const ident = { name: 'alice', email: `alice@${env.HANDLE_MAIL_DOMAIN}`, time: 1, tz: '+0000' };
    const commitBody = encodeCommit({ tree: treeSha, parents: [], author: ident, committer: ident, message: 'hidden' });
    const mismatchSha = await hashObject('commit', commitBody);
    const form = new FormData();
    for (
      const x of [{ sha: treeSha, type: 'tree' as const, body: treeBody }, {
        sha: mismatchSha,
        type: 'commit' as const,
        body: commitBody,
      }]
    ) {
      form.append(
        x.sha,
        new Blob([new Uint8Array(await encodeLoose(x.type, x.body))], { type: 'application/x-git-loose-object' }),
        'object',
      );
    }
    await createApp({ data: () => data }).request(
      '/v1/objects',
      { method: 'POST', headers: a.headers, body: form },
      env,
    );
    r = await publishRequest(data, env, a, 'other', mismatchSha);
    expect((await r.json() as any).error).toBe('tree_invalid');
    const id = await uploadTree(data, env, a, files('wrong'));
    r = await publishRequest(data, env, a, 'other', id.commitSha);
    expect((await r.json() as any).error).toBe('manifest_invalid');
    const secret = await uploadTree(
      data,
      env,
      a,
      files('secret', '1.0.0', [{
        path: 'secret.ts',
        bytes: txt('export const key="sk-abcdefghijklmnopqrstuvwxyz123456"'),
      }]),
    );
    r = await publishRequest(data, env, a, 'secret', secret.commitSha);
    expect((await r.json() as any).error).toBe('scan_blocked');
  }));
test('a secret is refused in a file of any name or encoding, and a random value there takes a reason', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const key = 'sk-' + 'abcdefghijklmnopqrstuvwxyz123456', random = 'aB9dE8fG7hI6jK5lM4nO3pQ2rS1tU0vW9xY8zZ7aB6cD5';
    const send = async (slug: string, path: string, bytes: Uint8Array, waivers: object[] = []) => {
      const built = await uploadTree(data, env, a, files(slug, '1.0.0', [{ path, bytes }]));
      const r = await publishRequest(data, env, a, slug, built.commitSha, { waivers });
      return { status: r.status, findings: (await r.json() as any).findings };
    };
    const refused = (path: string, line: number, kind: string) => ({ status: 422, findings: [{ path, line, kind }] });
    expect(await send('jsx', 'panel.jsx', txt(`\nconst key = '${key}'`))).toEqual(refused('panel.jsx', 2, 'openai_key'));
    expect(await send('latin', 'a.js', Buffer.from(`// caf\xe9 ${key}`, 'latin1'))).toEqual(refused('a.js', 1, 'openai_key'));
    expect(await send('picture', 'logo.png', Buffer.from(`\x89PNG\0${key}\0`, 'latin1'))).toEqual(refused('logo.png', 0, 'openai_key'));
    expect(await send('drawing', 'a.svg', txt(`<g id="${random}"/>`))).toEqual(refused('a.svg', 1, 'high_entropy'));
    expect((await send('drawing', 'a.svg', txt(`<g id="${random}"/>`), [{ path: 'a.svg', line: 1, reason: 'layer id' }])).status).toBe(201);
  }));
test('simulated first-publish collision deletes provisional tar', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), built = await uploadTree(data, env, a, files());
    const r = await publishRequest(data, env, a, 'demo', built.commitSha, {}, async () => {
      await data.db.insert(repos).values({ ownerId: a.publisher.id, slug: 'demo' });
    });
    expect(r.status).toBe(409);
    expect((await r.json() as any).error).toBe('head_moved');
    expect(await data.db.select().from(repos)).toHaveLength(1);
    expect((await env.TARS.list()).objects).toHaveLength(0);
  }));
test('fork release preserves reachable objects after origin removal', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), b = await publisher(data, env, 'bob');
    const built = await uploadTree(data, env, a, files());
    const origin = await (await publishRequest(data, env, a, 'demo', built.commitSha)).json() as any;
    const manifest = { id: 'fork', name: 'Fork', version: '1.0.0', apiVersion: 1, forkedFrom: 'alice/demo@1.0.0' };
    const fork = await uploadTree(data, env, b, [{ path: 'manifest.json', bytes: txt(JSON.stringify(manifest)) }, {
      path: 'index.ts',
      bytes: txt('export default 2'),
    }, { path: 'nested/readme.md', bytes: txt('nested file\n') }], { parents: [built.commitSha] });
    const r = await publishRequest(data, env, b, 'fork', fork.commitSha, { originReleaseId: origin.release.id });
    expect(r.status).toBe(201);
    const body = await r.json() as any;
    expect((await data.db.select().from(extensions).where(eq(extensions.repoId, origin.repo.repoId)))[0]?.forkCount)
      .toBe(1);
    expect(body.repo.forkedFrom).toEqual({
      repoId: origin.repo.repoId,
      handle: 'alice',
      slug: 'demo',
      releaseId: origin.release.id,
      version: '1.0.0',
    });
    await data.db.update(repos).set({ moderation: 'removed' }).where(eq(repos.id, origin.repo.repoId));
    const inherited = built.snap.files.find((x) => x.path === 'nested/readme.md')!.sha;
    expect(
      (await data.db.select().from(releaseObjects).where(eq(releaseObjects.releaseId, body.release.id))).some((x) =>
        x.sha === inherited
      ),
    ).toBe(true);
    await data.db.update(objectLeases).set({ expiresAt: new Date(0) }).where(eq(objectLeases.userId, b.id));
    const present = await presentShas(data.db, b.id, [inherited], { repoId: body.repo.repoId }, env.OBJECTS);
    expect(present.has(inherited)).toBe(true);
  }));
test('yank, patch, tombstone, moderation and reports', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), first = await uploadTree(data, env, a, files());
    const initial = await (await publishRequest(data, env, a, 'demo', first.commitSha)).json() as any;
    const app = createApp({ data: () => data });
    const json = (body: unknown) => ({
      method: 'POST',
      headers: { ...a.headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });
    let r = await app.request('/v1/repos/alice/demo/releases/1.0.0/yank', json({}), env);
    expect(r.status).toBe(200);
    expect((await r.json() as any).repo.latest).toBeNull();
    r = await app.request('/v1/repos/alice/demo', {
      method: 'PATCH',
      headers: { ...a.headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ visibility: 'unlisted', listing: { tagline: 'Changed' } }),
    }, env);
    expect((await r.json() as any).tagline).toBe('Changed');
    r = await app.request(
      '/v1/admin/repos/' + initial.repo.repoId + '/moderation',
      json({ action: 'hide', reason: 'review' }),
      env,
    );
    // The owner is signed in but not an admin.
    expect(r.status).toBe(403);
    const operator = await seedAdmin(data, env);
    const admin = (action: string, reason: string) => ({
      method: 'POST',
      headers: { ...operator.headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ action, reason }),
    });
    r = await app.request('/v1/admin/repos/' + initial.repo.repoId + '/moderation', admin('hide', 'review'), env);
    expect(r.status).toBe(200);
    r = await app.request('/v1/store/x/alice/demo/report', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ reason: 'problem' }),
    }, env);
    expect(r.status).toBe(404);
    await app.request('/v1/admin/repos/' + initial.repo.repoId + '/moderation', admin('unhide', 'cleared'), env);
    r = await app.request('/v1/store/x/alice/demo/report', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ reason: 'problem' }),
    }, env);
    expect(r.status).toBe(204);
    expect(await data.db.select().from(reports)).toHaveLength(1);
    r = await app.request('/v1/repos/alice/demo', { method: 'DELETE', headers: a.headers }, env);
    expect(r.status).toBe(204);
    expect(await data.db.select().from(moderationLog)).toHaveLength(4);
    const mine = await app.request('/v1/me/repos', { headers: a.headers }, env);
    expect((await mine.json() as any).items).toHaveLength(0);
  }));
test('waived entropy is stored and invalid waiver is rejected', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const random = 'aB9dE8fG7hI6jK5lM4nO3pQ2rS1tU0vW9xY8zZ7aB6cD5';
    const built = await uploadTree(
      data,
      env,
      a,
      files('entropy', '1.0.0', [{ path: 'secret.ts', bytes: txt(`export const sample = "${random}";`) }]),
    );
    let r = await publishRequest(data, env, a, 'entropy', built.commitSha, {
      waivers: [{ path: 'wrong.ts', line: 1, reason: 'test value' }],
    });
    expect(r.status).toBe(400);
    r = await publishRequest(data, env, a, 'entropy', built.commitSha, {
      waivers: [{ path: 'secret.ts', line: 1, reason: 'test value' }],
    });
    expect(r.status).toBe(201);
    const [row] = await data.db.select().from((await import('../src/db/schema')).releases);
    expect(row?.scanWaivers).toEqual([{ path: 'secret.ts', line: 1, kind: 'high_entropy', reason: 'test value' }]);
  }));
test('fork rejects unchanged tree and self origin', () =>
  withData(async (data) => {
    const env = makeEnv(data),
      a = await publisher(data, env, 'alice'),
      b = await publisher(data, env, 'bob'),
      built = await uploadTree(data, env, a, files());
    const origin = await (await publishRequest(data, env, a, 'demo', built.commitSha)).json() as any;
    const self = await uploadTree(data, env, a, files('self'), { parents: [built.commitSha] });
    let r = await publishRequest(data, env, a, 'self', self.commitSha, { originReleaseId: origin.release.id });
    expect((await r.json() as any).error).toBe('self_origin');
    // An unchanged tree carries the origin's manifest id, so publish detects the tree first.
    const same = await uploadTree(data, env, b, files(), { parents: [built.commitSha] });
    r = await publishRequest(data, env, b, 'demo', same.commitSha, { originReleaseId: origin.release.id });
    expect((await r.json() as any).error).toBe('same_as_origin');
  }));
test('yank selects previous non-yanked release', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), first = await uploadTree(data, env, a, files('demo', '1.0.0', [], ['clipboard']));
    const one = await (await publishRequest(data, env, a, 'demo', first.commitSha)).json() as any;
    const second = await uploadTree(data, env, a, files('demo', '2.0.0', [], ['network']), { parents: [first.commitSha] });
    const r = await publishRequest(data, env, a, 'demo', second.commitSha, { version: '2.0.0' });
    expect(r.status).toBe(201);
    expect((await r.json() as any).repo.permissions).toEqual(['network']);
    const yank = await createApp({ data: () => data }).request('/v1/repos/alice/demo/releases/2.0.0/yank', {
      method: 'POST',
      headers: a.headers,
    }, env);
    const yanked = await yank.json() as any;
    expect(yanked.repo.latest.id).toBe(one.release.id);
    expect(yanked.repo.permissions).toEqual(['clipboard']);
  }));
test('missing walked object, file cap and publish counter', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const built = await uploadTree(data, env, a, files());
    await env.OBJECTS.delete(`objects/${built.snap.files.find((x) => x.path === 'nested/readme.md')!.sha}`);
    let r = await publishRequest(data, env, a, 'demo', built.commitSha);
    expect(r.status).toBe(422);
    expect((await r.json() as any).error).toBe('object_missing');
    const again = await uploadTree(data, env, a, files());
    const { consume } = await import('../src/abuse');
    for (let i = 0; i < 19; i++) await consume(data.db, 'publish_user_hour', a.id);
    r = await publishRequest(data, env, a, 'demo', again.commitSha);
    expect(r.status).toBe(429);
    expect((await r.json() as any).error).toBe('rate_limited');
    expect((await env.TARS.list()).objects).toHaveLength(0);
  }));
test('401 files is limit_exceeded', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice');
    const { hashObject, encodeTree, encodeCommit, encodeLoose } = await import('@powermove/registry/git');
    const blob = txt('x');
    const blobSha = await hashObject('blob', blob);
    const manifest = txt(JSON.stringify({ id: 'many', name: 'Many', version: '1.0.0', apiVersion: 1 }));
    const manifestSha = await hashObject('blob', manifest);
    const entries = Array.from(
      { length: 400 },
      (_, i) => ({ mode: '100644' as const, name: `f${String(i).padStart(3, '0')}.txt`, sha: blobSha }),
    );
    entries.push({ mode: '100644', name: 'manifest.json', sha: manifestSha });
    const treeBody = encodeTree(entries), treeSha = await hashObject('tree', treeBody);
    const ident = { name: 'alice', email: `alice@${env.HANDLE_MAIL_DOMAIN}`, time: 1, tz: '+0000' };
    const commitBody = encodeCommit({ tree: treeSha, parents: [], author: ident, committer: ident, message: 'many' }),
      commitSha = await hashObject('commit', commitBody);
    const form = new FormData();
    for (
      const x of [
        { sha: blobSha, type: 'blob' as const, body: blob },
        { sha: manifestSha, type: 'blob' as const, body: manifest },
        { sha: treeSha, type: 'tree' as const, body: treeBody },
        { sha: commitSha, type: 'commit' as const, body: commitBody },
      ]
    ) {
      form.append(
        x.sha,
        new Blob([new Uint8Array(await encodeLoose(x.type, x.body))], { type: 'application/x-git-loose-object' }),
        'object',
      );
    }
    expect(
      (await createApp({ data: () => data }).request(
        '/v1/objects',
        { method: 'POST', headers: a.headers, body: form },
        env,
      )).status,
    ).toBe(200);
    const r = await publishRequest(data, env, a, 'many', commitSha);
    expect(r.status).toBe(422);
    expect(await r.json() as any).toEqual({ error: 'limit_exceeded', code: 'too_many_files' });
  }));
test('icon is content addressed and served with bounded cache', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), built = await uploadTree(data, env, a, files());
    const r = await publishRequest(data, env, a, 'demo', built.commitSha, { iconPng: iconPng() });
    expect(r.status).toBe(201);
    const listing = (await r.json() as any).repo;
    expect(listing.iconUrl).toContain('/v1/store/icons/');
    const image = await createApp({ data: () => data }).request(listing.iconUrl, {}, env);
    expect(image.status).toBe(200);
    expect(image.headers.get('Cache-Control')).toBe('public, max-age=300');
    expect(image.headers.get('Content-Type')).toBe('image/png');
    const app = createApp({ data: () => data });
    await data.db.update(repos).set({ moderation: 'hidden' }).where(eq(repos.id, listing.repoId));
    expect((await app.request(listing.iconUrl, {}, env)).status).toBe(404);
    const ownerImage = await app.request(listing.iconUrl, { headers: a.headers }, env);
    expect(ownerImage.status).toBe(200);
    expect(ownerImage.headers.get('Cache-Control')).toBe('private, no-store');
    await data.db.update(repos).set({ moderation: 'removed' }).where(eq(repos.id, listing.repoId));
    expect((await app.request(listing.iconUrl, { headers: a.headers }, env)).status).toBe(404);
  }));
test('an icon is a PNG whose first chunk is a standard header with no side over 1024 pixels', async () => {
  const bucket = new FakeR2(), stored = async () => (await bucket.list()).objects.length;
  for (const accepted of [iconPng(), iconPng(1, 1), iconPng(ICON_MAX_SIDE, ICON_MAX_SIDE), iconPng(64, 64, { depth: 1, colour: 0 }), iconPng(64, 64, { interlace: 1 })]) {
    expect(await storeIcon(bucket, accepted)).toMatch(/^[a-f0-9]{64}\.png$/);
  }
  const kept = await stored();
  const refused = [
    iconPng(ICON_MAX_SIDE + 1, 64), iconPng(64, ICON_MAX_SIDE + 1), iconPng(16384, 16384, { depth: 1, colour: 0 }), iconPng(0, 64), iconPng(64, 0),
    iconPng(0xffffffff, 0xffffffff), iconPng(64, 64, { type: 'IDAT' }), iconPng(64, 64, { length: 12 }), iconPng(64, 64, { colour: 5 }),
    iconPng(64, 64, { depth: 16, colour: 3 }), iconPng(64, 64, { depth: 4, colour: 6 }), iconPng(64, 64, { interlace: 2 }),
    // The signature alone, and a header cut short.
    btoa(String.fromCharCode(137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 0)), btoa(atob(iconPng()).slice(0, 32)),
  ];
  for (const icon of refused) {
    await expect(storeIcon(bucket, icon)).rejects.toMatchObject({ body: { error: 'bad_request', detail: 'invalid PNG' } });
  }
  expect(await stored()).toBe(kept);
});
test('an icon is stored when its publish commits, not when the commit fails', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), first = await uploadTree(data, env, a, files());
    const icons = async () => (await env.ICONS.list()).objects.map((object) => object.key);
    const refused = await publishRequest(data, env, a, 'demo', first.commitSha, { iconPng: iconPng(32, 32) }, async () => {
      await data.db.insert(repos).values({ ownerId: a.publisher.id, slug: 'demo' });
    });
    expect([refused.status, await icons()]).toEqual([409, []]);
    await data.db.delete(repos);
    const published = await publishRequest(data, env, a, 'demo', first.commitSha, { iconPng: iconPng(32, 32) });
    const key = (await published.json() as any).repo.iconUrl.replace('/v1/store/icons/', 'icons/');
    expect([published.status, await icons()]).toEqual([201, [key]]);
    const next = await uploadTree(data, env, a, files('demo', '2.0.0'), { parents: [first.commitSha] });
    const lost = await publishRequest(data, env, a, 'demo', next.commitSha, { version: '2.0.0', iconPng: iconPng(48, 48) }, async () => {
      await data.db.update(refs).set({ sha: 'f'.repeat(40) });
    });
    expect([lost.status, await icons()]).toEqual([409, [key]]);
  }));
test('listing edits are held to an hourly pace per account, and a refused one stores no icon', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), b = await publisher(data, env, 'bob');
    const app = createApp({ data: () => data });
    for (const [actor, slug] of [[a, 'demo'], [b, 'other']] as const) {
      const built = await uploadTree(data, env, actor, files(slug));
      expect((await publishRequest(data, env, actor, slug, built.commitSha)).status).toBe(201);
    }
    const patch = (actor: typeof a, slug: string, body: unknown) => app.request(`/v1/repos/${actor.publisher.handle}/${slug}`, {
      method: 'PATCH', headers: { ...actor.headers, 'Content-Type': 'application/json' }, body: JSON.stringify(body),
    }, env);
    const limit = RULES.listing_patch_user.limit;
    for (let i = 0; i < limit; i++) {
      expect((await patch(a, 'demo', { listing: { tagline: `Edit ${i}` } })).status).toBe(200);
    }
    const refused = await patch(a, 'demo', { listing: { tagline: 'One more' }, iconPng: iconPng() });
    expect([refused.status, refused.headers.get('Retry-After') !== null, await refused.json()]).toEqual([429, true, { error: 'rate_limited' }]);
    expect((await env.ICONS.list()).objects).toHaveLength(0);
    expect((await data.db.select().from(extensions).where(eq(extensions.slug, 'demo')))[0]?.tagline).toBe(`Edit ${limit - 1}`);
    // Another account's edits are counted apart.
    expect((await patch(b, 'other', { iconPng: iconPng() })).status).toBe(200);
    expect((await env.ICONS.list()).objects).toHaveLength(1);
  }));
test('main ref changed before commit causes head_moved and tar cleanup', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), first = await uploadTree(data, env, a, files());
    const published = await publishRequest(data, env, a, 'demo', first.commitSha);
    expect(published.status).toBe(201);
    const next = await uploadTree(data, env, a, files('demo', '2.0.0'), { parents: [first.commitSha] });
    const winner = 'f'.repeat(40);
    const r = await publishRequest(data, env, a, 'demo', next.commitSha, { version: '2.0.0' }, async () => {
      await data.db.update(refs).set({ sha: winner });
    });
    expect(r.status).toBe(409);
    expect(await r.json() as any).toEqual({ error: 'head_moved', head: winner });
    expect((await env.TARS.list()).objects).toHaveLength(1);
  }));
test('unleased commit and subtree are rejected before content validation', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    const foreign = await uploadTree(
      data,
      env,
      bob,
      files('secret', '1.0.0', [{
        path: 'private.txt',
        bytes: txt('AWS_SECRET_ACCESS_KEY=abcdef1234567890abcdef1234567890'),
      }]),
    );
    let response = await publishRequest(data, env, alice, 'secret', foreign.commitSha);
    expect(response.status).toBe(422);
    expect(await response.json() as any).toEqual({ error: 'commit_missing' });
    const ownCommit = await uploadTree(data, env, alice, files('secret'), { treeOverride: foreign.snap.treeSha });
    response = await publishRequest(data, env, alice, 'secret', ownCommit.commitSha);
    expect(response.status).toBe(422);
    expect(await response.json() as any).toEqual({ error: 'object_missing', shas: [foreign.snap.treeSha] });
  }));
test('yanked release cannot be the origin of a new fork', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    const original = await uploadTree(data, env, alice, files());
    const published = await (await publishRequest(data, env, alice, 'demo', original.commitSha)).json() as any;
    const app = createApp({ data: () => data });
    expect(
      (await app.request('/v1/repos/alice/demo/releases/1.0.0/yank', { method: 'POST', headers: alice.headers }, env))
        .status,
    ).toBe(200);
    const fork = await uploadTree(data, env, bob, [
      {
        path: 'manifest.json',
        bytes: txt(
          JSON.stringify({ id: 'fork', name: 'Fork', version: '1.0.0', apiVersion: 1, forkedFrom: 'alice/demo@1.0.0' }),
        ),
      },
      { path: 'index.ts', bytes: txt('export default 2') },
    ], { parents: [original.commitSha] });
    const response = await publishRequest(data, env, bob, 'fork', fork.commitSha, {
      originReleaseId: published.release.id,
    });
    expect(response.status).toBe(404);
    expect(await response.json() as any).toEqual({ error: 'not_found' });
  }));
test('GC claim before pin aborts publish without a dangling release', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const built = await uploadTree(data, env, alice, files());
    const response = await publishRequest(data, env, alice, 'demo', built.commitSha, {}, async () => {
      await data.db.update(objectLeases).set({ expiresAt: new Date(0) });
      await data.db.update((await import('../src/db/schema')).objects).set({ lastSeenAt: new Date(0) });
      const claimed = await (await import('../src/gc')).claimGcCandidates(data);
      expect(claimed.length).toBeGreaterThan(0);
      await (await import('../src/gc')).sweepClaimed(data, env, claimed);
    });
    expect(response.status).toBe(422);
    expect((await response.json() as any).error).toBe('object_missing');
    expect(await data.db.select().from(releaseObjects)).toHaveLength(0);
    expect((await env.TARS.list()).objects).toHaveLength(0);
  }));
test('file route serves a blob at the 2 MiB boundary', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const content = new Uint8Array(2 * 1024 * 1024);
    const built = await uploadTree(data, env, alice, files('big', '1.0.0', [{ path: 'large.txt', bytes: content }]));
    expect((await publishRequest(data, env, alice, 'big', built.commitSha)).status).toBe(201);
    const response = await createApp({ data: () => data }).request(
      '/v1/store/x/alice/big/r/1.0.0/file/large.txt',
      {},
      env,
    );
    expect(response.status).toBe(200);
    expect((await response.arrayBuffer()).byteLength).toBe(content.length);
  }));
test('walk stops when repeated blobs exceed the tree byte limit', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const payload = new Uint8Array(2 * 1024 * 1024);
    const sha = await hashObject('blob', payload);
    const manifest = txt(JSON.stringify({ id: 'large', name: 'Large', version: '1.0.0', apiVersion: 1 }));
    const manifestSha = await hashObject('blob', manifest);
    const entries = Array.from({ length: 5 }, (_, i) => ({ mode: '100644' as const, name: `f${i}.txt`, sha }));
    entries.push({ mode: '100644', name: 'manifest.json', sha: manifestSha });
    const treeBody = encodeTree(entries), treeSha = await hashObject('tree', treeBody);
    const identity = { name: 'alice', email: `alice@${env.HANDLE_MAIL_DOMAIN}`, time: 1, tz: '+0000' };
    const commitBody = encodeCommit({
      tree: treeSha,
      parents: [],
      author: identity,
      committer: identity,
      message: 'large',
    });
    const commitSha = await hashObject('commit', commitBody);
    const form = new FormData();
    for (
      const entry of [
        { sha, type: 'blob' as const, body: payload },
        { sha: manifestSha, type: 'blob' as const, body: manifest },
        { sha: treeSha, type: 'tree' as const, body: treeBody },
        { sha: commitSha, type: 'commit' as const, body: commitBody },
      ]
    ) {
      form.append(
        entry.sha,
        new Blob([new Uint8Array(await encodeLoose(entry.type, entry.body))], {
          type: 'application/x-git-loose-object',
        }),
        'object',
      );
    }
    expect(
      (await createApp({ data: () => data }).request('/v1/objects', {
        method: 'POST',
        headers: alice.headers,
        body: form,
      }, env)).status,
    ).toBe(200);
    const response = await publishRequest(data, env, alice, 'large', commitSha);
    expect(await response.json() as any).toEqual({ error: 'limit_exceeded', code: 'tree_too_large' });
  }));
test('later release cannot invent store lineage', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const first = await uploadTree(data, env, alice, files());
    expect((await publishRequest(data, env, alice, 'demo', first.commitSha)).status).toBe(201);
    const second = await uploadTree(data, env, alice, [
      {
        path: 'manifest.json',
        bytes: txt(
          JSON.stringify({ id: 'demo', name: 'Demo', version: '2.0.0', apiVersion: 1, forkedFrom: 'other/repo@1.0.0' }),
        ),
      },
      { path: 'index.ts', bytes: txt('export default 2') },
    ], { parents: [first.commitSha] });
    const response = await publishRequest(data, env, alice, 'demo', second.commitSha, { version: '2.0.0' });
    expect(response.status).toBe(400);
    expect((await response.json() as any).error).toBe('manifest_invalid');
  }));
test('a commit whose acknowledgement is lost keeps its tar; a failed one with no readable outcome keeps it too', () =>
  withData(async (data) => {
    const env = makeEnv(data), a = await publisher(data, env, 'alice'), built = await uploadTree(data, env, a, files());
    let armed = false, unreadable = false;
    const db = new Proxy(data.db, {
      get: (target, key, receiver) => key === 'select' && unreadable && armed
        ? () => { throw new Error('connection lost'); }
        : Reflect.get(target, key, receiver),
    });
    const flaky = { ...data, db, tx: async <T>(fn: (tx: typeof data.db) => Promise<T>) => {
      if (armed && unreadable) throw new Error('connection lost');
      const result = await data.tx(fn);
      if (armed) throw new Error('acknowledgement lost');
      return result;
    } };
    const app = createApp({ data: () => flaky, beforeCommit: async () => { armed = true; } });
    const put = (version: string, commitSha: string) => app.request(`/v1/repos/alice/demo/releases`, {
      method: 'PUT', headers: { ...a.headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ version, commitSha, listing: { name: 'Demo', tagline: 'Example', category: 'tools' }, waivers: [] }),
    }, env);
    // Committed, then the acknowledgement is lost: the release row exists, so its tar stays and installs work.
    expect((await put('1.0.0', built.commitSha)).status).toBe(500);
    armed = false;
    const [release] = await data.db.select().from(releases);
    expect(release).toBeDefined();
    expect((await createApp({ data: () => data }).request(`/v1/store/releases/${release!.id}/tar`, {}, env)).status).toBe(200);
    // The commit fails and the check can't read: nothing is known, so the tar stays.
    const next = await uploadTree(data, env, a, files('demo', '1.0.1'), { parents: [built.commitSha] });
    unreadable = true;
    expect((await put('1.0.1', next.commitSha)).status).toBe(500);
    expect(await data.db.select().from(releases)).toHaveLength(1);
    expect((await env.TARS.list()).objects).toHaveLength(2);
  }));
test('moderation: removal is final, and publish rechecks removal, origin and based-on under its locks', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    const app = createApp({ data: () => data }), operator = await seedAdmin(data, env);
    const first = await uploadTree(data, env, alice, files());
    const origin = await (await publishRequest(data, env, alice, 'demo', first.commitSha)).json() as any;
    // A repo removed between validation and the locked commit is not published.
    const second = await uploadTree(data, env, alice, files('demo', '1.0.1'), { parents: [first.commitSha] });
    const removedMidway = await publishRequest(data, env, alice, 'demo', second.commitSha, { version: '1.0.1' }, async () => {
      await data.db.update(repos).set({ moderation: 'removed' }).where(eq(repos.id, origin.repo.repoId));
    });
    expect(removedMidway.status).toBe(410);
    expect(await removedMidway.json() as any).toEqual({ error: 'gone', reason: 'removed' });
    expect(await data.db.select().from(releases)).toHaveLength(1);
    // Removed stays removed: hide and unhide refuse, and the page stays gone.
    const moderate = (action: string) => app.request(`/v1/admin/repos/${origin.repo.repoId}/moderation`, {
      method: 'POST', headers: { ...operator.headers, 'Content-Type': 'application/json' }, body: JSON.stringify({ action, reason: 'x' }),
    }, env);
    expect((await moderate('hide')).status).toBe(410);
    expect((await moderate('unhide')).status).toBe(410);
    expect((await moderate('remove')).status).toBe(200);
    expect((await app.request('/v1/store/x/alice/demo', {}, env)).status).toBe(410);
    // A fork whose origin is yanked after validation is refused at commit.
    await data.db.update(repos).set({ moderation: 'none' }).where(eq(repos.id, origin.repo.repoId));
    const forkFiles = (version: string) => [
      { path: 'manifest.json', bytes: txt(JSON.stringify({ id: 'fork', name: 'Fork', version, apiVersion: 1, forkedFrom: 'alice/demo@1.0.0' })) },
      { path: 'index.ts', bytes: txt(`export default "${version}"`) },
    ];
    const fork = await uploadTree(data, env, bob, forkFiles('1.0.0'), { parents: [first.commitSha] });
    const yankedMidway = await publishRequest(data, env, bob, 'fork', fork.commitSha, { originReleaseId: origin.release.id }, async () => {
      await data.db.update(releases).set({ yankedAt: new Date() }).where(eq(releases.id, origin.release.id));
    });
    expect(yankedMidway.status).toBe(404);
    expect(await data.db.select().from(repos).where(eq(repos.slug, 'fork'))).toHaveLength(0);
    // A based-on release hidden after validation is refused at commit.
    await data.db.update(releases).set({ yankedAt: null }).where(eq(releases.id, origin.release.id));
    const forked = await (await publishRequest(data, env, bob, 'fork', fork.commitSha, { originReleaseId: origin.release.id })).json() as any;
    const later = await uploadTree(data, env, bob, forkFiles('1.0.1'), { parents: [fork.commitSha] });
    const hiddenMidway = await publishRequest(data, env, bob, 'fork', later.commitSha, { version: '1.0.1', basedOnReleaseId: origin.release.id }, async () => {
      await data.db.update(repos).set({ moderation: 'hidden' }).where(eq(repos.id, origin.repo.repoId));
    });
    expect(hiddenMidway.status).toBe(400);
    expect(await data.db.select().from(releases).where(eq(releases.repoId, forked.repo.repoId))).toHaveLength(1);
  }));
test('after a yank of the newest release, the owner publishes on the head detail reports', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    const app = createApp({ data: () => data });
    const one = await uploadTree(data, env, alice, files('demo', '1.0.0'));
    expect((await publishRequest(data, env, alice, 'demo', one.commitSha)).status).toBe(201);
    const two = await uploadTree(data, env, alice, files('demo', '1.0.1'), { parents: [one.commitSha] });
    expect((await publishRequest(data, env, alice, 'demo', two.commitSha, { version: '1.0.1' })).status).toBe(201);
    expect((await app.request('/v1/repos/alice/demo/releases/1.0.1/yank', { method: 'POST', headers: alice.headers }, env)).status).toBe(200);
    const detail = await (await app.request('/v1/store/x/alice/demo?api=4', { headers: alice.headers }, env)).json() as any;
    expect(detail.latest.version).toBe('1.0.0');
    expect(detail.head).toBe(two.commitSha);
    expect('head' in (await (await app.request('/v1/store/x/alice/demo?api=4', { headers: bob.headers }, env)).json() as any)).toBe(false);
    // The latest installable release's commit is not the head: publishing on it is refused.
    const stale = await uploadTree(data, env, alice, files('demo', '1.0.2'), { parents: [one.commitSha] });
    expect((await publishRequest(data, env, alice, 'demo', stale.commitSha, { version: '1.0.2' })).status).toBe(409);
    const three = await uploadTree(data, env, alice, files('demo', '1.0.2'), { parents: [detail.head] });
    expect((await publishRequest(data, env, alice, 'demo', three.commitSha, { version: '1.0.2' })).status).toBe(201);
  }));
test('publish refuses what native admission or its compiler would, and v4-only contributions below apiVersion 4', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const base = { id: 'demo', name: 'Demo', version: '1.0.0', apiVersion: 3 };
    const attempt = async (manifest: Uint8Array | Record<string, unknown>, extra: { path: string; bytes: Uint8Array }[] = []) => {
      const built = await uploadTree(data, env, alice, [
        { path: 'manifest.json', bytes: manifest instanceof Uint8Array ? manifest : txt(JSON.stringify({ ...base, ...manifest })) },
        { path: 'index.ts', bytes: txt('export default 1\n') }, ...extra,
      ]);
      const response = await publishRequest(data, env, alice, 'demo', built.commitSha);
      return [response.status, (await response.json() as any).error];
    };
    expect(await attempt({ apiVersion: 4, entry: 'panel.tsx' })).toEqual([400, 'manifest_invalid']);
    expect(await attempt({ icon: 'icon.png' })).toEqual([400, 'manifest_invalid']);
    expect(await attempt({ reason: 'x'.repeat(141) })).toEqual([400, 'manifest_invalid']);
    expect(await attempt({}, [{ path: 'a:b.ts', bytes: txt('x') }])).toEqual([400, 'tree_invalid']);
    expect(await attempt(txt(JSON.stringify(base) + ' '.repeat(1024 * 1024)))).toEqual([400, 'manifest_invalid']);
    expect(await attempt(new Uint8Array([0xef, 0xbb, 0xbf, ...txt(JSON.stringify(base))]))).toEqual([400, 'manifest_invalid']);
    expect(await attempt({ contributes: ['slots'] })).toEqual([400, 'manifest_invalid']);
    expect(await attempt({ apiVersion: 4, entry: 'index.ts', contributes: [['slots']] })).toEqual([400, 'manifest_invalid']);
    expect(await attempt({ icon: 'icon.png', reason: 'x'.repeat(140) }, [{ path: 'icon.png', bytes: txt('png') }])).toEqual([201, undefined]);
  }));
test('publish refuses the trees and manifests the Mac refuses (each was published before)', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), app = createApp({ data: () => data });
    const base = { id: 'demo', name: 'Demo', version: '1.0.0', apiVersion: 3 };
    /** A tree built by hand, folder by folder, so nothing is left out the way snapshot leaves dot and dependency folders out. */
    const attempt = async (manifest: string, extra: Record<string, string> = {}) => {
      const all: Record<string, string> = { 'manifest.json': manifest, 'index.ts': 'export default 1\n', ...extra };
      const objects: [string, Uint8Array][] = [];
      const write = async (prefix: string): Promise<string> => {
        const names = new Map<string, boolean>();
        for (const path of Object.keys(all).filter((p) => p.startsWith(prefix))) {
          const rest = path.slice(prefix.length), slash = rest.indexOf('/');
          names.set(slash < 0 ? rest : rest.slice(0, slash), slash >= 0);
        }
        const entries = await Promise.all([...names].map(async ([name, folder]) => {
          if (folder) return { mode: '40000' as const, name, sha: await write(`${prefix}${name}/`) };
          const body = txt(all[prefix + name]!), sha = await hashObject('blob', body);
          objects.push([sha, await encodeLoose('blob', body)]);
          return { mode: '100644' as const, name, sha };
        }));
        const body = encodeTree(entries), sha = await hashObject('tree', body);
        objects.push([sha, await encodeLoose('tree', body)]);
        return sha;
      };
      const treeSha = await write('');
      const built = await uploadTree(data, env, alice, files('demo'), { treeOverride: treeSha });
      for (let at = 0; at < objects.length; at += 32) {
        const form = new FormData();
        for (const [sha, bytes] of objects.slice(at, at + 32)) form.append(sha, new Blob([new Uint8Array(bytes)], { type: 'application/x-git-loose-object' }), 'object');
        expect((await app.request('/v1/objects', { method: 'POST', headers: alice.headers, body: form }, env)).status).toBe(200);
      }
      const response = await publishRequest(data, env, alice, 'demo', built.commitSha);
      return [response.status, (await response.json() as any).error];
    };
    const json = (fields: Record<string, unknown>) => JSON.stringify({ ...base, ...fields });
    expect(await attempt(json({}), { 'Lib/a.ts': 'x', 'lib/b.ts': 'x' })).toEqual([400, 'tree_invalid']);
    expect(await attempt(json({}), { 'Node_Modules/needed.ts': 'x' })).toEqual([400, 'tree_invalid']);
    expect(await attempt(json({}), { [`${'d/'.repeat(65)}x.ts`]: 'x' })).toEqual([400, 'tree_invalid']);
    expect(await attempt(json({ name: '   ' }))).toEqual([400, 'manifest_invalid']);
    expect(await attempt(json({ nativeStyle: 'glass' }))).toEqual([400, 'manifest_invalid']);
    expect(await attempt('{"id":"demo","name":"Demo","version":"1.0.0","apiVersion":3.0}')).toEqual([400, 'manifest_invalid']);
    expect(await attempt(`${json({}).slice(0, -1)},"extra":1e400}`)).toEqual([400, 'manifest_invalid']);
    // As deep as History walks is fine.
    expect(await attempt(json({}), { [`${'d/'.repeat(64)}x.ts`]: 'x' })).toEqual([201, undefined]);
  }));
test('a path no ustar header holds is refused as too long, not a failed publish', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    // The fixture builds trees through snapshot, which refuses the name; this tree is made by hand.
    const name = `${'a'.repeat(98)}.ts`, long = txt('x'), base = files('long');
    const blobs = await Promise.all([...base.filter((f) => !f.path.includes('/')), { path: name, bytes: long }].map(async (f) => ({ ...f, sha: await hashObject('blob', f.bytes) })));
    const tree = encodeTree(blobs.map((b) => ({ mode: '100644', name: b.path, sha: b.sha })));
    const treeSha = await hashObject('tree', tree);
    const built = await uploadTree(data, env, alice, base, { treeOverride: treeSha });
    const form = new FormData();
    for (const [sha, bytes] of [[treeSha, await encodeLoose('tree', tree)], [blobs.at(-1)!.sha, await encodeLoose('blob', long)]] as const) {
      form.append(sha, new Blob([new Uint8Array(bytes)], { type: 'application/x-git-loose-object' }), 'object');
    }
    expect((await createApp({ data: () => data }).request('/v1/objects', { method: 'POST', headers: alice.headers, body: form }, env)).status).toBe(200);
    const response = await publishRequest(data, env, alice, 'long', built.commitSha);
    expect(response.status).toBe(422);
    expect(await response.json() as unknown).toEqual({ error: 'limit_exceeded', code: 'path_too_long' });
  }));
test('the file route reads its path from the route, in a repo named file too', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const built = await uploadTree(data, env, alice, files('file', '1.0.0', [{ path: 'file/a b%.ts', bytes: txt('spaced') }]));
    expect((await publishRequest(data, env, alice, 'file', built.commitSha)).status).toBe(201);
    const app = createApp({ data: () => data });
    const index = await app.request('/v1/store/x/alice/file/r/1.0.0/file/index.ts', {}, env);
    expect(index.status).toBe(200);
    expect(await index.text()).toBe('export default 1\n');
    const nested = await app.request(`/v1/store/x/alice/file/r/1.0.0/file/${encodeURIComponent('file/a b%.ts')}`, {}, env);
    expect(await nested.text()).toBe('spaced');
    expect((await app.request('/v1/store/x/alice/file/r/1.0.0/file/file/a%20b%25.ts', {}, env)).status).toBe(200);
    expect((await app.request('/v1/store/x/alice/file/r/1.0.0/file/missing.ts', {}, env)).status).toBe(404);
  }));
