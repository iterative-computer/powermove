import { Hono, type Context } from 'hono';
import { and, eq, isNull, sql } from 'drizzle-orm';
import { Invites } from '@powermove/registry/wire';
import { callerOf, lockProject, lockWorkspace, notFound, ownerOf, projectAccess, requireHosting, requireMembers, shareWorkspace, type Caller } from '../access';
import { consume } from '../abuse';
import type { Db } from '../db/client';
import { user } from '../db/auth-schema';
import { projectGuests, projectInvites, projects, publishers, workspaceInvites, workspaceMembers, workspaces } from '../db/schema';
import { blocked, inviteEmail } from '../email';
import type { Env } from '../env';
import { close, closeInvitesFor, INVITE_DAYS, inviteById, inviteFor, receivedInvites, sentInvites } from '../invites';
import { changed } from '../live';
import { guestsOf, limited, mail, membersOf, named, record, tell, within } from '../people';
import { requirePerson } from '../person';
import { icons, page } from '../page';
import { openTo } from '../sync/guests';
import { appLink, letsIn } from '../staging';
import { readBy } from '../sync/refs';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';

const days = sql`now() + make_interval(days => ${INVITE_DAYS})`;
const idOf = (c: { req: { param(): Record<string, string> } }) => Invites.Accept.Req.shape.params.parse(c.req.param()).inviteId;

/** Who `to` names: the account behind a handle, or an address. Whether an address has an account isn't said. */
async function target(tx: Db, env: CloudflareBindings, to: string): Promise<{ userId: string; email: null } | { userId: null; email: string }> {
  if (!to.startsWith('@')) {
    if (!letsIn(env, to)) throw new V2Error(403, 'not_on_the_list');
    return { userId: null, email: to };
  }
  const [row] = await tx.select({ userId: publishers.userId }).from(publishers).where(and(eq(publishers.handle, to.slice(1)), isNull(publishers.tombstonedAt))).limit(1);
  if (!row?.userId) throw new V2Error(404, 'no_such_handle');
  return { userId: row.userId, email: null };
}
/** The mail about a new invite, to an address few enough of them reached today. */
async function send(c: Context<Env>, caller: Caller, to: { userId: string | null; email: string | null }, what: { workspace: string } | { project: string }): Promise<boolean> {
  const { db } = c.var.data;
  const [from] = await db.select({ name: user.name, email: user.email }).from(user).where(eq(user.id, caller.userId)).limit(1);
  const [account] = to.userId ? await db.select({ email: user.email }).from(user).where(and(eq(user.id, to.userId), user.emailVerified)).limit(1) : [];
  const address = to.email ?? account?.email;
  if (!address || !(await consume(db, 'invite_addr_day', address)).ok || await blocked(c.env, address)) return false;
  return mail(c, address, inviteEmail(from!, what, `${c.env.APP_ORIGIN}/v2/invites/open`));
}

function sameExtensions(now: { id: string }[], shown: string[]): void {
  const had = new Set(shown);
  if (now.length !== had.size || now.some(({ id }) => !had.has(id))) throw new V2Error(409, 'changed');
}

