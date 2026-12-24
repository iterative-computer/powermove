import { z } from 'zod';
import { IsoDate, Sha1, Uuid } from './common';
import { Empty, NoContent, Req } from './req';
import { BlockedVersion, ClearedVersion, ExtensionCloudId, Exposure, LineMove, SYNC_LIMITS } from './sync';

/* Your Library on all your Macs, under `/v2/library`: the lines of the caller's own workspace, which its projects draw
   from too, and the list of Store extensions installed. It is always the caller's own; no request names a workspace.

   What is on a line runs on every one of the person's Macs, so while sync is on a line of theirs moves only from a Mac
   that joined: by Push here, and by a project's Push and Restart as well. A Mac joins with a key of its own, which signs
   without asking so that sync can go on by itself, and a yes from its person key (person.ts), whose rules for a new Mac,
   a lost one and a removed one are therefore the rules here: a key that joined with it ends with it.

   Each such request carries `X-Powermove-Mac: <mac id>.<time>.<signature>`, the time in milliseconds and within five
   minutes of the server's, the signature as in person.ts over the UTF-8 bytes of
   "powermove-mac\n1\n<mac id>\n<user id>\n<time>\n<METHOD>\n<path>\n<SHA-256 of the body, hex>".
   Without a good one: `mac_required` 403.

   Objects go up and down as a project's do. These are the same requests as in `Sync`, with `/v2/library` in place of the
   project: /missing (objects), /objects, /uploads and its parts (kind `object`), /objects/list, /objects/fetch.

   Without a plan that syncs a Library, joining and pushing are `plan_required` 402. Reading, stopping and links go on, and
   everything stays. */
export const LIBRARY_MAC_HEADER = 'X-Powermove-Mac';

/** The Mac that moved something, by the key it signed with. Null: moved while sync was off, by a project's push. `asks`:
    that Mac was let in by email with no approved one left, so another Mac asks its person before taking this. */
const Mover = z.object({ id: Uuid, name: z.string(), asks: z.boolean() }).nullable();
export const LibraryLine = z.object({
  id: ExtensionCloudId, extensionId: z.string(), commit: Sha1, tree: Sha1, at: IsoDate, mac: Mover,
  /** Taken out of the Library. The line stays for the projects that use it. */
  removed: z.boolean(),
});
export type LibraryLine = z.infer<typeof LibraryLine>;
const StoreItem = z.object({ repoId: Uuid, release: Uuid, /** Changed on a Mac; the changes stay there. */ edited: z.boolean().default(false) });

/** Guests who read an extension: a change to it reaches them. `told`: this was named to the person since sync began. */
export const LibraryReaders = Exposure.pick({ projectId: true, name: true, guests: true }).extend({
  workspaceId: Uuid, extensions: z.array(z.object({ id: ExtensionCloudId, extensionId: z.string() })), told: z.boolean(),
});
export type LibraryReaders = z.infer<typeof LibraryReaders>;
/** "Keep Together": the person's own copy of an extension (`id`) and one team's (`team.id`), for this account only. */
export const LibraryLink = z.object({ id: ExtensionCloudId, extensionId: z.string(), team: z.object({ workspaceId: Uuid, name: z.string(), id: ExtensionCloudId }), madeAt: IsoDate });
export type LibraryLink = z.infer<typeof LibraryLink>;

export const LibraryState = z.object({
  workspaceId: Uuid,
  /** Sync was turned on and not stopped. */
  on: z.boolean(), /** The plan includes it. */ included: z.boolean(),
  macs: z.array(z.object({ id: Uuid, name: z.string(), fingerprint: z.string(), joinedAt: IsoDate })),
  extensions: z.array(LibraryLine), blocked: z.array(BlockedVersion), cleared: z.array(ClearedVersion),
  store: z.object({ revision: z.number().int().nonnegative(), items: z.array(StoreItem), at: IsoDate.nullable(), mac: Mover }),
  /** Projects of the person's own workspace whose guests read something in the Library. */
  readers: z.array(LibraryReaders),
  links: z.array(LibraryLink),
});
export type LibraryState = z.infer<typeof LibraryState>;

