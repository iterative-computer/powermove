import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { Admin, Me, Store } from '@powermove/registry/wire';
import { createApp } from '../src/app';
import { extensions, moderationLog, publishers, releases, repos } from '../src/db/schema';
import type { Data } from '../src/db/client';
import { withData } from './db';
import { makeEnv } from './env';
import { seedAdmin } from './helpers';
import { files, iconPng, publisher, publishRequest, uploadTree, v4Files } from './publish-fixture';

const json = async (response: Response) => response.json() as Promise<any>;
function client(data: Data, env: CloudflareBindings) {
  const app = createApp({ data: () => data });
  const send = async (method: string, path: string, headers: Record<string, string> = {}, body?: unknown) =>
    app.request(path, { method, headers: { 'Content-Type': 'application/json', ...headers }, ...(body !== undefined && { body: JSON.stringify(body) }) }, env);
  return {
    send,
    profile: async (handle: string, api = 4) => Store.Publisher.Res.parse(await json(await send('GET', `/v1/store/publishers/${handle}?api=${api}`))),
    save: (headers: Record<string, string>, body: unknown) => send('PATCH', '/v1/me/profile', headers, body),
  };
}
const icons = async (env: CloudflareBindings) => (await env.ICONS.list()).objects.map((object) => object.key);

test('a publisher page shows only what they chose, never their account, and their public extensions by installs', () =>
  withData(async (data) => {
    const env = makeEnv(data), { send, profile, save } = client(data, env);
    const alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    for (const slug of ['quiet', 'loved', 'unlisted', 'hidden']) {
      const built = await uploadTree(data, env, alice, files(slug));
      expect((await publishRequest(data, env, alice, slug, built.commitSha)).status).toBe(201);
    }
    const panel = await uploadTree(data, env, alice, v4Files());
    expect((await publishRequest(data, env, alice, 'panel', panel.commitSha)).status).toBe(201);
    const other = await uploadTree(data, env, bob, files('other'));
    await publishRequest(data, env, bob, 'other', other.commitSha);
    await data.db.update(extensions).set({ installCount: 9 }).where(eq(extensions.slug, 'loved'));
    await data.db.update(repos).set({ visibility: 'unlisted' }).where(eq(repos.slug, 'unlisted'));
    await data.db.update(repos).set({ moderation: 'hidden' }).where(eq(repos.slug, 'hidden'));

    // Nothing said yet: the account's own name ("Jude") and address stay private.
    const before = await send('GET', '/v1/store/publishers/alice?api=4');
    expect(await before.clone().text()).not.toMatch(/Jude|example\.com/);
    expect(await profile('alice')).toMatchObject({ handle: 'alice', name: null, bio: null, link: null, avatarUrl: null });
    const listed = (await profile('alice')).items.map((item) => item.slug);
    expect(listed[0]).toBe('loved');
    expect([...listed].sort()).toEqual(['loved', 'panel', 'quiet']);
    // Their releases, newest first, of those same extensions; a withdrawn one is gone.
    const [quiet] = await data.db.select().from(repos).where(eq(repos.slug, 'quiet'));
    await data.db.update(releases).set({ notes: 'First.', publishedAt: new Date('2030-01-01') }).where(eq(releases.repoId, quiet!.id));
    const news = (await profile('alice')).releases;
    expect(news[0]).toEqual({ repoId: quiet!.id, version: '1.0.0', notes: 'First.', publishedAt: '2030-01-01T00:00:00.000Z' });
    expect(news.map((release) => release.repoId).sort()).toEqual((await profile('alice')).items.map((item) => item.repoId).sort());
    expect((await profile('alice', 3)).releases).toHaveLength(2);
    // An app from before apiVersion 4 isn't shown what it can't run.
    expect((await profile('alice', 3)).items.map((item) => item.slug).sort()).toEqual(['loved', 'quiet']);

    const saved = await save(alice.headers, { name: ' Alice Kim ', bio: 'Glows and grain.', link: 'https://alice.design', avatarPng: iconPng() });
    expect(saved.status).toBe(200);
    const { publisher: mine } = Me.Profile.Res.parse(await json(saved));
    expect(mine.name).toBe('Alice Kim');
    expect(await profile('alice')).toMatchObject({ name: 'Alice Kim', bio: 'Glows and grain.', link: 'https://alice.design', avatarUrl: mine.avatarUrl });
    // Every listing and the account itself carry the same face.
    expect((await json(await send('GET', '/v1/store/x/alice/loved'))).owner).toMatchObject({ name: 'Alice Kim', avatarUrl: mine.avatarUrl });
    expect((await json(await send('GET', '/v1/me', alice.headers))).publisher.avatarUrl).toBe(mine.avatarUrl);
    expect((await send('GET', mine.avatarUrl!)).status).toBe(200);
    expect((await profile('bob')).name).toBeNull();
    await data.db.update(releases).set({ yankedAt: new Date() }).where(eq(releases.repoId, quiet!.id));
    expect((await profile('alice')).releases.some((release) => release.repoId === quiet!.id)).toBe(false);

    expect((await send('GET', '/v1/store/publishers/nobody')).status).toBe(404);
  }));

