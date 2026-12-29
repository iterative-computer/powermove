import { expect, test } from 'bun:test';
import { createApp } from '../src/app';
import { withData } from './db';
import { makeEnv } from './env';
import { seedSession } from './helpers';
import { isReserved } from '../src/handles';
import { NEWS_LEAVE } from '../src/newsletter';
import { abuseCounters, installs, objectLeases, objects, publishers, releases, repos } from '../src/db/schema';
import { eq } from 'drizzle-orm';
const app = createApp({
  data: () => {
    throw new Error('replaced');
  },
});
function api(data: Parameters<typeof makeEnv>[0]) {
  return createApp({ data: () => data });
}
test('a handle that spells powermove anywhere, hyphens aside, is reserved, with the listed names', () =>
  withData(async (data) => {
    for (const handle of ['powermove', 'powermove-labs', 'powermovehq', 'power-move', 'official-powermove', 'the-power-move-team', 'p-o-w-e-r-m-o-v-e', 'mypowermove2', 'admin', 'store']) {
      expect([handle, isReserved(handle)]).toEqual([handle, true]);
    }
    for (const handle of ['jude-kim', 'power', 'move-power', 'powermov', 'power-tools', 'pm-tools']) {
      expect([handle, isReserved(handle)]).toEqual([handle, false]);
    }
    const env = makeEnv(data), s = await seedSession(data, env);
    const claim = (handle: string) => api(data).request('/v1/me/handle', {
      method: 'POST', body: JSON.stringify({ handle }), headers: { ...s.headers, 'Content-Type': 'application/json' },
    }, env);
    for (const handle of ['powermovehq', 'official-power-move']) {
      const refused = await claim(handle);
      expect([handle, refused.status, await refused.json()]).toEqual([handle, 400, { error: 'handle_reserved' }]);
    }
    expect((await claim('power-tools')).status).toBe(200);
  }));
test('me, handle claim, settings and account deletion', async () =>
  withData(async (data) => {
    const env = makeEnv(data), app = api(data), s = await seedSession(data, env);
    const request = (path: string, init?: RequestInit) =>
      app.request(path, { ...init, headers: { ...s.headers, ...init?.headers } }, env);
    let r = await request('/v1/me');
    expect(r.status).toBe(200);
    expect((await r.json() as any).publisher).toBeNull();
    r = await request('/v1/me/repos');
    expect(r.status).toBe(200);
    expect(await r.json() as any).toEqual({ items: [] });
    for (const [handle, error] of [['X', 'handle_invalid'], ['admin', 'handle_reserved']]) {
      r = await request('/v1/me/handle', {
        method: 'POST',
        body: JSON.stringify({ handle }),
        headers: { 'Content-Type': 'application/json' },
      });
      expect(r.status).toBe(400);
      expect((await r.json() as any).error).toBe(error);
    }
    r = await request('/v1/me/handle', {
      method: 'POST',
      body: JSON.stringify({ handle: 'jude-kim' }),
      headers: { 'Content-Type': 'application/json' },
    });
    expect(r.status).toBe(200);
    expect((await r.json() as any).publisher.handle).toBe('jude-kim');
    r = await request('/v1/me/handle', {
      method: 'POST',
      body: JSON.stringify({ handle: 'other' }),
      headers: { 'Content-Type': 'application/json' },
    });
    expect(r.status).toBe(409);
    expect((await r.json() as any).error).toBe('handle_already_set');
    r = await request('/v1/me/settings', {
      method: 'PATCH',
      body: JSON.stringify({ rememberInstalls: false }),
      headers: { 'Content-Type': 'application/json' },
    });
    expect(r.status).toBe(200);
    expect((await r.json() as any).settings.rememberInstalls).toBe(false);
    r = await request('/v1/me');
    expect((await r.json() as any).settings.rememberInstalls).toBe(false);
    const [owner] = await data.db.select().from(publishers).where(eq(publishers.handle, 'jude-kim'));
    const [repo] = await data.db.insert(repos).values({ ownerId: owner.id, slug: 'sample' }).returning();
    const [release] = await data.db.insert(releases).values({
      repoId: repo.id,
      version: '1.0.0',
      commitSha: 'a'.repeat(40),
      treeSha: 'b'.repeat(40),
      tarKey: 'tar',
      tarSha256: 'c'.repeat(64),
      manifest: {},
      apiVersion: 2,
      fileCount: 1,
      sizeBytes: 10,
      scanWaivers: [],
    }).returning();
    await data.db.insert(installs).values({ userId: s.id, repoId: repo.id, releaseId: release.id });
    await data.db.insert(objects).values({ sha: 'd'.repeat(40), type: 'blob', size: 1, sha256: 'e'.repeat(64) });
    await data.db.insert(objectLeases).values({
      userId: s.id,
      sha: 'd'.repeat(40),
      expiresAt: new Date(Date.now() + 10000),
    });
    r = await request('/v1/me', { method: 'DELETE' });
    expect(r.status).toBe(204);
    // Its id waits to be taken off the newsletter list (newsletter.ts).
    expect(await data.db.select({ key: abuseCounters.key }).from(abuseCounters).where(eq(abuseCounters.scope, NEWS_LEAVE))).toEqual([{ key: s.id }]);
    expect(await data.db.select().from(installs).where(eq(installs.userId, s.id))).toHaveLength(0);
    expect(await data.db.select().from(objectLeases).where(eq(objectLeases.userId, s.id))).toHaveLength(0);
    expect(await data.db.select().from(repos).where(eq(repos.id, repo.id))).toHaveLength(1);
    const [p] = await data.db.select().from(publishers).where(eq(publishers.handle, 'jude-kim'));
    expect(p.userId).toBeNull();
    expect(p.tombstonedAt).not.toBeNull();
    const s2 = await seedSession(data, env, 'second@example.com');
    r = await app.request('/v1/me/handle', {
      method: 'POST',
      body: JSON.stringify({ handle: 'jude-kim' }),
      headers: { Authorization: `Bearer ${s2.token}`, 'Content-Type': 'application/json' },
    }, env);
    expect(r.status).toBe(409);
  }));
