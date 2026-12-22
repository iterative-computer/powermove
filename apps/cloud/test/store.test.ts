import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { type ListingDto, Store } from '@powermove/registry/wire';
import { createApp } from '../src/app';
import { neonData } from '../src/db/client';
import { extensions, featured, releases, repos } from '../src/db/schema';
import { withData } from './db';
import { makeEnv } from './env';
import { files, publisher, publishRequest, uploadTree, v4Files } from './publish-fixture';
const enc = new TextEncoder();
const post = (body: unknown, headers: Record<string, string> = {}) => ({
  method: 'POST',
  headers: { ...headers, 'Content-Type': 'application/json' },
  body: JSON.stringify(body),
});
const json = async (response: Response) => response.json() as Promise<any>;
test('browse returns a clean internal error without a database binding', async () => {
  const response = await createApp({ data: (env) => neonData(env.DATABASE_URL) }).request(
    '/v1/store/browse',
    {},
    { APP_ORIGIN: 'https://cloud.trypowermove.com' } as CloudflareBindings,
  );
  expect(response.status).toBe(500);
  expect(await json(response)).toEqual({ error: 'internal' });
});
test('browse, search, category, cursor, sort and fork lineage', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    const built = await uploadTree(data, env, alice, files('demo'));
    const first = await json(
      await publishRequest(data, env, alice, 'demo', built.commitSha, {
        listing: { name: 'Aurora Glow', tagline: 'Color bloom', category: 'effects' },
      }),
    );
    const secondBuilt = await uploadTree(data, env, alice, files('spark'));
    const second = await json(
      await publishRequest(data, env, alice, 'spark', secondBuilt.commitSha, {
        listing: { name: 'Spark Trail', tagline: 'Bright glow', category: 'effects' },
      }),
    );
    const forkBuilt = await uploadTree(data, env, bob, [
      {
        path: 'manifest.json',
        bytes: enc.encode(
          JSON.stringify({ id: 'fork', name: 'Fork', version: '1.0.0', apiVersion: 1, forkedFrom: 'alice/demo@1.0.0' }),
        ),
      },
      { path: 'index.ts', bytes: enc.encode('export default 2') },
    ], { parents: [built.commitSha] });
    const fork = await json(
      await publishRequest(data, env, bob, 'fork', forkBuilt.commitSha, {
        originReleaseId: first.release.id,
        listing: { name: 'Aurora Fork', tagline: 'A remix', category: 'tools' },
      }),
    );
    await data.db.insert(featured).values([{ repoId: second.repo.repoId, section: 'featured', position: 1 }, {
      repoId: first.repo.repoId,
      section: 'featured',
      position: 0,
    }, { repoId: fork.repo.repoId, section: 'picks', position: 0 }]);
    const app = createApp({ data: () => data });
    const browse = Store.Browse.Res.parse(await json(await app.request('/v1/store/browse', {}, env)));
    expect(browse.sections.map((s) => s.id)).toEqual(['featured', 'picks', 'new', 'effects', 'tools']);
    expect(browse.sections[0]?.items.map((i) => i.repoId)).toEqual([first.repo.repoId, second.repo.repoId]);
    expect(browse.sections[1]?.items[0]?.forkedFrom?.repoId).toBe(first.repo.repoId);
    const word = await json(await app.request('/v1/store/extensions?q=glow', {}, env));
    expect(word.items.map((x: ListingDto) => x.repoId).sort()).toEqual([first.repo.repoId, second.repo.repoId].sort());
    const prefix = await json(await app.request('/v1/store/extensions?q=Aur', {}, env));
    expect(prefix.items.map((x: ListingDto) => x.repoId).sort()).toEqual([first.repo.repoId, fork.repo.repoId].sort());
    for (const literal of ['%25', '_', '%5C']) {
      expect((await json(await app.request(`/v1/store/extensions?q=${literal}`, {}, env))).items).toHaveLength(0);
    }
    const category = await json(await app.request('/v1/store/extensions?category=tools', {}, env));
    expect(category.items.map((x: ListingDto) => x.repoId)).toEqual([fork.repo.repoId]);
    for (const sort of ['new', 'installs', 'name']) {
      const full = await json(await app.request(`/v1/store/extensions?sort=${sort}`, {}, env));
      const seen: string[] = [];
      let cursor: string | null = null;
      do {
        const page: any = await json(
          await app.request(`/v1/store/extensions?sort=${sort}&limit=1${cursor ? `&cursor=${cursor}` : ''}`, {}, env),
        );
        seen.push(...page.items.map((x: ListingDto) => x.repoId));
        cursor = page.nextCursor;
      } while (cursor);
      expect(seen).toEqual(full.items.map((x: ListingDto) => x.repoId));
      expect(new Set(seen).size).toBe(seen.length);
    }
  }));
