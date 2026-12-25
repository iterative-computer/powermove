import { z } from 'zod';
import { IsoDate, Uuid } from './common';
import { Person, Role } from './people';
import { Empty, NoContent, Req } from './req';
import { ExtensionCloudId } from './sync';

/** Who an invite is for: a `@handle`, or an email address. */
export const InviteTo = z.string().trim().toLowerCase().pipe(z.union([z.string().regex(/^@[a-z0-9][a-z0-9-]{1,38}$/), z.email().max(254)]));
/** An open invite, as the inviting side sees it. */
export const SentInvite = z.object({
  id: Uuid, to: z.string(), project: z.object({ id: Uuid, name: z.string() }).nullable(), role: Role.nullable(),
  by: Person, createdAt: IsoDate, expiresAt: IsoDate,
});
export type SentInvite = z.infer<typeof SentInvite>;
/** An invite, as the person invited sees it: `from` with their verified address, since every other name here is
    whatever its owner typed. `project` is null for a workspace, `role` for a project. */
export const ReceivedInvite = z.object({
  id: Uuid, from: Person, workspace: z.object({ id: Uuid, name: z.string() }), project: z.object({ id: Uuid, name: z.string() }).nullable(),
  role: Role.nullable(), createdAt: IsoDate, expiresAt: IsoDate,
});
export type ReceivedInvite = z.infer<typeof ReceivedInvite>;
const Id = z.object({ inviteId: Uuid });
/** `emailed`: whether the mail went out. The invite waits in their app either way. */
const Sent = z.object({ invite: SentInvite, emailed: z.boolean() });

export const Invites = {
  /** POST /v2/workspaces/:workspaceId/invites, owners, with `invite`. Inviting someone again replaces their open invite.
      `extensions`: those everyone in the workspace reads (`Workspaces.Get`), as the owner was shown, since this person will
      too. `changed` 409 when they are others by now. `no_such_handle` 404, `already_in`
      409. */
  ToWorkspace: { Req: Req(z.object({ workspaceId: Uuid }), Empty, z.object({ to: InviteTo, role: Role, extensions: z.array(ExtensionCloudId).max(2000).default([]) })), Res: Sent },
  /** POST /v2/projects/:projectId/invites, owners, with `invite`. `extensions`: those whose source the project's guests
      may read, as the owner was shown (`open` of the project's `Exposure`), since this person will too. `changed` 409 when
      they are others by now. */
  ToProject: { Req: Req(z.object({ projectId: Uuid }), Empty, z.object({ to: InviteTo, extensions: z.array(ExtensionCloudId).max(500).default([]) })), Res: Sent },
  /** GET /v2/invites: open ones for the caller, by their account or their verified address. */
  List: { Req: Req(), Res: z.object({ items: z.array(ReceivedInvite) }) },
  /** POST /v2/invites/:inviteId/accept, with `accept_invite`. `invite_closed` 409: used, cancelled, expired, or from
      someone who is no longer an owner. */
  Accept: { Req: Req(Id), Res: z.object({ workspaceId: Uuid.nullable(), projectId: Uuid.nullable() }) },
  /** POST /v2/invites/:inviteId/decline */
  Decline: { Req: Req(Id), Res: NoContent },
  /** DELETE /v2/invites/:inviteId, owners of the workspace it is for. */
  Cancel: { Req: Req(Id), Res: NoContent },
} as const;
