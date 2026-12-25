/* A workspace's Library, as the caller syncs it: the routes of wire/library.ts. */
import { Hono, type Context } from 'hono';
import { Library, type PersonAction, type PersonSubject } from '@powermove/registry/wire';
import { libraryAccess } from '../access';
import type { Env } from '../env';
import { requirePerson } from '../person';
import { approvedMacs } from '../sync/macs';
import { libraryHistory, libraryState, link, linkOf, linkReaders, pushLibrary, requireSync, start, stop, unlink, type Pair } from '../sync/library';
import { bodyOf } from './session';
import { objectRoutes, sharing, signedBody, syncing } from './sync';

const BASE = '/:workspaceId/library';
async function enter(c: Context<Env>) {
  const caller = await syncing(c), access = await libraryAccess(c.var.data.db, caller, Library.Get.Req.shape.params.parse(c.req.param()).workspaceId);
  return { caller, userId: caller.userId, access, workspaceId: access.workspaceId };
}

/** As `requirePerson`, once they have a Mac that can. Before that none takes anything by itself, so there is nothing to keep
    from whatever holds their sign-in, and nobody is mailed a code to flip a switch. */
async function switching(c: Context<Env>, userId: string, action: PersonAction, subject: PersonSubject) {
  if ((await approvedMacs(c.var.data.db, userId)).length) await requirePerson(c, action, subject);
}

export const libraryRoutes = new Hono<Env>()
  .get(BASE, async (c) => {
    const { access, userId } = await enter(c);
    return c.json(await libraryState(c.var.data.db, access, userId));
  })
  .get(`${BASE}/extensions/:id/history`, async (c) => {
    const { access, userId } = await enter(c), { id } = Library.History.Req.shape.params.parse(c.req.param());
    return c.json(await libraryHistory(c.var.data.db, access, userId, id, Library.History.Req.shape.query.parse(c.req.query()).before));
  })
  .post(`${BASE}/start`, async (c) => {
    const { workspaceId, caller, userId } = await enter(c), { readers } = await bodyOf(c, Library.Start.Req.shape.body);
    await requireSync(c.var.data.db, workspaceId);
    await switching(c, userId, 'sync_library', { workspaceId, readers });
    return c.json(await start(c.var.data, caller, workspaceId, readers));
  })
  .post(`${BASE}/stop`, async (c) => {
    const { workspaceId, caller, userId } = await enter(c);
    await switching(c, userId, 'stop_library_sync', { workspaceId });
    return c.json(await stop(c.var.data, caller, workspaceId));
  })
  .post(`${BASE}/push`, async (c) => {
    const { workspaceId, caller } = await enter(c), { asked, mac } = await signedBody(c, Library.Push.Req);
    return c.json(await sharing(c, workspaceId, (shared) => pushLibrary(c.var.data, caller, workspaceId, asked, { mac, shared })));
  })
  .get(`${BASE}/links/:id/readers`, async (c) => {
    const { caller } = await enter(c);
    const { people, readers } = await linkReaders(c.var.data.db, caller, { ...Library.LinkReaders.Req.shape.params.parse(c.req.param()), ...Library.LinkReaders.Req.shape.query.parse(c.req.query()) });
    return c.json({ people, readers });
  })
  .put(`${BASE}/links/:id`, async (c) => {
    const { caller } = await enter(c), { readers, ...other } = await bodyOf(c, Library.Link.Req.shape.body), pair: Pair = { ...Library.Link.Req.shape.params.parse(c.req.param()), ...other };
    // Whether there is such a pair comes first, so that nobody is asked about one that can't be.
    await linkReaders(c.var.data.db, caller, pair);
    await requirePerson(c, 'keep_together', { ...pair, readers });
    return c.json(await link(c.var.data, caller, pair, readers));
  })
  .delete(`${BASE}/links/:id`, async (c) => {
    const { userId, workspaceId } = await enter(c), { id } = Library.Unlink.Req.shape.params.parse(c.req.param()), { db } = c.var.data, pair = await linkOf(db, userId, workspaceId, id);
    await requirePerson(c, 'keep_separate', { ...pair });
    await unlink(db, userId, pair);
    return c.body(null, 204);
  })
  .route(BASE, objectRoutes(enter));