test('release and detail routes follow lifecycle and yanked releases fall back', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    const built = await uploadTree(data, env, alice, files('demo'));
    const first = await json(await publishRequest(data, env, alice, 'demo', built.commitSha));
    const nextBuilt = await uploadTree(
      data,
      env,
      alice,
      files('demo', '2.0.0', [{ path: 'extra.txt', bytes: enc.encode('new') }]),
      { parents: [built.commitSha] },
    );
    const next = await json(await publishRequest(data, env, alice, 'demo', nextBuilt.commitSha, { version: '2.0.0' }));
    const app = createApp({ data: () => data });
    const repoId = first.repo.repoId, releaseId = next.release.id;
    const changed = await json(
      await app.request(`/v1/store/compare?base=${first.release.id}&head=${releaseId}`, {}, env),
    );
    expect(changed.files).toContainEqual({ path: 'extra.txt', status: 'added' });
    expect(changed.files).toContainEqual({ path: 'manifest.json', status: 'modified' });
    const paths = [
      '/v1/store/x/alice/demo/r/2.0.0',
      '/v1/store/x/alice/demo/r/2.0.0/tree',
      '/v1/store/x/alice/demo/r/2.0.0/tar',
      '/v1/store/x/alice/demo/r/2.0.0/file/index.ts',
      `/v1/store/releases/${releaseId}`,
      `/v1/store/releases/${releaseId}/tree`,
      `/v1/store/releases/${releaseId}/tar`,
      `/v1/store/compare?base=${first.release.id}&head=${releaseId}`,
    ];
    const check = async (expected: {
      browse: boolean;
      detail: number;
      content: number;
      state: string;
      latest: string | null;
    }, headers: Record<string, string> = {}) => {
      const browse = await json(await app.request('/v1/store/browse', { headers }, env));
      expect(browse.sections.find((s: any) => s.id === 'new').items.some((i: any) => i.repoId === repoId)).toBe(
        expected.browse,
      );
      expect((await app.request('/v1/store/x/alice/demo', { headers }, env)).status).toBe(expected.detail);
      for (const path of paths) {
        expect((await app.request(path, { headers }, env)).status).toBe(expected.content);
      }
      const versions = await json(
        await app.request('/v1/store/versions', post({ items: [{ repoId, releaseId }] }, headers), env),
      );
      expect(versions.items[0].state).toBe(expected.state);
      expect(versions.items[0].ownerPublisherId).toBe(alice.publisher.id);
      expect(versions.items[0].latest?.releaseId ?? null).toBe(expected.latest);
    };
    await check({ browse: true, detail: 200, content: 200, state: 'ok', latest: releaseId });
    await data.db.update(repos).set({ visibility: 'unlisted' }).where(eq(repos.id, repoId));
    await check({ browse: false, detail: 200, content: 200, state: 'ok', latest: releaseId });
    await data.db.update(repos).set({ visibility: 'public', moderation: 'hidden' }).where(eq(repos.id, repoId));
    await check({ browse: false, detail: 404, content: 404, state: 'hidden', latest: null }, bob.headers);
    await check({ browse: false, detail: 200, content: 200, state: 'hidden', latest: null }, alice.headers);
    expect(
      (await app.request('/v1/store/x/alice/demo/r/2.0.0/tar', { headers: alice.headers }, env)).headers.get(
        'Cache-Control',
      ),
    ).toBe('private, no-store');
    expect(
      (await app.request('/v1/store/x/alice/demo/r/2.0.0/file/index.ts', { headers: alice.headers }, env)).headers.get(
        'Cache-Control',
      ),
    ).toBe('private, no-store');
    await data.db.update(repos).set({ moderation: 'removed' }).where(eq(repos.id, repoId));
    await check({ browse: false, detail: 410, content: 410, state: 'removed', latest: null });
    await data.db.update(repos).set({ moderation: 'none', tombstonedAt: new Date() }).where(eq(repos.id, repoId));
    await check({ browse: false, detail: 410, content: 410, state: 'tombstoned', latest: null });
    await data.db.update(repos).set({ tombstonedAt: null }).where(eq(repos.id, repoId));
    await data.db.update(releases).set({ yankedAt: new Date() }).where(eq(releases.id, releaseId));
    await data.db.update(extensions).set({ latestReleaseId: first.release.id }).where(eq(extensions.repoId, repoId));
    expect((await app.request('/v1/store/x/alice/demo', {}, env)).status).toBe(200);
    for (const path of paths) {
      expect((await app.request(path, {}, env)).status).toBe(410);
    }
    const versions = await json(
      await app.request(
        '/v1/store/versions',
        post({ items: [{ repoId, releaseId }, { repoId: crypto.randomUUID(), releaseId }] }),
        env,
      ),
    );
    expect(versions.items[0]).toMatchObject({
      state: 'ok',
      current: { yanked: true },
      latest: { releaseId: first.release.id },
    });
    expect(versions.items[1]).toMatchObject({
      state: 'removed',
      ownerPublisherId: null,
      latest: null,
      handle: null,
      slug: null,
    });
    await data.db.update(releases).set({ yankedAt: new Date() }).where(eq(releases.id, first.release.id));
    await data.db.update(extensions).set({ latestReleaseId: null }).where(eq(extensions.repoId, repoId));
    const onlyYanked = await json(
      await app.request('/v1/store/versions', post({ items: [{ repoId, releaseId }] }), env),
    );
    expect(onlyYanked.items[0].latest).toBeNull();
  }));
