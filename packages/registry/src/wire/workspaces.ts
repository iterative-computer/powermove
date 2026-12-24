import { z } from 'zod';
import { IsoDate, Uuid } from './common';
import { Activity, Name, Person, Role } from './people';
import { SentInvite } from './invites';
import { ProjectDto } from './projects';
import { Empty, NoContent, Req } from './req';

export const WorkspaceDto = z.object({
  id: Uuid, name: z.string(), /** The account's own: only ever them, never left or deleted. */ personal: z.boolean(), role: Role,
  plan: z.enum(['aerolite', 'aero']).nullable(), /** Whether the plan lets it take pushes and invite people. */ hosts: z.boolean(),
  members: z.number().int(), createdAt: IsoDate, suspended: z.boolean(),
  /** Its projects take small proxies and leave the originals on people's drives. */ proxiesOnly: z.boolean(),
  /** Deleted, and when its data goes. Only its owners still see it. */
  deletedAt: IsoDate.nullable(), goneAt: IsoDate.nullable(),
});
export type WorkspaceDto = z.infer<typeof WorkspaceDto>;
export const WorkspaceMember = Person.extend({ role: Role, joinedAt: IsoDate });
export type WorkspaceMember = z.infer<typeof WorkspaceMember>;
const Id = z.object({ workspaceId: Uuid });
const MemberId = Id.extend({ userId: z.string().min(1).max(200) });

export const Workspaces = {
  /** GET /v2/workspaces: the caller's own first, then teams by name. */
  List: { Req: Req(), Res: z.object({ items: z.array(WorkspaceDto) }) },
  /** POST /v2/workspaces: a team. It takes no push and invites nobody until it has a plan of its own (`hosts`). */
  Create: { Req: Req(Empty, Empty, z.object({ name: Name })), Res: WorkspaceDto },
  /** GET /v2/workspaces/:workspaceId. `invites` (open ones, projects' included) are for owners; others get none. */
  Get: { Req: Req(Id), Res: z.object({ workspace: WorkspaceDto, people: z.array(WorkspaceMember), invites: z.array(SentInvite) }) },
  /** PATCH /v2/workspaces/:workspaceId, owners. `proxiesOnly` is for what is pushed from now on: originals that are there
      stay. */
  Change: { Req: Req(Id, Empty, z.object({ name: Name.optional(), proxiesOnly: z.boolean().optional() }).refine((asked) => Object.values(asked).some((value) => value !== undefined))), Res: WorkspaceDto },
  /** DELETE /v2/workspaces/:workspaceId, owners: gone for everyone at once, restorable for 30 days. Its plan ends now. */
  Delete: { Req: Req(Id), Res: NoContent },
  /** POST /v2/workspaces/:workspaceId/restore, owners. */
  Restore: { Req: Req(Id), Res: WorkspaceDto },
  /** POST /v2/workspaces/:workspaceId/leave */
  Leave: { Req: Req(Id), Res: NoContent },
  /** PATCH /v2/workspaces/:workspaceId/members/:userId, owners. Making an owner needs `make_owner`. */
  SetRole: { Req: Req(MemberId, Empty, z.object({ role: Role })), Res: NoContent },
  /** DELETE /v2/workspaces/:workspaceId/members/:userId, owners. */
  Remove: { Req: Req(MemberId), Res: NoContent },
  /** GET /v2/workspaces/:workspaceId/projects. `deleted=1`: those still held, for owners. */
  Projects: { Req: Req(Id, z.object({ deleted: z.literal('1').optional() })), Res: z.object({ items: z.array(ProjectDto) }) },
  /** GET /v2/workspaces/:workspaceId/activity, owners: newest first, 100 at a time. */
  Activity: { Req: Req(Id, z.object({ before: z.string().max(100).optional() })), Res: z.object({ items: z.array(Activity), before: z.string().nullable() }) },
} as const;
