import { Hono } from 'hono';
import { and, desc, eq, isNull, lte, sql } from 'drizzle-orm';
import { ApiError, Installs } from '@powermove/registry/wire';
import type { Env } from '../env';
import type { Db } from '../db/client';
import { extensions, installs, publishers, releases, repos, userSettings } from '../db/schema';
import { canReadFiles } from '../lifecycle';
import { requireSession } from './session';
import { enforce } from '../abuse';
import { apiOf } from './store';

/** The user's active install of `repoId` that an app running `api` is listed (its release needs no newer API). */
function visibleInstall(userId: string, repoId: string, api: number) {
  return and(
    eq(installs.userId, userId), eq(installs.repoId, repoId), isNull(installs.removedAt),
    sql`${installs.releaseId} in (select ${releases.id} from ${releases} where ${releases.apiVersion} <= ${api})`,
  );
}
async function report(db: Db, repoId: string, changed: boolean) {
  const [row] = await db.select({ installCount: extensions.installCount }).from(extensions).where(eq(extensions.repoId, repoId)).limit(1);
  return { changed, installCount: Math.max(0, row?.installCount ?? 0) };
}

// Every route here is held to the app's `api`, as Store reads are: an app is neither told about nor can it change an
// install of a release it can't run.
export const installRoutes = new Hono<Env>()
  .get('/', async c => {
    const session = requireSession(c);
    const rows = await c.var.data.db.select({ install: installs, repo: repos, owner: publishers })
      .from(installs).innerJoin(repos, eq(repos.id, installs.repoId)).innerJoin(publishers, eq(publishers.id, repos.ownerId))
      .innerJoin(releases, eq(releases.id, installs.releaseId))
      .where(and(eq(installs.userId, session.userId), isNull(installs.removedAt), lte(releases.apiVersion, apiOf(c))))
      .orderBy(desc(installs.installedAt), desc(installs.id));
    return c.json({ items: rows.map(({ install, repo, owner }) => ({ repoId: install.repoId, releaseId: install.releaseId, handle: owner.handle, slug: repo.slug, installedAt: install.installedAt.toISOString() })) });
  })
  .post('/', async c => {
    const session = requireSession(c), api = apiOf(c);
    await enforce(c, 'install_user', session.userId);
    const { repoId, releaseId } = Installs.Add.Req.shape.body.parse(await c.req.json().catch(() => null));
    const changed = await c.var.data.tx(async tx => {
      await tx.execute(sql`select id from "user" where id = ${session.userId} for update`);
      const [settings] = await tx.select().from(userSettings).where(eq(userSettings.userId, session.userId)).limit(1);
      if (settings?.rememberInstalls === false) return false;
      const [viewer] = await tx.select({ id: publishers.id }).from(publishers).where(eq(publishers.userId, session.userId)).limit(1);
      const [row] = await tx.select({ repo: repos, release: releases, publisherId: publishers.id })
        .from(releases).innerJoin(repos, eq(repos.id, releases.repoId)).innerJoin(publishers, eq(publishers.id, repos.ownerId))
        .where(and(eq(releases.id, releaseId), eq(releases.repoId, repoId))).limit(1);
      if (!row || row.release.apiVersion > api) throw new ApiError({ error: 'not_found' });
      const access = canReadFiles(row.repo, row.release, { publisherId: viewer?.id ?? null, admin: false });
      if (access !== 'ok') throw access === 'not_found' ? new ApiError({ error: 'not_found' }) : new ApiError({ error: 'gone', reason: access === 'gone_removed' ? 'removed' : access === 'gone_tombstoned' ? 'tombstoned' : 'yanked' });
      const inserted = await tx.insert(installs).values({ userId: session.userId, repoId, releaseId })
        .onConflictDoNothing({ target: [installs.userId, installs.repoId], where: isNull(installs.removedAt) }).returning({ id: installs.id });
      if (inserted.length) {
        await tx.update(extensions).set({ installCount: sql`${extensions.installCount}+1` }).where(eq(extensions.repoId, repoId));
        return true;
      }
      // Another Mac's install of a release this app can't run stays as it is.
      await tx.update(installs).set({ releaseId, installedAt: new Date() }).where(visibleInstall(session.userId, repoId, api));
      return false;
    });
    return c.json(await report(c.var.data.db, repoId, changed));
  })
  .delete('/:repoId', async c => {
    const session = requireSession(c), api = apiOf(c);
    await enforce(c, 'install_user', session.userId);
    const { repoId } = Installs.Delete.Req.shape.params.parse(c.req.param());
    const changed = await c.var.data.tx(async tx => {
      const removed = await tx.update(installs).set({ removedAt: new Date() })
        .where(visibleInstall(session.userId, repoId, api)).returning({ id: installs.id });
      if (removed.length) await tx.update(extensions).set({ installCount: sql`greatest(${extensions.installCount}-1, 0)` }).where(eq(extensions.repoId, repoId));
      return removed.length > 0;
    });
    return c.json(await report(c.var.data.db, repoId, changed));
  });
