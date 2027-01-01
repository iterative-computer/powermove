/* Who may do what in a workspace and a project. Every route asks here, with the transaction it reads or writes in, and
   nothing else decides it: knowing an id, a document id or a hash is never access.

   The answers are a role or a refusal. Someone with no access gets `not_found` whether or not the thing exists, or was
   deleted; only those who had access learn that it is suspended. */
import { and, eq, isNull, sql } from 'drizzle-orm';
import type { Context } from 'hono';
import type { PlanId } from './billing/plans';
import { canHaveMembers, canLink, canShare, workspacePlan } from './billing/workspace-plan';
import type { Db } from './db/client';
import { projectGuests, projects, reviews, workspaceMembers, workspaces } from './db/schema';
import { rowsOf } from './db/list';
import type { Env } from './env';
import { constantTimeEqual } from './constant-time';
import { signed } from './sealed';
import { sha256Hex } from '@powermove/registry/git';
import { V2Error } from './v2-error';

/** Who is asking. A signed-in person for now; anything else that may read a project is a kind of its own, never a person's
    sign-in handed over. A machine that renders is to be one: `{ kind: 'render', requestId }`, let into the project of the
    request it took and no other, to read that version (`versionOf`) with the request's extensions and to finish it. */
export type Caller = { kind: 'person'; userId: string };
export type Role = 'owner' | 'member';
export interface Member { workspaceId: string; role: Role }
/** Where someone is at work, and as what: a project, or without one the workspace's Library. */
export interface Place { projectId: string | null; workspaceId: string; as: Role | 'guest'; /** A review link, for what goes to it alone. */ reviewId?: string; /** For a cloud render: what its person sends, or its video, from an attempt at a machine. */ render?: { id: string; attempt: number | null } }
export interface ProjectAccess extends Place { projectId: string }
export interface Hold {
  /** For a transaction that writes on the strength of the answer: nobody's access here changes until it ends, and one
      that waited for a removal sees the person gone. `change` is for one that itself changes the thing asked about, or
      who is in it: it waits for everyone holding it, and they for it. */
  hold?: true | 'change';
}

const UUID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
export const notFound = () => new V2Error(404, 'not_found');

/** The signed-in person, or a 401. */
export function callerOf(c: Context<Env>): Caller {
  const session = c.var.session;
  if (!session) throw new V2Error(401, 'unauthorized');
  return { kind: 'person', userId: session.userId };
}

/** The lock behind `hold: 'change'`. The workspace before the project, everywhere, so no two writers wait for each
    other; and always in a statement of its own, since one that waited for a lock still reads what was there before.
    A row that only names the workspace can still be written ("no key"): a payment being recorded has the workspace's
    balance, and whoever has the workspace may be about to ask for that. */
export const lockWorkspace = (tx: Db, workspaceId: string) => tx.execute(sql`select 1 from workspaces where id = ${workspaceId}::uuid for no key update`);
export const shareWorkspace = (tx: Db, workspaceId: string) => tx.execute(sql`select 1 from workspaces where id = ${workspaceId}::uuid for share`);
export const lockProject = (tx: Db, projectId: string) => tx.execute(sql`select 1 from projects where id = ${projectId}::uuid for update`);

/** The workspace a request that names none is about. */
export async function defaultWorkspace(db: Db, userId: string): Promise<string> {
  const [row] = await db.select({ id: workspaces.id }).from(workspaces).where(eq(workspaces.defaultOf, userId)).limit(1);
  if (!row) throw new V2Error(401, 'unauthorized');
  return row.id;
}

/** A workspace's Library, for whoever is in it. */
export async function libraryAccess(tx: Db, caller: Caller, workspaceId: string, hold?: Hold): Promise<Place> {
  const { role } = await memberOf(tx, caller, workspaceId, hold);
  return { projectId: null, workspaceId, as: role };
}

/** For what only a project has, such as media. */
export function atProject({ projectId, ...place }: Place): ProjectAccess {
  if (projectId === null) throw new V2Error(400, 'bad_request');
  return { ...place, projectId };
}

/** The workspace a request spends from or pays for: the one it names in `X-Powermove-Workspace`, if the caller is in it,
    else their default one (app versions that name none). `suspended` answers for a suspended one too: seeing what it pays for
    and ending it is never stopped. */
export async function requestWorkspace(c: Context<Env>, { suspended }: { suspended?: boolean } = {}): Promise<Member & { userId: string }> {
  const caller = callerOf(c), { db } = c.var.data, named = c.req.header('X-Powermove-Workspace');
  return { ...await memberOf(db, caller, named ?? await defaultWorkspace(db, caller.userId), { suspended }), userId: caller.userId };
}

