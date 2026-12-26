/* Invites to a workspace or to one project. The two tables differ only in what they lead to; `kind` says which. */
import { and, asc, eq, gt, isNull, or, sql, type SQL } from 'drizzle-orm';
import type { ReceivedInvite, SentInvite } from '@powermove/registry/wire';
import type { Caller } from './access';
import type { Db } from './db/client';
import { user } from './db/auth-schema';
import { outer } from './db/list';
import { projectInvites, projects, publishers, workspaceInvites, workspaces } from './db/schema';
import { changed } from './live';
import { personColumns, toPerson } from './people';

export const INVITE_DAYS = 7;
const TABLES = { workspace: workspaceInvites, project: projectInvites } as const;
export type InviteKind = keyof typeof TABLES;
type Table = (typeof TABLES)[InviteKind];
/** An invite still to be answered. */
const open = (table: Table) => and(eq(table.state, 'open'), gt(table.expiresAt, sql`now()`));
/** An invite is the caller's by their account or their address, and only once that address is verified. */
const addressedTo = (table: Table, userId: string) => sql`exists (select 1 from "user" u where u.id = ${userId} and u.email_verified and (u.id = ${outer(table.userId)} or lower(u.email) = ${outer(table.email)}))`;

/** The open invites to a workspace and to its projects, or to one project. */
export async function sentInvites(db: Db, of: { workspaceId: string } | { projectId: string }): Promise<SentInvite[]> {
  const handle = (table: Table) => sql<string | null>`(select '@' || p.handle from publishers p where p.user_id = ${outer(table.userId)})`;
  const toWorkspace = 'workspaceId' in of ? await db.select({ invite: workspaceInvites, handle: handle(workspaceInvites), by: personColumns }).from(workspaceInvites)
    .innerJoin(user, eq(user.id, workspaceInvites.invitedBy)).leftJoin(publishers, eq(publishers.userId, user.id))
    .where(and(eq(workspaceInvites.workspaceId, of.workspaceId), open(workspaceInvites))).orderBy(asc(workspaceInvites.createdAt)) : [];
  const toProjects = await db.select({ invite: projectInvites, handle: handle(projectInvites), by: personColumns, project: { id: projects.id, name: projects.name } }).from(projectInvites)
    .innerJoin(projects, and(eq(projects.id, projectInvites.projectId), isNull(projects.deletedAt)))
    .innerJoin(user, eq(user.id, projectInvites.invitedBy)).leftJoin(publishers, eq(publishers.userId, user.id))
    .where(and('workspaceId' in of ? eq(projects.workspaceId, of.workspaceId) : eq(projects.id, of.projectId), open(projectInvites))).orderBy(asc(projectInvites.createdAt));
  const dto = (row: { invite: Pick<typeof projectInvites.$inferSelect, 'id' | 'email' | 'createdAt' | 'expiresAt'>; handle: string | null; by: Parameters<typeof toPerson>[0] }) => ({
    id: row.invite.id, to: row.invite.email ?? row.handle ?? '', by: toPerson(row.by, true), createdAt: row.invite.createdAt.toISOString(), expiresAt: row.invite.expiresAt.toISOString(),
  });
  return [...toWorkspace.map((row) => ({ ...dto(row), project: null, role: row.invite.role })), ...toProjects.map((row) => ({ ...dto(row), project: row.project, role: null }))];
}

