import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { walkDir } from '@powermove/registry/node';
import { type BuiltinPlan, publishBuiltins, publishExtensions } from '../scripts/lib/publish-builtins';
import { v1Desktop, v1Missing } from '../scripts/lib/v1-ref';

/** The built-ins come from a v1 checkout; without one these tests are skipped, saying why. */
const v1 = v1Missing({ paths: ['src/extensions'] });
if (v1) console.warn(`skipping the v1 built-ins tests: ${v1}`);
import { createApp } from '../src/app';
import { extensions, releases, repos } from '../src/db/schema';
import { withData } from './db';
import { makeEnv } from './env';
import { publisher } from './publish-fixture';
const root = resolve(v1Desktop, 'src/extensions');
const expectedCategories: Record<string, BuiltinPlan['category']> = {
  'effects-basic': 'effects',
  inspector: 'panels',
  'keymap-default': 'commands',
  'layers-3d': 'layers',
  mods: 'panels',
  'theme-default': 'themes',
  timeline: 'panels',
  toolbar: 'panels',
  'transitions-basic': 'transitions',
  viewer: 'panels',
};
test.skipIf(v1 !== null)('publishes ten built-ins, skips unchanged versions, and requires a bump for changed trees', () =>
  withData(async (data) => {
    const env = makeEnv(data);
    const actor = await publisher(data, env, 'powermove');
    const app = createApp({ data: () => data });
    const dirs = (await readdir(root, { withFileTypes: true }))
      .filter((entry) => entry.isDirectory() && !entry.name.startsWith('.'))
      .map((entry) => resolve(root, entry.name)).sort();
    const fetcher = async (input: string | URL | Request, init?: RequestInit) =>
      app.request(new URL(String(input)).pathname, init, env);
    const options = { fetch: fetcher, dirs, token: actor.token, origin: 'https://cloud.test', appVersion: '1.0.1' };
    const first = await publishBuiltins(options);
    expect(first).toHaveLength(10);
    expect(first.every((plan) => plan.status === 'published')).toBe(true);
    expect(Object.fromEntries(first.map((plan) => [plan.coordinate.split('/')[1], plan.category]))).toEqual(
      expectedCategories,
    );
    const repoRows = await data.db.select().from(repos);
    expect(repoRows).toHaveLength(10);
    expect(repoRows.every((repo) => repo.ownerId === actor.publisher.id)).toBe(true);
    const listings = await data.db.select().from(extensions);
    expect(listings).toHaveLength(10);
    for (const repo of repoRows) {
      const listing = listings.find((item) => item.repoId === repo.id)!;
      expect(listing.handle).toBe('powermove');
      expect(listing.category).toBe(expectedCategories[repo.slug]);
      expect(listing.licence).toBe('AGPL-3.0-or-later');
    }
    const second = await publishBuiltins(options);
    expect(second).toHaveLength(10);
    expect(second.every((plan) => plan.status === 'skipped')).toBe(true);
    expect(await data.db.select().from(releases)).toHaveLength(10);
    const originalReadDir = walkDir;
    await expect(publishBuiltins({
      ...options,
      dirs: [resolve(root, 'timeline')],
      readDir: async (dir) => {
        const files = await originalReadDir(dir);
        return files.map((file) =>
          file.path === 'manifest.json'
            ? file
            : file.path === 'index.ts'
            ? { ...file, bytes: new TextEncoder().encode(new TextDecoder().decode(file.bytes) + '\n// changed\n') }
            : file
        );
      },
    })).rejects.toThrow('bump the version in manifest.json');
    expect(await data.db.select().from(releases)).toHaveLength(10);
  }));

/** A v1 built-in as the v1 app shipped them: apiVersion 1, no permissions, writing to the project. */
test('a legacy built-in publishes as apiVersion 3, declaring the permissions its code uses', () =>
  withData(async (data) => {
    const env = makeEnv(data);
    const actor = await publisher(data, env, 'powermove');
    const app = createApp({ data: () => data });
    const fetcher = async (input: string | URL | Request, init?: RequestInit) => app.request(new URL(String(input)).pathname, init, env);
    const root = await mkdtemp(join(tmpdir(), 'pm-builtins-'));
    try {
      const dir = join(root, 'legacy-layers');
      await mkdir(dir);
      await writeFile(join(dir, 'manifest.json'), JSON.stringify({ id: 'legacy-layers', name: 'Legacy Layers', version: '1.0.0', apiVersion: 1, entry: 'index.ts', contributes: ['layers', 'commands'], author: 'powermove' }));
      await writeFile(join(dir, 'index.ts'), "export function activate(api: any) {\n  api.commands.register({ id: 'add', run: () => api.project.apply({ type: 'add_layer' }) });\n}\n");
      const options = { fetch: fetcher, dirs: [dir], token: actor.token, origin: 'https://cloud.test' };
      // The rule stands: the same tree, unmigrated, is refused before anything is sent.
      await expect(publishExtensions({ ...options, handle: 'powermove' })).rejects.toThrow('needs the project:write permission');
      const plans = await publishBuiltins({ ...options, appVersion: '1.0.1' });
      expect(plans.map((plan) => plan.status)).toEqual(['published']);
      const [release] = await data.db.select().from(releases);
      expect(release!.apiVersion).toBe(3);
      const response = await app.request(`/v1/store/x/powermove/legacy-layers/r/${release!.version}/file/manifest.json?api=3`, {}, env);
      expect(response.status).toBe(200);
      const manifest = await response.json() as { apiVersion: number; permissions: string[]; contributes: string[] };
      expect(manifest).toMatchObject({ apiVersion: 3, permissions: ['project:write'], contributes: ['layers', 'commands'] });
      expect(release!.permissions).toEqual(['project:write']);
      expect(release!.files.map((file) => file.path)).toEqual(['index.ts', 'manifest.json']);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }));