/** Who a yes had in mind, as its subject lists them: "<project id> <guest id>" for each of `LibraryReaders`. */
const Shown = z.array(z.string().max(200)).max(500);
const Own = z.object({ id: ExtensionCloudId });
const Team = z.object({ workspaceId: Uuid, teamId: ExtensionCloudId });

export const Library = {
  /** GET /v2/library. The routine check too. */
  Get: { Req: Req(), Res: LibraryState },
  /** GET /v2/library/extensions/:id/history?before=<commit>, newest first, 200 at a time. */
  History: { Req: Req(Own, z.object({ before: Sha1.optional() })), Res: z.object({ commits: z.array(z.object({ commit: Sha1, tree: Sha1, at: IsoDate, mac: Mover })), next: Sha1.nullable() }) },
  /** POST /v2/library/macs, with `sync_library` from this Mac's person key. The first one turns sync on. `publicKey`: P-256,
      as in `PersonKeys.Add`. `readers`: as in `LibraryState`; `changed` 409 when they are others by now. */
  Join: { Req: Req(Empty, Empty, z.object({ publicKey: z.string().regex(/^[A-Za-z0-9_-]{87}$/), readers: Shown.default([]) })), Res: z.object({ macId: Uuid, library: LibraryState }) },
  /** POST /v2/library/stop, with `stop_library_sync`: every Mac leaves. What was synced stays. */
  Stop: { Req: Req(), Res: LibraryState },
  /**
   * POST /v2/library/push. Lines and the Store list together, or nothing. Each line moves as in a project's push, only
   * from what this Mac last saw and only forward. `removed`: taken out of the Library, from the version this Mac last saw;
   * a later move puts it back. `store` replaces the list if it is still at `from`.
   *
   * `library_moved` 409 carries the state as it is. `new_readers` 409 names projects whose guests this would reach that the
   * person was never told of: show them, then push again with their ids in `told`. `needs_yes` as in a project's push.
   */
  Push: {
    Req: Req(Empty, Empty, z.object({
      extensions: z.array(LineMove).max(SYNC_LIMITS.lines).default([]),
      removed: z.array(z.object({ id: ExtensionCloudId, from: Sha1 })).max(SYNC_LIMITS.lines).default([]),
      store: z.object({ from: z.number().int().nonnegative(), items: z.array(StoreItem).max(1000) }).optional(),
      told: z.array(Uuid).max(500).default([]), withhold: z.boolean().default(false),
    })),
    Res: LibraryState,
  },
  /** GET /v2/library/links/:id/readers?workspaceId=…&teamId=…: whose guests a link would reach, on both sides. */
  LinkReaders: { Req: Req(Own, Team), Res: z.object({ readers: z.array(LibraryReaders) }) },
  /** PUT /v2/library/links/:id, with `keep_together`. The team is one the caller is in, and never their own workspace. The
      person's copy may be on their Macs alone (sync off, or no plan); `bad_extension` when `id` is one of a team's, or of
      another extension, or not the id their Library has it under. The server only remembers it: a change goes to each side by a push of its own.
      `changed` 409: `readers` are others by now. `linked` 409: either copy, or another of that extension, is kept together already. */
  Link: { Req: Req(Own, Empty, Team.extend({ readers: Shown.default([]) })), Res: LibraryState },
  /** DELETE /v2/library/links/:id, with `keep_separate`. Leaving the team ends its links too. */
  Unlink: { Req: Req(Own), Res: NoContent },
} as const;

/** The Library's own refusals that carry more than a code. Its pushes also answer with `SyncError`. */
export const LibraryError = z.discriminatedUnion('code', [
  z.object({ code: z.literal('library_moved'), library: LibraryState }),
  z.object({ code: z.literal('new_readers'), readers: z.array(LibraryReaders) }),
]);
export type LibraryError = z.infer<typeof LibraryError>;
