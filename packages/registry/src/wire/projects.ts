import { z } from 'zod';
import { IsoDate, Uuid } from './common';
import { Name, Person } from './people';
import { SentInvite } from './invites';
import { Empty, NoContent, Req } from './req';

/** The id inside a `.pmv`. Not a secret: it finds a project only among those the caller can open. */
export const DocumentId = z.string().min(1).max(128).regex(/^[\x21-\x7e]+$/);
export const ProjectRole = z.enum(['owner', 'member', 'guest']);
export const ProjectDto = z.object({
  id: Uuid, documentId: DocumentId, name: z.string(), /** What the caller is to it. */ as: ProjectRole,
  workspace: z.object({ id: Uuid, name: z.string() }), guests: z.number().int(),
  createdAt: IsoDate, updatedAt: IsoDate, suspended: z.boolean(), deletedAt: IsoDate.nullable(), goneAt: IsoDate.nullable(),
  /** The picture it has now (`Picture`): another id when that changes. */
  picture: Uuid.nullable(),
});
export type ProjectDto = z.infer<typeof ProjectDto>;
/** A project met outside its workspace, with who it belongs to. */
export const FoundProject = ProjectDto.extend({ owners: z.array(Person) });
export type FoundProject = z.infer<typeof FoundProject>;
const Id = z.object({ projectId: Uuid });
export const PICTURE_BYTES = 200 * 1024;

export const Projects = {
  /** POST /v2/projects, members of the workspace. The same document again answers with the project that is there. */
  Create: { Req: Req(Empty, Empty, z.object({
    workspaceId: Uuid, documentId: DocumentId, name: Name,
    /** The review links the caller made of it before, with what clients wrote there, go along. Only if they said so: until then
        nobody else reads those. */
    reviews: z.boolean().default(false),
  })), Res: ProjectDto },
  /** GET /v2/projects/shared: every project the caller is a guest of. */
  Shared: { Req: Req(), Res: z.object({ items: z.array(FoundProject) }) },
  /** GET /v2/projects/find?documentId=…: those the caller can open that hold this document. */
  Find: { Req: Req(Empty, z.object({ documentId: DocumentId })), Res: z.object({ items: z.array(FoundProject) }) },
  /** GET /v2/projects/:projectId */
  Get: { Req: Req(Id), Res: ProjectDto },
  /** GET /v2/projects/:projectId/people. Members see everyone, and `invites` still open. A guest sees the owners and the
      other guests, without addresses, and how many `others` can open it. */
  People: { Req: Req(Id), Res: z.object({ people: z.array(Person.extend({ as: ProjectRole, since: IsoDate })), others: z.number().int(), invites: z.array(SentInvite) }) },
  /** PATCH /v2/projects/:projectId, members. */
  Rename: { Req: Req(Id, Empty, z.object({ name: Name })), Res: ProjectDto },
  /** DELETE /v2/projects/:projectId, owners: gone for everyone at once, restorable for 30 days. */
  Delete: { Req: Req(Id), Res: NoContent },
  /** POST /v2/projects/:projectId/restore, owners. `project_exists` 409 if the document was pushed anew since. */
  Restore: { Req: Req(Id), Res: ProjectDto },
  /** POST /v2/projects/:projectId/move, owners who are in the other workspace: the same project, there from now on. Its
      people have it instead; its guests keep it. `project_exists` 409 if that document is there already, `has_extensions`
      409 if it uses extensions of the workspace it is in; refused as a push is where there is no plan or room for it. */
  Move: { Req: Req(Id, Empty, z.object({ workspaceId: Uuid })), Res: ProjectDto },
  /** GET /v2/projects/:projectId/picture: what it looks like, a JPEG, for whoever hasn't got it on their Mac. */
  Picture: { Req: Req(Id) },
  /** PUT /v2/projects/:projectId/picture, whoever is in it: a JPEG as base64, no larger than `PICTURE_BYTES`. */
  SetPicture: { Req: Req(Id, Empty, z.object({ jpeg: z.base64() })), Res: NoContent },
  /** POST /v2/projects/:projectId/leave, guests. */
  Leave: { Req: Req(Id), Res: NoContent },
  /** DELETE /v2/projects/:projectId/guests/:userId, owners. */
  RemoveGuest: { Req: Req(Id.extend({ userId: z.string().min(1).max(200) })), Res: NoContent },
} as const;