test('an app that names no extension API is not offered releases it cannot run', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), app = createApp({ data: () => data });
    const plainBuilt = await uploadTree(data, env, alice, files('plain'));
    await publishRequest(data, env, alice, 'plain', plainBuilt.commitSha);
    const demoBuilt = await uploadTree(data, env, alice, files('demo'));
    const first = await json(await publishRequest(data, env, alice, 'demo', demoBuilt.commitSha));
    const nextBuilt = await uploadTree(data, env, alice, v4Files('demo', '2.0.0'), { parents: [demoBuilt.commitSha] });
    const next = await json(await publishRequest(data, env, alice, 'demo', nextBuilt.commitSha, { version: '2.0.0' }));
    const panelBuilt = await uploadTree(data, env, alice, v4Files('panel'));
    await publishRequest(data, env, alice, 'panel', panelBuilt.commitSha);
    const offered = async (query: string) => {
      const browse = await json(await app.request(`/v1/store/browse${query}`, {}, env));
      const listed = await json(await app.request(`/v1/store/extensions${query}`, {}, env));
      const detail = await json(await app.request(`/v1/store/x/alice/demo${query}`, {}, env));
      const versions = await json(
        await app.request(`/v1/store/versions${query}`, post({ items: [{ repoId: first.repo.repoId, releaseId: first.release.id }] }), env),
      );
      return {
        browse: browse.sections.find((s: any) => s.id === 'new').items.map((i: any) => i.slug).sort(),
        listed: listed.items.map((i: any) => i.slug).sort(),
        latest: detail.latest?.version ?? null,
        releases: detail.releases.map((r: any) => r.version),
        update: versions.items[0].latest?.releaseId ?? null,
      };
    };
    // A mixed repo stays listed for an older app, with its newest release that app can run.
    const legacy = { browse: ['demo', 'plain'], listed: ['demo', 'plain'], latest: '1.0.0', releases: ['1.0.0'], update: first.release.id };
    expect(await offered('')).toEqual(legacy);
    expect(await offered('?api=3')).toEqual(legacy);
    expect(await offered('?api=4')).toEqual({
      browse: ['demo', 'panel', 'plain'],
      listed: ['demo', 'panel', 'plain'],
      latest: '2.0.0',
      releases: ['2.0.0', '1.0.0'],
      update: next.release.id,
    });
  }));