/** POST /v2/workspaces/:workspaceId/invites */
export const inviteToWorkspace = async (c: Context<Env>) => {
  const caller = callerOf(c), { workspaceId } = Invites.ToWorkspace.Req.shape.params.parse(c.req.param());
  const { to, role, extensions } = await bodyOf(c, Invites.ToWorkspace.Req.shape.body);
  await ownerOf(c.var.data.db, caller, workspaceId);
  await requirePerson(c, 'invite', { workspaceId, to, role, extensions });
  await limited(c, 'invite_user', caller.userId);
  const { id, who, workspace } = await c.var.data.tx(async (tx) => {
    await ownerOf(tx, caller, workspaceId, { hold: 'change' });
    await requireMembers(tx, workspaceId);
    // A yes to letting them read these, and no others. Whatever comes after them is asked about when it does (`share_extension`).
    sameExtensions(await readBy(tx, workspaceId), extensions);
    const who = await target(tx, c.env, to);
    const members = await tx.select({ id: user.id, email: sql<string>`lower(${user.email})`, verified: user.emailVerified }).from(workspaceMembers).innerJoin(user, eq(user.id, workspaceMembers.userId)).where(eq(workspaceMembers.workspaceId, workspaceId));
    if (members.some((member) => member.id === who.userId || (member.verified && member.email === who.email))) throw new V2Error(409, 'already_in');
    within('members', members.length);
    await tx.update(workspaceInvites).set({ state: 'cancelled', closedAt: sql`now()` }).where(and(eq(workspaceInvites.workspaceId, workspaceId), eq(workspaceInvites.state, 'open'), who.userId ? eq(workspaceInvites.userId, who.userId) : eq(workspaceInvites.email, who.email!)));
    within('openInvites', (await sentInvites(tx, { workspaceId })).length);
    const [made] = await tx.insert(workspaceInvites).values({ workspaceId, ...who, role, invitedBy: caller.userId, expiresAt: days }).returning({ id: workspaceInvites.id });
    const [workspace] = await tx.select({ id: workspaces.id, name: workspaces.name }).from(workspaces).where(eq(workspaces.id, workspaceId)).limit(1);
    await record(tx, workspaceId, caller.userId, 'member_invited', { workspace, to, role });
    changed({ invite: made!.id });
    return { id: made!.id, who, workspace: workspace! };
  });
  const emailed = await send(c, caller, who, { workspace: workspace.name });
  const invite = (await sentInvites(c.var.data.db, { workspaceId })).find((one) => one.id === id);
  if (!invite) throw new V2Error(409, 'invite_closed');
  return c.json({ invite, emailed }, 201);
};

/** POST /v2/projects/:projectId/invites */
export const inviteToProject = async (c: Context<Env>) => {
  const caller = callerOf(c), { projectId } = Invites.ToProject.Req.shape.params.parse(c.req.param());
  const { to, extensions } = await bodyOf(c, Invites.ToProject.Req.shape.body);
  const owned = async (tx: Db, hold?: 'change') => {
    const access = await projectAccess(tx, caller, projectId, { hold });
    if (access.as !== 'owner') throw new V2Error(403, 'owners_only');
    return access;
  };
  await owned(c.var.data.db);
  await requirePerson(c, 'invite', { projectId, to, extensions });
  await limited(c, 'invite_user', caller.userId);
  const { id, who, project } = await c.var.data.tx(async (tx) => {
    const { workspaceId } = await owned(tx, 'change');
    await requireHosting(tx, workspaceId);
    // A yes to letting them read these, and no others.
    sameExtensions(await openTo(tx, projectId), extensions);
    const who = await target(tx, c.env, to), guests = await guestsOf(tx, projectId);
    const there = [...await membersOf(tx, workspaceId), ...guests];
    const [account] = who.email ? await tx.select({ id: user.id }).from(user).where(and(sql`lower(${user.email}) = ${who.email}`, user.emailVerified)).limit(1) : [{ id: who.userId! }];
    if (account && there.includes(account.id)) throw new V2Error(409, 'already_in');
    within('guests', guests.length);
    await tx.update(projectInvites).set({ state: 'cancelled', closedAt: sql`now()` }).where(and(eq(projectInvites.projectId, projectId), eq(projectInvites.state, 'open'), who.userId ? eq(projectInvites.userId, who.userId) : eq(projectInvites.email, who.email!)));
    within('openInvites', (await sentInvites(tx, { projectId })).length);
    const [made] = await tx.insert(projectInvites).values({ projectId, ...who, invitedBy: caller.userId, expiresAt: days }).returning({ id: projectInvites.id });
    const [project] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, projectId)).limit(1);
    await record(tx, workspaceId, caller.userId, 'guest_invited', { project, to });
    changed({ invite: made!.id });
    return { id: made!.id, who, project: project! };
  });
  const emailed = await send(c, caller, who, { project: project.name });
  const invite = (await sentInvites(c.var.data.db, { projectId })).find((one) => one.id === id);
  if (!invite) throw new V2Error(409, 'invite_closed');
  return c.json({ invite, emailed }, 201);
};

