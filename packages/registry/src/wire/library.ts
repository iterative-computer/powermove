import { z } from 'zod';
import { IsoDate, Sha1, Uuid } from './common';
import { Empty, NoContent, Req } from './req';
import { BlockedVersion, ClearedVersion, ExtensionCloudId, Exposure, LineMove, Stamp, SYNC_LIMITS } from './sync';

/* A workspace's Library, under `/v2/workspaces/:workspaceId/library`: its extensions, one line each, which its projects
   draw from too. Everyone in the workspace reads all of it, adds to it and changes it; a guest reads what their project uses
   and never comes here. An extension is at home in one workspace, and in another it is a copy with an id of its own.

   Sync is each person's own, for each workspace they are in: on wherever the plan has it, until they turn it off there, which
   nothing but they turns on again. What one of their Macs moves the others take by themselves. What anybody else moved never
   runs by itself: it is there to be pulled (`LibraryLine.yours`).

   A Mac of theirs is one they approved (person.ts), so the rules there for a new Mac, a lost one and a removed one are the
   rules here. It signs what it moves with its `syncKey`, which asks nobody, so that sync goes on by itself. Once they have
   one, a line of a Library they sync moves in their name only with such a signature: by Push here, and by a project's Push
   and Restart as well. Before that whatever holds their sign-in may move it, and no Mac takes it by itself: there is only
   the one, or another they didn't approve.

   The signature is `X-Powermove-Mac: <syncKey>.<time>.<signature>`, the time in milliseconds and within five minutes of the
   server's, the rest as in person.ts over the UTF-8 bytes of
   "powermove-mac\n1\n<user id>\n<time>\n<METHOD>\n<path>\n<SHA-256 of the body, hex>".
   Where one is needed and there is no good one: `mac_required` 403.

   Objects go up and down as a project's do. These are the same requests as in `Sync`, with
   `/v2/workspaces/:workspaceId/library` in place of the project: /missing (objects), /objects, /uploads and its parts (kind
   `object`), /objects/list, /objects/fetch. What is there counts as the workspace's storage.

   Without a plan that hosts (`WorkspaceDto.hosts`), starting and pushing are `plan_required` 402. Reading, stopping and links
   go on, and everything stays. Whoever leaves the workspace, or is removed, reads nothing of it any more; their links there
   end, and what they added stays. */
export const LIBRARY_MAC_HEADER = 'X-Powermove-Mac';

/** The caller's Mac that moved something or stood for it later (Push), as in `PersonKeys`. Null: another person's doing, or
    moved with the sign-in alone and no Mac has stood for it since. `asks`: that Mac was let in by email with no approved one
    left, so another Mac asks its person before taking this. */
const Mover = z.object({ id: Uuid, name: z.string(), asks: z.boolean() }).nullable();
export const LibraryLine = z.object({
  id: ExtensionCloudId, extensionId: z.string(), commit: Sha1, tree: Sha1, /** Whose change the newest version is. */ by: Stamp, mac: Mover,
  /** The newest version the caller moved the line to: what their other Macs take by themselves, when it has a `mac` and that
      doesn't ask. Anything after it is by others and waits for a person. Null: they never moved it. */
  yours: z.object({ commit: Sha1, tree: Sha1, at: IsoDate, mac: Mover }).nullable(),
  /** Taken out of the Library, and by whom. The line stays for the projects that use it. */
  removed: Stamp.nullable(),
});
export type LibraryLine = z.infer<typeof LibraryLine>;
const StoreItem = z.object({ repoId: Uuid, release: Uuid, /** Changed on a Mac; the changes stay there. */ edited: z.boolean().default(false) });

/** Guests who read an extension: a change to it reaches them. `told`: this was named to the caller since sync was last off. */
export const LibraryReaders = Exposure.pick({ projectId: true, name: true, guests: true }).extend({
  workspaceId: Uuid, extensions: z.array(z.object({ id: ExtensionCloudId, extensionId: z.string() })), told: z.boolean(),
});
export type LibraryReaders = z.infer<typeof LibraryReaders>;
/** Everyone in a workspace but the caller, and whoever is invited to it (`id` as in `Exposure`; `name` is empty where only
    owners see it): they read its whole Library. */
export const LibraryPeople = z.object({ workspaceId: Uuid, name: z.string(), people: Exposure.shape.guests });
export type LibraryPeople = z.infer<typeof LibraryPeople>;
/** "Keep Together", for this account only: an extension where it is at home (`workspaceId`, `id`) and its copy in another
    workspace (`other`). */
export const LibraryLink = z.object({ workspaceId: Uuid, id: ExtensionCloudId, extensionId: z.string(), other: z.object({ workspaceId: Uuid, name: z.string(), id: ExtensionCloudId }), madeAt: IsoDate });
export type LibraryLink = z.infer<typeof LibraryLink>;