test('file headers, comparison, path rejection and install count lifecycle', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice');
    const built = await uploadTree(data, env, alice, files('demo'));
    const published = await json(await publishRequest(data, env, alice, 'demo', built.commitSha));
    const app = createApp({ data: () => data }), repoId = published.repo.repoId, releaseId = published.release.id;
    const path = '/v1/store/x/alice/demo/r/1.0.0/file/index.ts';
    const response = await app.request(path, {}, env);
    expect(response.status).toBe(200);
    expect(response.headers.get('Content-Type')).toBe('text/plain; charset=utf-8');
    expect(response.headers.get('X-Content-Type-Options')).toBe('nosniff');
    expect(response.headers.get('Content-Security-Policy')).toBe('sandbox');
    expect(response.headers.get('Cache-Control')).toBe('public, no-cache');
    expect(response.headers.get('ETag')).toBeTruthy();
    expect(await response.text()).toBe('export default 1\n');
    const tar = await app.request('/v1/store/x/alice/demo/r/1.0.0/tar', {}, env);
    expect(tar.headers.get('Content-Type')).toBe('application/gzip');
    expect(tar.headers.get('X-Tar-Sha256')).toBe(published.release.tarSha256);
    expect(tar.headers.get('X-Tree-Sha')).toBe(published.release.treeSha);
    expect(tar.headers.get('Cache-Control')).toBe('public, no-cache');
    expect(tar.headers.get('ETag')).toBe(`\"${published.release.tarSha256}\"`);
    for (const suffix of ['../index.ts', '%2e%2e/index.ts', '%2findex.ts']) {
      const status = (await app.request(path.replace('index.ts', suffix), {}, env)).status;
      expect([400, 404]).toContain(status);
    }
    const tree = await json(await app.request('/v1/store/x/alice/demo/r/1.0.0/tree', {}, env));
    expect(tree.files).toEqual(built.snap.files);
    const compared = await json(await app.request(`/v1/store/compare?base=${releaseId}&head=${releaseId}`, {}, env));
    expect(compared.counts).toEqual({ added: 0, removed: 0, modified: 0 });
    expect((await app.request('/v1/installs', {}, env)).status).toBe(401);
    expect((await app.request('/v1/installs', post({ repoId, releaseId }), env)).status).toBe(401);
    expect((await app.request(`/v1/installs/${repoId}`, { method: 'DELETE' }, env)).status).toBe(401);
    // What each report did, and the count it left.
    expect(await json(await app.request('/v1/installs', post({ repoId, releaseId }, alice.headers), env))).toEqual({ changed: true, installCount: 1 });
    expect(await json(await app.request('/v1/installs', post({ repoId, releaseId }, alice.headers), env))).toEqual({ changed: false, installCount: 1 });
    let listed = await json(await app.request('/v1/installs', { headers: alice.headers }, env));
    expect(listed.items).toHaveLength(1);
    expect((await data.db.select().from(extensions))[0]?.installCount).toBe(1);
    expect(await json(await app.request(`/v1/installs/${repoId}`, { method: 'DELETE', headers: alice.headers }, env)))
      .toEqual({ changed: true, installCount: 0 });
    expect(await json(await app.request(`/v1/installs/${repoId}`, { method: 'DELETE', headers: alice.headers }, env)))
      .toEqual({ changed: false, installCount: 0 });
    listed = await json(await app.request('/v1/installs', { headers: alice.headers }, env));
    expect(listed.items).toHaveLength(0);
    expect((await data.db.select().from(extensions))[0]?.installCount).toBe(0);
    await app.request('/v1/installs', post({ repoId, releaseId }, alice.headers), env);
    const settings = await app.request('/v1/me/settings', {
      method: 'PATCH',
      headers: { ...alice.headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ rememberInstalls: false }),
    }, env);
    expect(settings.status).toBe(200);
    expect((await data.db.select().from(extensions))[0]?.installCount).toBe(0);
    expect(await json(await app.request('/v1/installs', post({ repoId, releaseId }, alice.headers), env))).toEqual({ changed: false, installCount: 0 });
    expect((await json(await app.request('/v1/installs', { headers: alice.headers }, env))).items).toHaveLength(0);
  }));
