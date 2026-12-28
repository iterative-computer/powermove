/* Projects as the people in them see them. */
import { and, desc, eq, inArray, isNull, or, sql, type SQL } from 'drizzle-orm';
import type { FoundProject, ProjectDto } from '@powermove/registry/wire';
import type { Caller, Member, Role } from './access';
import type { Db } from './db/client';
import { projectGuests, projects, workspaceMembers, workspaces } from './db/schema';
import { outer } from './db/list';
import { goneAt, ownersOf, stillHeld } from './people';

const columns = {
  project: projects, workspace: { id: workspaces.id, name: workspaces.name, suspendedAt: workspaces.suspendedAt },
  guests: sql<number>`(select count(*)::int from project_guests g where g.project_id = ${outer(projects.id)})`,
  picture: sql<string | null>`(select i.id from project_pictures i where i.project_id = ${outer(projects.id)})`,
};
type Row = { project: typeof projects.$inferSelect; workspace: { id: string; name: string; suspendedAt: Date | null }; guests: number; picture: string | null };
const toProject = ({ project, workspace, guests, picture }: Row, as: Role | 'guest'): ProjectDto => ({
  id: project.id, documentId: project.documentId, name: project.name, as, workspace: { id: workspace.id, name: workspace.name }, guests,
  createdAt: project.createdAt.toISOString(), updatedAt: project.updatedAt.toISOString(), suspended: project.suspendedAt !== null || workspace.suspendedAt !== null,
  deletedAt: project.deletedAt?.toISOString() ?? null, goneAt: goneAt(project.deletedAt), picture,
});

/** Its first push is still on its way: there is nothing in it yet for anyone but the person who shares it. */
const begun = ({ userId }: Caller) => or(eq(projects.createdBy, userId), sql`exists (select 1 from project_refs r where r.project_id = ${outer(projects.id)})`);

/** A workspace's projects, for one of its members: live ones, or those deleted and still held. */
export async function projectsIn(db: Db, caller: Caller, member: Member, deleted: boolean): Promise<ProjectDto[]> {
  const rows = await db.select(columns).from(projects).innerJoin(workspaces, eq(workspaces.id, projects.workspaceId))
    .where(and(eq(projects.workspaceId, member.workspaceId), deleted ? stillHeld(projects.deletedAt) : and(isNull(projects.deletedAt), begun(caller))))
    .orderBy(desc(projects.updatedAt), desc(projects.id));
  return rows.map((row) => toProject(row, member.role));
}

/** The live projects `where` finds among those the caller can open, with who they belong to. */
export async function projectsFor(db: Db, caller: Caller, where?: SQL): Promise<FoundProject[]> {
  const rows = await db.select({ ...columns, role: workspaceMembers.role }).from(projects).innerJoin(workspaces, eq(workspaces.id, projects.workspaceId))
    .leftJoin(workspaceMembers, and(eq(workspaceMembers.workspaceId, projects.workspaceId), eq(workspaceMembers.userId, caller.userId)))
    .leftJoin(projectGuests, and(eq(projectGuests.projectId, projects.id), eq(projectGuests.userId, caller.userId)))
    .where(and(isNull(projects.deletedAt), isNull(workspaces.deletedAt), or(sql`${workspaceMembers.userId} is not null`, sql`${projectGuests.userId} is not null`), where))
    .orderBy(desc(projects.updatedAt), desc(projects.id));
  const owners = await ownersOf(db, [...new Set(rows.map((row) => row.workspace.id))]);
  return rows.map((row) => ({ ...toProject(row, row.role ?? 'guest'), owners: owners.get(row.workspace.id)! }));
}
export const sharedWith = (db: Db, caller: Caller) => projectsFor(db, caller, and(isNull(workspaceMembers.userId), begun(caller)));
export const withDocument = (db: Db, caller: Caller, documentId: string) => projectsFor(db, caller, eq(projects.documentId, documentId));
export async function projectDto(db: Db, caller: Caller, projectId: string): Promise<ProjectDto> {
  const [found] = await projectsFor(db, caller, inArray(projects.id, [projectId]));
  const { owners: _owners, ...project } = found!;
  return project;
}