export const inviteRoutes = new Hono<Env>()
  .get('/', async (c) => c.json({ items: await receivedInvites(c.var.data.db, callerOf(c)) }))
  /* Where the mail's button leads. It says nothing about the invite: that waits in the app, for the right account. */
  .get('/open', (c) => {
    const nonce = crypto.randomUUID(), link = appLink(c.env, 'invites');
    c.header('Content-Security-Policy', `default-src 'none'; style-src 'nonce-${nonce}'`);
    c.header('Cache-Control', 'no-store');
    c.header('Referrer-Policy', 'no-referrer');
    return c.html(page({
      title: 'Your invite', nonce, head: `<meta http-equiv="refresh" content="0;url=${link}">`,
      body: `<div class="badge" data-tone="success">${icons.check}</div><h1>Your invite is in Powermove</h1><p>Sign in with the address it was sent to.</p><a class="button" href="${link}">Open Powermove</a>`,
      foot: 'Don’t have it yet? Get it at trypowermove.com.',
    }));
  })
  .post('/:inviteId/accept', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    if (!await inviteFor(c.var.data.db, caller, id)) throw notFound();
    await requirePerson(c, 'accept_invite', { inviteId: id });
    const joined = await c.var.data.tx(async (tx) => {
      const invite = await inviteFor(tx, caller, id);
      if (!invite) throw notFound();
      const { workspaceId, projectId } = invite, closed = () => new V2Error(409, 'invite_closed');
      // The same locks as removing someone, so an invite can't be answered around a removal.
      if (projectId) { await shareWorkspace(tx, workspaceId); await lockProject(tx, projectId); } else await lockWorkspace(tx, workspaceId);
      if (!await close(tx, invite, 'accepted')) throw closed();
      // Still from an owner of something that is still there.
      const inviter: Caller = { kind: 'person', userId: invite.invitedBy };
      const owner = projectId ? (await projectAccess(tx, inviter, projectId).catch(() => null))?.as === 'owner' : await ownerOf(tx, inviter, workspaceId).then(() => true, () => false);
      if (!owner) throw closed();
      await (projectId ? requireHosting : requireMembers)(tx, workspaceId);
      const person = await named(tx, caller.userId), members = await membersOf(tx, workspaceId);
      if (members.includes(caller.userId)) return { workspaceId: projectId ? null : workspaceId, projectId };
      if (projectId) {
        const guests = await guestsOf(tx, projectId);
        if (guests.includes(caller.userId)) return { workspaceId: null, projectId };
        within('guests', guests.length);
        await tx.insert(projectGuests).values({ projectId, userId: caller.userId });
        await closeInvitesFor(tx, workspaceId, caller.userId, 'received', projectId);
        const [project] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, projectId)).limit(1);
        await tell(tx, [...members, ...guests], 'guest_joined', { project, person });
        await record(tx, workspaceId, caller.userId, 'guest_joined', { project, person });
        return { workspaceId: null, projectId };
      }
      within('members', members.length);
      await tx.insert(workspaceMembers).values({ workspaceId, userId: caller.userId, role: invite.role });
      // A member reaches every project already; a guest's place left behind would outlive a removal.
      await tx.delete(projectGuests).where(and(eq(projectGuests.userId, caller.userId), sql`${projectGuests.projectId} in (select ${projects.id} from ${projects} where ${projects.workspaceId} = ${workspaceId}::uuid)`));
      await closeInvitesFor(tx, workspaceId, caller.userId, 'received');
      const [workspace] = await tx.select({ id: workspaces.id, name: workspaces.name }).from(workspaces).where(eq(workspaces.id, workspaceId)).limit(1);
      await tell(tx, members, 'member_joined', { workspace, person, role: invite.role });
      await record(tx, workspaceId, caller.userId, 'member_joined', { workspace, person, role: invite.role });
      return { workspaceId, projectId: null };
    });
    return c.json(joined);
  })
  .post('/:inviteId/decline', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      const invite = await inviteFor(tx, caller, id);
      if (!invite) throw notFound();
      if (!await close(tx, invite, 'declined')) throw new V2Error(409, 'invite_closed');
      await record(tx, invite.workspaceId, caller.userId, 'invite_declined', { person: await named(tx, caller.userId) });
    });
    return c.body(null, 204);
  })
  .delete('/:inviteId', async (c) => {
    const caller = callerOf(c), id = idOf(c);
    await c.var.data.tx(async (tx) => {
      const invite = await inviteById(tx, id);
      // Only an owner there learns that it exists.
      if (!invite || !await ownerOf(tx, caller, invite.workspaceId).catch(() => null)) throw notFound();
      if (!await close(tx, invite, 'cancelled')) throw new V2Error(409, 'invite_closed');
      await record(tx, invite.workspaceId, caller.userId, 'invite_cancelled', {});
    });
    return c.body(null, 204);
  });