/** The open invites waiting for the caller. */
export async function receivedInvites(db: Db, caller: Caller): Promise<ReceivedInvite[]> {
  const live = and(isNull(workspaces.deletedAt), isNull(workspaces.suspendedAt)), workspace = { id: workspaces.id, name: workspaces.name };
  const [toWorkspaces, toProjects] = await Promise.all([
    db.select({ invite: workspaceInvites, workspace, from: personColumns }).from(workspaceInvites).innerJoin(workspaces, eq(workspaces.id, workspaceInvites.workspaceId))
      .innerJoin(user, eq(user.id, workspaceInvites.invitedBy)).leftJoin(publishers, eq(publishers.userId, user.id))
      .where(and(addressedTo(workspaceInvites, caller.userId), open(workspaceInvites), live)).orderBy(asc(workspaceInvites.createdAt)),
    db.select({ invite: projectInvites, workspace, project: { id: projects.id, name: projects.name }, from: personColumns }).from(projectInvites)
      .innerJoin(projects, eq(projects.id, projectInvites.projectId)).innerJoin(workspaces, eq(workspaces.id, projects.workspaceId))
      .innerJoin(user, eq(user.id, projectInvites.invitedBy)).leftJoin(publishers, eq(publishers.userId, user.id))
      .where(and(addressedTo(projectInvites, caller.userId), open(projectInvites), live, isNull(projects.deletedAt), isNull(projects.suspendedAt))).orderBy(asc(projectInvites.createdAt)),
  ]);
  const dto = (row: { invite: { id: string; createdAt: Date; expiresAt: Date }; workspace: { id: string; name: string }; from: Parameters<typeof toPerson>[0] }) =>
    ({ id: row.invite.id, from: toPerson(row.from, true), workspace: row.workspace, createdAt: row.invite.createdAt.toISOString(), expiresAt: row.invite.expiresAt.toISOString() });
  return [...toWorkspaces.map((row) => ({ ...dto(row), project: null, role: row.invite.role })), ...toProjects.map((row) => ({ ...dto(row), project: row.project, role: null }))];
}

export interface Invite {
  kind: InviteKind; id: string; workspaceId: string; projectId: string | null; role: 'owner' | 'member'; invitedBy: string;
  /** Not answered, cancelled or past its time. */
  open: boolean;
}
async function find(tx: Db, id: string, where: (table: Table) => SQL | undefined): Promise<Invite | null> {
  const [toWorkspace] = await tx.select({ row: workspaceInvites, open: sql<boolean>`${open(workspaceInvites)}` }).from(workspaceInvites).where(and(eq(workspaceInvites.id, id), where(workspaceInvites))).limit(1);
  if (toWorkspace) { const { row } = toWorkspace; return { kind: 'workspace', id, workspaceId: row.workspaceId, projectId: null, role: row.role, invitedBy: row.invitedBy, open: toWorkspace.open }; }
  const [toProject] = await tx.select({ row: projectInvites, workspaceId: projects.workspaceId, open: sql<boolean>`${open(projectInvites)}` }).from(projectInvites)
    .innerJoin(projects, eq(projects.id, projectInvites.projectId)).where(and(eq(projectInvites.id, id), where(projectInvites))).limit(1);
  return toProject ? { kind: 'project', id, workspaceId: toProject.workspaceId, projectId: toProject.row.projectId, role: 'member', invitedBy: toProject.row.invitedBy, open: toProject.open } : null;
}
export const inviteById = (tx: Db, id: string) => find(tx, id, () => undefined);
export const inviteFor = (tx: Db, caller: Caller, id: string) => find(tx, id, (table) => addressedTo(table, caller.userId));

/** Answers an open invite, once: false when it was already answered, cancelled or too old. */
export async function close(tx: Db, invite: Pick<Invite, 'kind' | 'id'>, state: 'accepted' | 'declined' | 'cancelled'): Promise<boolean> {
  const table = TABLES[invite.kind];
  changed({ invite: invite.id });
  return (await tx.update(table).set({ state, closedAt: sql`now()` }).where(and(eq(table.id, invite.id), open(table))).returning({ id: table.id })).length > 0;
}

/** Cancels a person's open invites in a workspace (or one project of it): those they `sent`, those they `received`. */
export async function closeInvitesFor(tx: Db, workspaceId: string, userId: string, which: 'sent' | 'received' | 'both', projectId?: string): Promise<void> {
  for (const table of [workspaceInvites, projectInvites] as const) {
    if (projectId && table === workspaceInvites) continue;
    const within = table === workspaceInvites ? eq(workspaceInvites.workspaceId, workspaceId)
      : projectId ? eq(projectInvites.projectId, projectId) : sql`${projectInvites.projectId} in (select ${projects.id} from ${projects} where ${projects.workspaceId} = ${workspaceId}::uuid)`;
    const sent = eq(table.invitedBy, userId), received = addressedTo(table, userId);
    const closed = await tx.update(table).set({ state: 'cancelled', closedAt: sql`now()` }).where(and(within, eq(table.state, 'open'), which === 'sent' ? sent : which === 'received' ? received : or(sent, received))).returning({ id: table.id });
    for (const { id } of closed) changed({ invite: id });
  }
}
