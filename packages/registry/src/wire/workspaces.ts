import { z } from 'zod';
import { IsoDate, Uuid } from './common';
import { Activity, Name, Person, Role } from './people';
import { SentInvite } from './invites';
import { ProjectDto } from './projects';
import { Empty, NoContent, Req } from './req';
import { ExtensionCloudId } from './sync';

export const WorkspaceDto = z.object({
  id: Uuid, name: z.string(), role: Role,
  /** The one a request that names no workspace is about. It says nothing about what the workspace may do. */ default: z.boolean(),
  plan: z.enum(['aerolite', 'aero']).nullable(),
  /** The plan lets it take pushes and invite guests: any plan for one person, one for members once there are more. */ hosts: z.boolean(),
  /** The plan lets it invite members. */ takesMembers: z.boolean(),
  members: z.number().int(), createdAt: IsoDate, suspended: z.boolean(),
  /** Its projects take small proxies and leave the originals on people's drives. */ proxiesOnly: z.boolean(),
  /** With `proxiesOnly`: its people may let originals go up for one render in Powermove Cloud, each time with a yes. */ cloudOriginals: z.boolean(),
  /** Deleted, and when its data goes. Only its owners still see it. */
  deletedAt: IsoDate.nullable(), goneAt: IsoDate.nullable(),
});
export type WorkspaceDto = z.infer<typeof WorkspaceDto>;
export const WorkspaceMember = Person.extend({ role: Role, joinedAt: IsoDate });
export type WorkspaceMember = z.infer<typeof WorkspaceMember>;
const Id = z.object({ workspaceId: Uuid });
const MemberId = Id.extend({ userId: z.string().min(1).max(200) });

export const Workspaces = {
  /* Every workspace is alike, the one made with the account too. A person always owns one: `last_workspace` 409 when they
     would leave, delete or stop owning their last. */
  /** GET /v2/workspaces: the default one first, then by name. */
  List: { Req: Req(), Res: z.object({ items: z.array(WorkspaceDto) }) },
  /** POST /v2/workspaces. It takes no push and invites nobody until it has a plan (`hosts`). */
  Create: { Req: Req(Empty, Empty, z.object({ name: Name })), Res: WorkspaceDto },
  /** GET /v2/workspaces/:workspaceId. `invites` (open ones, projects' included) are for owners; others get none.
      `extensions`: all that everyone in it reads the source of, in its Library or held in a project. */
  Get: { Req: Req(Id), Res: z.object({ workspace: WorkspaceDto, people: z.array(WorkspaceMember), invites: z.array(SentInvite), extensions: z.array(z.object({ id: ExtensionCloudId, extensionId: z.string() })) }) },
  /** PATCH /v2/workspaces/:workspaceId, owners. `proxiesOnly` is for what is pushed from now on: originals that are there
      stay. `cloudOriginals`: turning it on needs `allow_cloud_originals`. */
  Change: { Req: Req(Id, Empty, z.object({ name: Name.optional(), proxiesOnly: z.boolean().optional(), cloudOriginals: z.boolean().optional() }).refine((asked) => Object.values(asked).some((value) => value !== undefined))), Res: WorkspaceDto },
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
