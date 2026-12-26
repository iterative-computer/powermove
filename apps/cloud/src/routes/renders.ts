/* Asking someone in a project to render it: the routes of wire/renders.ts. */
import { Hono, type Context } from 'hono';
import { Renders } from '@powermove/registry/wire';
import type { ProjectAccess } from '../access';
import type { Env } from '../env';
import { here } from '../live';
import { limited } from '../people';
import { requirePerson } from '../person';
import { acceptRender, askRender, cancelRender, declineRender, driveSubject, failRender, finishRender, listRenders, mine, readRender, renderDrawn, renderPeople } from '../sync/renders';
import type { Branch } from '../sync/refs';
import { bodyOf } from './session';
import { enter, onBranch } from './sync';

/** Whom they can ask, whoever has the app open first: with a line open it asks for nothing, so when it last did says too little. */
async function people(c: Context<Env>, access: ProjectAccess, userId: string, branch: Branch) {
  const answer = await renderPeople(c.var.data.db, access, userId, branch), open = await here(c.env, c.var.data.db, answer.people.map(({ user }) => user.id));
  const now = answer.people.map((one) => open.has(one.user.id) ? { ...one, seen: 'now' as const } : one);
  return { ...answer, people: [...now.filter(({ seen }) => seen === 'now'), ...now.filter(({ seen }) => seen !== 'now')] };
}

/** The caller at the project, and the request the path names. */
async function at(c: Context<Env>) {
  const { caller, userId, access } = await enter(c), { renderId } = Renders.Get.Req.shape.params.parse(c.req.param());
  return { caller, userId, access, projectId: access.projectId, renderId };
}

export const renderRoutes = new Hono<Env>()
  .get('/:projectId/renders', async (c) => {
    const { access, userId } = await enter(c);
    return c.json({ items: await listRenders(c.var.data.db, access, userId) });
  })
  .post('/:projectId/renders', async (c) => {
    const { caller, userId, access } = await enter(c), asked = await bodyOf(c, Renders.Ask.Req.shape.body);
    await limited(c, 'render_user', userId);
    return c.json(await askRender(c.var.data, caller, access.projectId, asked));
  })
  .get('/:projectId/renders/people', async (c) => {
    const { access, userId } = await enter(c);
    return c.json(await people(c, access, userId, null));
  })
  .get('/:projectId/branches/:branchId/renders/people', async (c) => {
    const { access, userId, branch } = await onBranch(c);
    return c.json(await people(c, access, userId, branch));
  })
  .get('/:projectId/renders/:renderId', async (c) => {
    const { access, userId, renderId } = await at(c);
    return c.json(await readRender(c.var.data.db, access, userId, renderId));
  })
  .post('/:projectId/renders/:renderId/accept', async (c) => {
    const { access, caller, userId, projectId, renderId } = await at(c), asked = await bodyOf(c, Renders.Accept.Req.shape.body);
    const { commit } = await mine(c.var.data.db, access, userId, renderId, 'asked_of');
    await requirePerson(c, 'accept_render_request', { projectId, renderId, commit, drive: await driveSubject(asked.drive) });
    return c.json(await acceptRender(c.var.data, caller, projectId, renderId, asked));
  })
  .post('/:projectId/renders/:renderId/decline', async (c) => {
    const { caller, projectId, renderId } = await at(c);
    return c.json(await declineRender(c.var.data, caller, projectId, renderId));
  })
  .post('/:projectId/renders/:renderId/cancel', async (c) => {
    const { caller, projectId, renderId } = await at(c);
    return c.json(await cancelRender(c.var.data, caller, projectId, renderId));
  })
  .post('/:projectId/renders/:renderId/progress', async (c) => {
    const { access, userId, renderId } = await at(c), { drawn } = await bodyOf(c, Renders.Progress.Req.shape.body);
    await renderDrawn(c.var.data.db, access, userId, renderId, drawn);
    return c.body(null, 204);
  })
  .post('/:projectId/renders/:renderId/fail', async (c) => {
    const { caller, projectId, renderId } = await at(c);
    return c.json(await failRender(c.var.data, caller, projectId, renderId, await bodyOf(c, Renders.Fail.Req.shape.body)));
  })
  .post('/:projectId/renders/:renderId/finish', async (c) => {
    const { caller, projectId, renderId } = await at(c), { sha256 } = await bodyOf(c, Renders.Finish.Req.shape.body);
    return c.json(await finishRender(c.var.data, caller, projectId, renderId, sha256));
  });