/** The caller's place in a workspace, or a 404. */
export async function memberOf(tx: Db, caller: Caller, workspaceId: string, { hold, suspended }: Hold & { suspended?: boolean } = {}): Promise<Member> {
  if (!UUID.test(workspaceId)) throw notFound();
  if (hold === 'change') await lockWorkspace(tx, workspaceId);
  else if (hold) await shareWorkspace(tx, workspaceId);
  const [row] = await tx.select({ id: workspaces.id, role: workspaceMembers.role, suspendedAt: workspaces.suspendedAt })
    .from(workspaces).innerJoin(workspaceMembers, and(eq(workspaceMembers.workspaceId, workspaces.id), eq(workspaceMembers.userId, caller.userId)))
    .where(and(eq(workspaces.id, workspaceId), isNull(workspaces.deletedAt))).limit(1);
  if (!row) throw notFound();
  if (row.suspendedAt && !suspended) throw new V2Error(403, 'suspended');
  return { workspaceId: row.id, role: row.role };
}

/** As `memberOf`, for what only an owner does: a member is told so. */
export async function ownerOf(tx: Db, caller: Caller, workspaceId: string, hold?: Hold): Promise<Member> {
  const member = await memberOf(tx, caller, workspaceId, hold);
  if (member.role !== 'owner') throw new V2Error(403, 'owners_only');
  return member;
}

/** What the caller is to a project: an owner or member of its workspace, a guest of the project, or a 404. */
export async function projectAccess(tx: Db, caller: Caller, projectId: string, { hold }: Hold = {}): Promise<ProjectAccess> {
  if (!UUID.test(projectId)) throw notFound();
  if (hold) {
    const [project] = await tx.select({ workspaceId: projects.workspaceId }).from(projects).where(eq(projects.id, projectId)).limit(1);
    if (!project) throw notFound();
    await shareWorkspace(tx, project.workspaceId);
    if (hold === 'change') await lockProject(tx, projectId);
    else await tx.execute(sql`select 1 from projects where id = ${projectId}::uuid for share`);
  }
  const [row] = await tx.select({
    id: projects.id, workspaceId: projects.workspaceId, role: workspaceMembers.role, guest: projectGuests.userId,
    suspended: sql<boolean>`${projects.suspendedAt} is not null or ${workspaces.suspendedAt} is not null`,
  }).from(projects).innerJoin(workspaces, eq(workspaces.id, projects.workspaceId))
    .leftJoin(workspaceMembers, and(eq(workspaceMembers.workspaceId, projects.workspaceId), eq(workspaceMembers.userId, caller.userId)))
    .leftJoin(projectGuests, and(eq(projectGuests.projectId, projects.id), eq(projectGuests.userId, caller.userId)))
    .where(and(eq(projects.id, projectId), isNull(projects.deletedAt), isNull(workspaces.deletedAt))).limit(1);
  const as = row?.role ?? (row?.guest ? 'guest' : null);
  if (!row || !as) throw notFound();
  if (row.suspended) throw new V2Error(403, 'suspended');
  return { projectId: row.id, workspaceId: row.workspaceId, as };
}

/** Whether a plan lets a workspace with so many members take pushes and invite people. */
export const hosts = (plan: PlanId | null, members: number) => members > 1 ? canHaveMembers(plan) : canShare(plan);
export const hosted = async (tx: Db, workspaceId: string) => hosts(await workspacePlan(tx, workspaceId), await tx.$count(workspaceMembers, eq(workspaceMembers.workspaceId, workspaceId)));
/** Refuses with `plan_required` unless its plan does. What it already holds stays open to everyone in it. */
export async function requireHosting(tx: Db, workspaceId: string): Promise<void> {
  if (!await hosted(tx, workspaceId)) throw new V2Error(402, 'plan_required');
}
/** The same for one more member. */
export async function requireMembers(tx: Db, workspaceId: string): Promise<void> {
  if (!canHaveMembers(await workspacePlan(tx, workspaceId))) throw new V2Error(402, 'plan_required');
}
/** The same for sending videos to review links. What was sent stays, as any storage does without a plan (lapse.ts). */
export async function requireLinks(tx: Db, workspaceId: string): Promise<void> {
  if (!canLink(await workspacePlan(tx, workspaceId))) throw new V2Error(402, 'plan_required');
}

/** What the caller may do at a review link: `send` to it and see to its notes, or only `read` them. */
export interface ReviewAccess extends Place { reviewId: string; may: 'send' | 'read' }
/** Who reads a link `r` (`reviews`): with a shared project everyone in that, otherwise its maker alone, while they are in its
    workspace. In SQL, as the account of each and `may`. That someone has the document says nothing. */