export const LibraryState = z.object({
  workspaceId: Uuid,
  /** The caller didn't turn sync off here. It goes on while the plan includes it. */
  on: z.boolean(), included: z.boolean(),
  /** The caller's approved Macs, the same in every workspace. */
  macs: z.array(z.object({ id: Uuid, name: z.string(), fingerprint: z.string() })),
  extensions: z.array(LibraryLine), blocked: z.array(BlockedVersion), cleared: z.array(ClearedVersion),
  /** The Store extensions the caller has installed: theirs alone, and one list whichever workspace it is asked in. */
  store: z.object({ revision: z.number().int().nonnegative(), items: z.array(StoreItem), at: IsoDate.nullable(), mac: Mover }),
  /** Who reads all of it, and the projects whose guests read something in it. */
  people: LibraryPeople.shape.people, readers: z.array(LibraryReaders),
  /** The caller's, those with either copy here. */
  links: z.array(LibraryLink),
});
export type LibraryState = z.infer<typeof LibraryState>;

/** Who a yes had in mind, as its subject lists them: "<project id> <guest id>" for each of `LibraryReaders`, and
    "<workspace id> <person id>" for each of `LibraryPeople`. */
const Shown = z.array(z.string().max(200)).max(2000);
const In = z.object({ workspaceId: Uuid });
const Own = In.extend({ id: ExtensionCloudId });
const Other = z.object({ otherWorkspaceId: Uuid, otherId: ExtensionCloudId });

export const Library = {
  /** GET /v2/workspaces/:workspaceId/library. The routine check too. */
  Get: { Req: Req(In), Res: LibraryState },
  /** GET …/library/extensions/:id/history?before=<commit>, newest first, 200 at a time. */
  History: { Req: Req(Own, z.object({ before: Sha1.optional() })), Res: z.object({ commits: z.array(z.object({ commit: Sha1, tree: Sha1, by: Stamp, mac: Mover })), next: Sha1.nullable() }) },
  /** POST …/library/start: on again, on all the caller's Macs. `readers`: `people` and `readers` of `LibraryState`; `changed`
      409 when they are others by now. With `sync_library`, as Stop is with `stop_library_sync`, once a Mac of theirs is
      approved: before that nothing they moved reaches another by itself. */
  Start: { Req: Req(In, Empty, z.object({ readers: Shown.default([]) })), Res: LibraryState },
  /** POST …/library/stop: off, on all the caller's Macs. What was synced stays. */
  Stop: { Req: Req(In), Res: LibraryState },
  /**
   * POST …/library/push. Lines and the Store list together, or nothing. Each line moves as in a project's push, only
   * from what this Mac last saw and only forward. `removed`: taken out of the Library, from the version this Mac last saw;
   * a later move puts it back. `store` replaces the list if it is still at `from`, and only from an approved Mac.
   *
   * An approved Mac stands for the versions its request names: one the caller moved with the sign-in alone, `from` and `to`
   * both its commit, has that Mac from then on, so their other Macs take it.
   *
   * `library_moved` 409 carries the state as it is. `new_readers` 409 names projects whose guests this would reach that the
   * person was never told of: show them, then push again with their ids in `told`. `needs_yes` as in a project's push, and
   * `share_extension` too: an extension that is new to a workspace with others in it, or invited to it, needs a person's yes.
   */
  Push: {
    Req: Req(In, Empty, z.object({
      extensions: z.array(LineMove).max(SYNC_LIMITS.lines).default([]),
      removed: z.array(z.object({ id: ExtensionCloudId, from: Sha1 })).max(SYNC_LIMITS.lines).default([]),
      store: z.object({ from: z.number().int().nonnegative(), items: z.array(StoreItem).max(1000) }).optional(),
      told: z.array(Uuid).max(500).default([]), withhold: z.boolean().default(false),
    })),
    Res: LibraryState,
  },
  /** GET …/library/links/:id/readers?otherWorkspaceId=…&otherId=…: whom a link would reach, on both sides. */
  LinkReaders: { Req: Req(Own, Other), Res: z.object({ people: z.array(LibraryPeople), readers: z.array(LibraryReaders) }) },
  /** PUT …/library/links/:id, with `keep_together`. The caller is in both workspaces. The copy at home may be on their Macs
      alone (sync off, or no plan); `bad_extension` when `id` is one of another workspace's, or of another extension, or not the
      id the Library here has it under. The server only remembers it: a change goes to each side by a push of its own.
      `changed` 409: they are others by now. `linked` 409: either copy, or another of that extension, is kept together already. */
  Link: { Req: Req(Own, Empty, Other.extend({ readers: Shown.default([]) })), Res: LibraryState },
  /** DELETE …/library/links/:id, with `keep_separate`. Leaving either workspace ends its links too. */
  Unlink: { Req: Req(Own), Res: NoContent },
} as const;

/** The Library's own refusals that carry more than a code. Its pushes also answer with `SyncError`. */
export const LibraryError = z.discriminatedUnion('code', [
  z.object({ code: z.literal('library_moved'), library: LibraryState }),
  z.object({ code: z.literal('new_readers'), readers: z.array(LibraryReaders) }),
]);
export type LibraryError = z.infer<typeof LibraryError>;
