/* A person's Library on all their Macs: the routes of wire/library.ts. Always the caller's own. */
import { Hono, type Context } from 'hono';
import { Library } from '@powermove/registry/wire';
import { ownLibrary } from '../access';
import type { Env } from '../env';
import { fingerprint, importKey, requirePerson } from '../person';
import { join, libraryHistory, libraryState, link, linkOf, linkReaders, pushLibrary, requireSync, stop, unlink } from '../sync/library';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';
import { objectRoutes, signedBody, syncing } from './sync';

async function enter(c: Context<Env>) {
  const caller = await syncing(c);
  return { caller, userId: caller.userId, access: await ownLibrary(c.var.data.db, caller) };
}

export const libraryRoutes = new Hono<Env>()
  .get('/', async (c) => {
    const { access, userId } = await enter(c);
    return c.json(await libraryState(c.var.data.db, access, userId));
  })
  .get('/extensions/:id/history', async (c) => {
    const { access } = await enter(c), { id } = Library.History.Req.shape.params.parse(c.req.param());
    return c.json(await libraryHistory(c.var.data.db, access, id, Library.History.Req.shape.query.parse(c.req.query()).before));
  })
  .post('/macs', async (c) => {
    const { access, caller } = await enter(c), asked = await bodyOf(c, Library.Join.Req.shape.body);
    await importKey(asked.publicKey).catch(() => { throw new V2Error(400, 'bad_request'); });
    await requireSync(c.var.data.db, access);
    const { keyId } = await requirePerson(c, 'sync_library', { fingerprint: await fingerprint(asked.publicKey), readers: asked.readers });
    return c.json(await join(c.var.data, caller, keyId, asked));
  })
  .post('/stop', async (c) => {
    const { access: { workspaceId }, caller } = await enter(c);
    await requirePerson(c, 'stop_library_sync', { workspaceId });
    return c.json(await stop(c.var.data, caller));
  })
  .post('/push', async (c) => {
    const { caller } = await enter(c), { asked, mac } = await signedBody(c, Library.Push.Req);
    return c.json(await pushLibrary(c.var.data, caller, asked, mac));
  })
  .get('/links/:id/readers', async (c) => {
    const { caller } = await enter(c), { id } = Library.LinkReaders.Req.shape.params.parse(c.req.param());
    const { readers } = await linkReaders(c.var.data.db, caller, { id, ...Library.LinkReaders.Req.shape.query.parse(c.req.query()) });
    return c.json({ readers });
  })
  .put('/links/:id', async (c) => {
    const { caller } = await enter(c), { id } = Library.Link.Req.shape.params.parse(c.req.param()), asked = await bodyOf(c, Library.Link.Req.shape.body);
    const { workspaceId, teamId, readers } = asked;
    // Whether there is such a pair comes first, so that nobody is asked about one that can't be.
    await linkReaders(c.var.data.db, caller, { id, workspaceId, teamId });
    await requirePerson(c, 'keep_together', { id, workspaceId, teamId, readers });
    return c.json(await link(c.var.data, caller, id, asked));
  })
  .delete('/links/:id', async (c) => {
    const { userId } = await enter(c), { id } = Library.Unlink.Req.shape.params.parse(c.req.param()), { db } = c.var.data, pair = await linkOf(db, userId, id);
    await requirePerson(c, 'keep_separate', { ...pair });
    await unlink(db, userId, pair);
    return c.body(null, 204);
  })
  .route('/', objectRoutes(enter));