test('every Store list and owner view takes the newest compatible release, its permissions, and hides the rest', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), app = createApp({ data: () => data });
    const v3 = await uploadTree(data, env, alice, files('demo'));
    const first = await json(await publishRequest(data, env, alice, 'demo', v3.commitSha));
    const v4 = await uploadTree(data, env, alice, v4Files('demo', '2.0.0', 'export function activate(ctx) { ctx.net.fetch("https://example.com") }\n', ['network']), { parents: [v3.commitSha] });
    const next = await json(await publishRequest(data, env, alice, 'demo', v4.commitSha, { version: '2.0.0' }));
    const only = await uploadTree(data, env, alice, v4Files('panel'));
    const panel = await json(await publishRequest(data, env, alice, 'panel', only.commitSha));
    await data.db.insert(featured).values([{ section: 'featured', repoId: first.repo.repoId, position: 0 }, { section: 'picks', repoId: first.repo.repoId, position: 0 }]);
    const get = async (path: string, headers: Record<string, string> = {}) => json(await app.request(path, { headers }, env));
    for (const [query, version, permissions] of [['', '1.0.0', []], ['?api=3', '1.0.0', []], ['?api=4', '2.0.0', ['network']]] as const) {
      const browse = await get(`/v1/store/browse${query}`);
      for (const id of ['featured', 'picks', 'new', 'tools']) {
        const item = browse.sections.find((s: any) => s.id === id).items.find((i: any) => i.slug === 'demo');
        expect([id, item.latest.version, item.permissions]).toEqual([id, version, permissions]);
      }
      for (const path of [`/v1/store/extensions${query}`, `/v1/store/extensions${query ? `${query}&` : '?'}q=demo`]) {
        const item = (await get(path)).items.find((i: any) => i.slug === 'demo');
        expect([item.latest.version, item.permissions]).toEqual([version, permissions]);
      }
      const detail = await get(`/v1/store/x/alice/demo${query}`);
      expect([detail.latest.version, detail.permissions]).toEqual([version, permissions]);
      const mine = (await get(`/v1/me/repos${query}`, alice.headers)).items;
      expect(mine.find((i: any) => i.slug === 'demo').latest.version).toBe(version);
      expect(mine.some((i: any) => i.slug === 'panel')).toBe(query === '?api=4');
      expect((await app.request(`/v1/store/x/alice/panel${query}`, {}, env)).status).toBe(query === '?api=4' ? 200 : 404);
    }
    // Direct reads by id or coordinate hold to the app's api too: an older app reads no release it can't run.
    for (const path of [`/v1/store/releases/${next.release.id}`, `/v1/store/releases/${next.release.id}/tree`, `/v1/store/releases/${next.release.id}/tar`,
      `/v1/store/releases/${next.release.id}/objects`, '/v1/store/x/alice/demo/r/2.0.0', '/v1/store/x/alice/demo/r/2.0.0/file/index.tsx',
      `/v1/store/compare?base=${first.release.id}&head=${next.release.id}`]) {
      const at = async (api: string) => (await app.request(`${path}${path.includes('?') ? '&' : '?'}${api}`, {}, env)).status;
      expect([path, await at('api=3'), await at(''), await at('api=4')]).toEqual([path, 404, 404, 200]);
    }
    // Installs: an app adds, moves, lists and removes only installs of releases it can run.
    const install = (body: { repoId: string; releaseId: string }, query = '') =>
      app.request(`/v1/installs${query}`, post(body, alice.headers), env);
    expect((await install({ repoId: panel.repo.repoId, releaseId: panel.release.id })).status).toBe(404);
    expect((await get('/v1/installs?api=4', alice.headers)).items).toHaveLength(0);
    expect(await json(await install({ repoId: panel.repo.repoId, releaseId: panel.release.id }, '?api=4'))).toEqual({ changed: true, installCount: 1 });
    expect((await get('/v1/installs', alice.headers)).items).toHaveLength(0);
    expect((await get('/v1/installs?api=4', alice.headers)).items.map((i: any) => i.releaseId)).toEqual([panel.release.id]);
    // The 2.0.0 install another Mac reported stays when an older app reports 1.0.0 or removes the extension.
    expect(await json(await install({ repoId: next.repo.repoId, releaseId: next.release.id }, '?api=4'))).toEqual({ changed: true, installCount: 1 });
    expect(await json(await install({ repoId: first.repo.repoId, releaseId: first.release.id }))).toEqual({ changed: false, installCount: 1 });
    const removed = await app.request(`/v1/installs/${first.repo.repoId}`, { method: 'DELETE', headers: alice.headers }, env);
    expect(await json(removed)).toEqual({ changed: false, installCount: 1 });
    expect((await get('/v1/installs?api=4', alice.headers)).items.map((i: any) => i.releaseId).sort()).toEqual([next.release.id, panel.release.id].sort());
  }));