test('a profile keeps what an edit leaves out, clears what it empties, and drops a picture nobody shows', () =>
  withData(async (data) => {
    const env = makeEnv(data), { send, profile, save } = client(data, env);
    const alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    await save(alice.headers, { name: 'Alice', bio: 'Hi', avatarPng: iconPng() });
    await save(bob.headers, { avatarPng: iconPng() });
    expect(await icons(env)).toHaveLength(1);
    await save(alice.headers, { bio: '' });
    expect(await profile('alice')).toMatchObject({ name: 'Alice', bio: null });
    expect((await profile('alice')).avatarUrl).not.toBeNull();
    // Bob still shows the same bytes.
    await save(alice.headers, { avatarPng: null });
    expect((await profile('alice')).avatarUrl).toBeNull();
    expect(await icons(env)).toHaveLength(1);
    const url = (await profile('bob')).avatarUrl!;
    await save(bob.headers, { avatarPng: iconPng(32, 32) });
    expect(await icons(env)).toHaveLength(1);
    expect((await send('GET', url)).status).toBe(404);

    // Closing the account takes the person off the Store; the handle stays taken.
    await save(bob.headers, { name: 'Bob', link: 'https://bob.example' });
    expect((await send('DELETE', '/v1/me', bob.headers)).status).toBe(204);
    expect((await send('GET', '/v1/store/publishers/bob')).status).toBe(404);
    expect(await icons(env)).toHaveLength(0);
    const [row] = await data.db.select().from(publishers).where(eq(publishers.handle, 'bob'));
    expect(row).toMatchObject({ name: null, bio: null, link: null, avatarKey: null });
  }));

test('a picture someone else is just storing outlives the edit that drops it', () =>
  withData(async (data) => {
    const env = makeEnv(data), { send, profile, save } = client(data, env);
    const alice = await publisher(data, env, 'alice'), bob = await publisher(data, env, 'bob');
    await save(alice.headers, { avatarPng: iconPng() });
    // Bob saves the same bytes after Alice's removal found nobody showing them, before they are gone.
    const remove = env.ICONS.delete.bind(env.ICONS);
    let bobs: ReturnType<typeof save> | undefined;
    env.ICONS.delete = async (key) => {
      bobs ??= save(bob.headers, { avatarPng: iconPng() });
      await Promise.race([bobs, Bun.sleep(200)]);
      await remove(key);
    };
    expect((await save(alice.headers, { avatarPng: null })).status).toBe(200);
    expect((await bobs!).status).toBe(200);
    expect((await send('GET', (await profile('bob')).avatarUrl!)).status).toBe(200);
  }));

test('a profile takes only plain lines, https pages and a name that is not Powermove', () =>
  withData(async (data) => {
    const env = makeEnv(data), { profile, save } = client(data, env);
    const alice = await publisher(data, env, 'alice'), team = await publisher(data, env, 'powermove');
    expect((await save({}, { name: 'x' })).status).toBe(401);
    for (const body of [
      { name: 'a'.repeat(51) }, { bio: 'a'.repeat(161) }, { bio: 'two\nlines' }, { name: 'flip\u202eped' },
      { link: 'http://alice.design' }, { link: 'javascript:alert(1)' }, { link: 'https://me:pw@alice.design' }, { link: 'https://localhost' }, { link: 'alice.design' },
      { avatarPng: btoa('not a png') },
    ]) {
      expect((await save(alice.headers, body)).status).toBe(400);
    }
    const passing = await save(alice.headers, { name: 'Ｐower-Move Team' });
    expect((await json(passing)).error).toBe('name_reserved');
    expect(await profile('alice')).toMatchObject({ name: null, bio: null, link: null, avatarUrl: null });
    expect((await save(team.headers, { name: 'Powermove' })).status).toBe(200);
  }));

test('an admin empties a profile, once in the log; nobody else can', () =>
  withData(async (data) => {
    const env = makeEnv(data), { send, profile, save } = client(data, env);
    const alice = await publisher(data, env, 'alice'), admin = await seedAdmin(data, env);
    await save(alice.headers, { name: 'Rude', bio: 'Rude', avatarPng: iconPng() });
    const path = `/v1/admin/publishers/${alice.publisher.id}/profile`;
    expect((await send('DELETE', path, alice.headers)).status).toBe(403);
    for (let i = 0; i < 2; i++) {
      const cleared = Admin.ClearProfile.Res.parse(await json(await send('DELETE', path, admin.headers)));
      expect(cleared).toMatchObject({ bio: null, link: null, publisher: { name: null, avatarUrl: null } });
    }
    expect(await profile('alice')).toMatchObject({ name: null, bio: null, avatarUrl: null });
    expect(await icons(env)).toHaveLength(0);
    expect((await data.db.select().from(moderationLog)).map((row) => row.action)).toEqual(['clear_profile']);
  }));
