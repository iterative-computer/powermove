import { z } from 'zod';
import { IsoDate, Sha1, Uuid } from './common';
import { Person } from './people';
import { Empty, NoContent, Req } from './req';

/** An extension's own id in the cloud: a workspace's, or a Store one's. */
export const CloudId = z.string().regex(/^(ext_|store:)[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/);
/** One exact version: the git tree of its folder. */
export const ExtensionVersion = z.object({ cloudId: CloudId, tree: Sha1 });
const Readers = z.array(z.string().min(1).max(200)).max(500);
const ProjectId = z.object({ projectId: Uuid });
const WorkspaceId = z.object({ workspaceId: Uuid });

/** A version with a guest's change in it. It runs in the sandbox, on every Mac but `by`'s own, unless it is `accepted`:
    whoever pushed it last, and whether it was edited, merged or restored since. */
export const GuestVersion = ExtensionVersion.extend({
  /** The library's version it started from. */
  base: Sha1.nullable(), by: Person.nullable(), state: z.enum(['waiting', 'accepted', 'undone']), pushedAt: IsoDate,
  decidedBy: Person.nullable(), decidedAt: IsoDate.nullable(),
});
export type GuestVersion = z.infer<typeof GuestVersion>;

export const ExtensionTrust = {
  /** GET /v2/workspaces/:workspaceId/blocks, members. A Mac refuses to load a blocked tree under any id. */
  Blocks: { Req: Req(WorkspaceId), Res: z.object({ items: z.array(ExtensionVersion.extend({ reason: z.string(), by: Person.nullable(), createdAt: IsoDate })) }) },
  /** PUT /v2/workspaces/:workspaceId/blocks/:tree, owners. */
  Block: { Req: Req(WorkspaceId.extend({ tree: Sha1 }), Empty, z.object({ cloudId: CloudId, reason: z.string().trim().max(500) })), Res: NoContent },
  /** DELETE /v2/workspaces/:workspaceId/blocks/:tree, owners, with `unblock_extension`. */
  Unblock: { Req: Req(WorkspaceId.extend({ tree: Sha1 })), Res: NoContent },
  /** GET /v2/projects/:projectId/extension-trust, everyone in it: what the app needs before it loads the project's
      extensions. `readers` are the guests a yes is about, now. */
  Get: { Req: Req(ProjectId), Res: z.object({ blocked: z.array(Sha1), guestVersions: z.array(GuestVersion), readers: z.array(Person) }) },
  /** POST /v2/projects/:projectId/guest-versions/accept, members, with `accept_guest_change`. `changed` 409: the guest
      pushed a newer one, or `readers` isn't who can read it any more; `blocked` 409. */
  Accept: { Req: Req(ProjectId, Empty, ExtensionVersion.extend({ readers: Readers })), Res: NoContent },
  /** POST /v2/projects/:projectId/guest-versions/undo, members: stops offering it. It stays sandboxed for good. */
  Undo: { Req: Req(ProjectId, Empty, ExtensionVersion), Res: NoContent },
  /** POST /v2/projects/:projectId/guest-reads, members, with `widen_guest_reading`: its guests may read this version.
      `changed` 409: `readers` isn't its guests any more. */
  LetGuestsRead: { Req: Req(ProjectId, Empty, ExtensionVersion.extend({ readers: Readers })), Res: NoContent },
} as const;