test('the owner reads every release and the head, kept by no cache; public metadata is revalidated on every use', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), app = createApp({ data: () => data });
    const v3 = await uploadTree(data, env, alice, files('demo'));
    expect((await publishRequest(data, env, alice, 'demo', v3.commitSha)).status).toBe(201);
    const v4 = await uploadTree(data, env, alice, v4Files('demo', '2.0.0'), { parents: [v3.commitSha] });
    expect((await publishRequest(data, env, alice, 'demo', v4.commitSha, { version: '2.0.0' })).status).toBe(201);
    expect((await app.request('/v1/repos/alice/demo/releases/2.0.0/yank', { method: 'POST', headers: alice.headers }, env)).status).toBe(200);
    const only = await uploadTree(data, env, alice, v4Files('panel'));
    expect((await publishRequest(data, env, alice, 'panel', only.commitSha)).status).toBe(201);
    // An app on apiVersion 3 publishing on the page: the withdrawn 2.0.0, which it can't run, is still above it.
    const owned = await app.request('/v1/store/x/alice/demo?api=3', { headers: alice.headers }, env);
    expect(owned.headers.get('Cache-Control')).toBe('private, no-store');
    const page = await json(owned);
    expect([page.head, page.releases.map((r: any) => [r.version, r.yankedAt !== null])]).toEqual([v4.commitSha, [['2.0.0', true], ['1.0.0', false]]]);
    const anonymous = await app.request('/v1/store/x/alice/demo?api=3', {}, env);
    expect([anonymous.headers.get('Cache-Control'), anonymous.headers.get('Vary')]).toEqual(['no-cache', 'Authorization, Cookie']);
    const shown = await json(anonymous);
    expect(['head' in shown, shown.releases.map((r: any) => r.version)]).toEqual([false, ['1.0.0']]);
    // A repo with only releases the app can't run is hidden from everyone but its owner.
    expect((await app.request('/v1/store/x/alice/panel?api=3', {}, env)).status).toBe(404);
    expect((await json(await app.request('/v1/store/x/alice/panel?api=3', { headers: alice.headers }, env))).head).toBe(only.commitSha);
    for (const path of ['/v1/store/browse', '/v1/store/extensions', '/v1/store/x/alice/demo/r/1.0.0']) {
      expect([path, (await app.request(path, {}, env)).headers.get('Cache-Control')]).toEqual([path, 'no-cache']);
      expect([path, (await app.request(path, { headers: alice.headers }, env)).headers.get('Cache-Control')]).toEqual([path, 'private, no-store']);
    }
  }));
test('one strict api parser: every Store route refuses a malformed api', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), app = createApp({ data: () => data });
    const built = await uploadTree(data, env, alice, files('demo'));
    const published = await json(await publishRequest(data, env, alice, 'demo', built.commitSha));
    const paths = ['/v1/store/browse', '/v1/store/extensions', '/v1/store/x/alice/demo', `/v1/store/releases/${published.release.id}`,
      `/v1/store/releases/${published.release.id}/objects`, '/v1/me/repos', '/v1/installs'];
    for (const api of ['bad', '0', '1001', '4.1', '0x4', '5']) {
      for (const path of paths) {
        expect([path, api, (await app.request(`${path}?api=${api}`, { headers: alice.headers }, env)).status]).toEqual([path, api, 400]);
      }
      const versions = await app.request(`/v1/store/versions?api=${api}`, { method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ items: [] }) }, env);
      expect(versions.status).toBe(400);
    }
  }));
test('cursors carry UTF-8 names', () =>
  withData(async (data) => {
    const env = makeEnv(data), alice = await publisher(data, env, 'alice'), app = createApp({ data: () => data });
    for (const [slug, name] of [['one', '日本語の拡張'], ['two', 'エフェクト'], ['three', 'ツール']] as const) {
      const built = await uploadTree(data, env, alice, files(slug));
      await publishRequest(data, env, alice, slug, built.commitSha, { listing: { name, tagline: 'Example', category: 'tools' } });
    }
    const names: string[] = [];
    let cursor: string | null = null;
    do {
      const page: any = await json(await app.request(`/v1/store/extensions?sort=name&limit=1${cursor ? `&cursor=${cursor}` : ''}`, {}, env));
      names.push(...page.items.map((i: any) => i.name));
      cursor = page.nextCursor;
      if (cursor) expect(cursor).toMatch(/^[A-Za-z0-9_-]+$/);
    } while (cursor);
    expect(names).toEqual(['エフェクト', 'ツール', '日本語の拡張']);
  }));
