import { z } from 'zod';
import { Avatar, Someone } from './avatar';
import { Handle, IsoDate, typedName, Uuid } from './common';
import { NoContent, Empty, Req } from './req';
import { RenderState } from './renders';
import { ReviewRound } from './reviews';

/* Everything under /v2 fails as `{"error":{"code","reason"?}}`. The people routes' codes:
   unauthorized 401 · not_found 404 (it isn't there, or isn't the caller's to know of) · suspended 403 · owners_only 403 ·
   members_only 403 · person_required 403 (a signature is missing or no good; see person.ts) · plan_required 402 (the
   workspace's plan doesn't include this) · last_workspace 409 (a person always owns one) · last_owner 409 ·
   limit_reached 409, its `reason` says which · rate_limited 429 · bad_request 400; others are named on their route. */

/** Someone, as the reader may see them. `email` is a verified address, given only to people of the same workspace and to
    whoever they invited. */
export const Person = z.object({ id: z.string().min(1), name: z.string(), handle: Handle.nullable(), email: z.email().nullable(), avatar: Avatar.optional() });
export type Person = z.infer<typeof Person>;
export const Role = z.enum(['owner', 'member']);
export type Role = z.infer<typeof Role>;
/** What people call a workspace or a project. */
export const Name = typedName(120);

const Named = z.object({ id: z.string(), name: z.string() });
/** What an activity line or a notice is about, by the names it had then. People come with the avatar they have now. */
export const Detail = z.object({
  workspace: Named.optional(), project: Named.optional(), person: Someone.optional(), mac: Named.optional(),
  /** An invite's address or @handle, as it was typed. */
  to: z.string().optional(), role: Role.optional(), from: z.string().optional(),
  extension: z.object({ id: z.string(), tree: z.string() }).optional(), /** Whose change to it was accepted. */ guests: z.array(Someone).optional(), reason: z.string().optional(),
  render: z.object({ id: Uuid, /** Where the request is now, in a notice; without it, nobody knows any more. */ state: RenderState.optional() }).optional(), branch: Named.optional(),
  /** Footage that goes, or went: how much, and from when. `sent`: whether videos at review links are all of it, or go too. */
  footage: z.object({ bytes: z.number().int().nonnegative().optional(), at: IsoDate, sent: z.enum(['only', 'too']).optional() }).optional(),
  /** A round of notes at a review link, in a notice of kind `review_round`. */ review: ReviewRound.optional(),
  /** One of the reader's own renders in Powermove Cloud. */ cloudRender: z.object({ id: Uuid }).optional(),
});
export type Detail = z.infer<typeof Detail>;

/** `kind` and `action` are open sets: an app shows those it knows. */
export const Notice = z.object({ id: Uuid, kind: z.string(), detail: Detail, createdAt: IsoDate, readAt: IsoDate.nullable() });
export type Notice = z.infer<typeof Notice>;
export const Activity = z.object({ id: Uuid, action: z.string(), /** Null once they closed their account. */ actor: Person.nullable(), detail: Detail, createdAt: IsoDate });
export type Activity = z.infer<typeof Activity>;

export const Notices = {
  /** GET /v2/notices: the caller's own, newest first, kept 90 days. A request to render has one, which moves on
      with it: the latest takes the place of those before, unread. */
  List: { Req: Req(), Res: z.object({ items: z.array(Notice), unread: z.number().int() }) },
  /** POST /v2/notices/read */
  Read: { Req: Req(Empty, Empty, z.object({ ids: z.array(Uuid).min(1).max(200) })), Res: NoContent },
} as const;
export const Reports = {
  /** POST /v2/reports: about a workspace or project the caller is in, or one they are invited to (by the invite). */
  Add: { Req: Req(Empty, Empty, z.object({ about: z.enum(['workspace', 'project', 'invite']), id: Uuid, reason: z.string().trim().min(1).max(1000) })), Res: NoContent },
} as const;