export const reviewReaders = sql`(select m.user_id, 'send' as may from workspace_members m join workspaces w on w.id = m.workspace_id left join projects p on p.id = r.project_id
    where m.workspace_id = r.workspace_id and w.deleted_at is null and w.suspended_at is null and case when r.project_id is null then m.user_id = r.by else p.deleted_at is null and p.suspended_at is null end
  union all select g.user_id, 'read' from project_guests g join projects p on p.id = g.project_id join workspaces w on w.id = p.workspace_id where g.project_id = r.project_id and w.deleted_at is null and w.suspended_at is null and p.deleted_at is null and p.suspended_at is null
    and not exists (select 1 from workspace_members m where m.workspace_id = p.workspace_id and m.user_id = g.user_id))`;
/** The caller's place at a link, or a 404. `hold`: for a transaction that changes it; whatever else would waits for that. */
export async function reviewAccess(tx: Db, caller: Caller, reviewId: string, { hold }: { hold?: true } = {}): Promise<ReviewAccess> {
  if (!UUID.test(reviewId)) throw notFound();
  const find = async () => (await tx.select({ workspaceId: reviews.workspaceId, projectId: reviews.projectId, by: reviews.by, suspended: reviews.suspendedAt }).from(reviews).where(and(eq(reviews.id, reviewId), isNull(reviews.endedAt))).limit(1))[0];
  let row = await find();
  if (!row) throw notFound();
  const { workspaceId, projectId } = row;
  if (projectId === null && row.by !== caller.userId) throw notFound();
  const { as } = projectId === null ? await libraryAccess(tx, caller, workspaceId, { hold }) : await projectAccess(tx, caller, projectId, { hold });
  if (hold) {
    await tx.execute(sql`select 1 from reviews where id = ${reviewId}::uuid for update`);
    row = await find();
    if (!row) throw notFound();
    // It went to another workspace with its project meanwhile.
    if (row.workspaceId !== workspaceId) throw new V2Error(409, 'changed');
  }
  if (hold && row.suspended) throw new V2Error(403, 'suspended');
  return { reviewId, workspaceId, projectId, as, may: as === 'guest' ? 'read' : 'send' };
}
/** The same, for what changes a link or its notes. */
export async function sendsTo(tx: Db, caller: Caller, reviewId: string, hold?: { hold?: true }): Promise<ReviewAccess> {
  const access = await reviewAccess(tx, caller, reviewId, hold);
  if (access.may !== 'send') throw new V2Error(403, 'not_yours');
  return access;
}

/* The other side of a link: whoever has its address, without an account. Its secret opens this one link, while it is on. */
/** Whether the page of a link `r` answers at all, given its workspace `w` and its project `p`, if any. */
const linkOpen = sql`r.ended_at is null and r.off_at is null and r.suspended_at is null and (r.ends_at is null or r.ends_at > now())
  and w.deleted_at is null and w.suspended_at is null and p.deleted_at is null and p.suspended_at is null`;
export interface OpenLink { id: string; hash: string; title: string; by: string; password: string | null; /** What opens it instead of the password; null when it has none. */ pass: string | null; comments: boolean; download: boolean; endsAt: string | null }
/** The link whose secret has this hash, or null: one that is off, or over, is as if it had never been. */
export async function openLink(db: Db, env: CloudflareBindings, hash: string): Promise<OpenLink | null> {
  const [row] = rowsOf<Omit<OpenLink, 'pass'>>(await db.execute(sql`select r.id, r.secret_hash as hash, r.title, coalesce(nullif(trim(u.name), ''), w.name) as by, r.password, r.comments, r.download, r.ends_at as "endsAt"
    from reviews r join workspaces w on w.id = r.workspace_id left join projects p on p.id = r.project_id left join "user" u on u.id = r.by where r.secret_hash = ${hash} and ${linkOpen}`));
  // It names the password's own salt, so that a new one, even the same, asks everyone again.
  return row ? { ...row, pass: row.password && await signed(env, 'review-pass', `${hash}:${row.password}`) } : null;
}
export const gone = () => new V2Error(404, 'gone');
/** Lets a visitor in with the link's secret and, where there is a password, what they were given for it. */
export async function visitorAt(db: Db, env: CloudflareBindings, secret: string, pass: string | undefined): Promise<OpenLink> {
  const link = await openLink(db, env, await sha256Hex(new TextEncoder().encode(secret)));
  if (!link) throw gone();
  if (link.pass !== null && !constantTimeEqual(link.pass, pass ?? '')) throw new V2Error(401, 'password');
  return link;
}
