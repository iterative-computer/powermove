import { z } from 'zod';
import { Someone } from './avatar';
import { IsoDate, Sha1, Sha256, typedName, Uuid } from './common';

/* Push and pull of a shared project, under `/v2/projects/:projectId`. Everything here is signed in (Bearer), and every
   request asks again whether the caller may open the project: a person who was removed gets `not_found`.

   A first push:   Missing -> Objects / Media / Uploads -> Push
   A later one:    the same, with only what Missing named
   A pull:         Refs -> ObjectList -> ObjectFrames, and Downloads for the media the project needs here

   Naming a hash never gives access to it. An object or a file is `missing` until the caller may read it: a member what
   the workspace holds, a guest what the project gives guests. What was only named must be sent.

   A project's versions are on Main and on the branches people make. Every path under a project means Main, as it did
   before there were branches; a branch's are under `/branches/:branchId`, so a server that knows none refuses them
   instead of taking them for Main's. Objects and media belong to the project, whatever branch brought them. A branch's
   extensions are its workspace's, as Main's are: a push there moves their lines for everyone.

   The server reads what a commit needs from the objects themselves (trees, `extensions.lock`, `fonts.lock`, assets,
   comments, media versions), so a push names refs and nothing else. */

/** An extension's id in a library (`ext_<uuid>`). Store extensions (`store:<repoId>`) never go through here. */
export const ExtensionCloudId = z.string().regex(/^ext_[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/);

export const SYNC_LIMITS = {
  /** Hashes one Missing, ObjectFrames or Downloads request may name. */
  missing: 5000,
  frames: 500,
  downloads: 500,
  /** One Objects request: parts, bytes as sent, bytes once inflated, and one object's size. Larger objects go through Uploads. */
  objects: 500,
  requestBytes: 24 * 1024 * 1024,
  inflatedBytes: 64 * 1024 * 1024,
  objectBytes: 1024 * 1024,
  /** The largest git object, sent through Uploads (what a Mac's extension history keeps). */
  largeObjectBytes: 32 * 1024 * 1024,
  /** One file in a Media request. Larger ones go through Uploads. */
  mediaBytes: 8 * 1024 * 1024,
  /** Commits one push may add, over the project and every line. */
  commits: 5000,
  /** Extension lines one push may move. */
  lines: 200,
} as const;

/** Who and when every line commit says. A guest is sent line commits, so they name nobody: who made a version and when
    come from the server's record (`Stamp`), which tells each caller only what they may know. */
export const LINE_IDENTITY = { name: 'Powermove', email: 'library@users.trypowermove.com', time: 0, tz: '+0000' } as const;

const Role = z.enum(['owner', 'member', 'guest']);
const Empty = z.object({});
const Project = z.object({ projectId: Uuid });
const OnBranch = Project.extend({ branchId: Uuid });
const Upload = Project.extend({ uploadId: Uuid });
const Workspace = z.object({ workspaceId: Uuid });
const Size = z.number().int().nonnegative();
function Req<P extends z.ZodType, B extends z.ZodType = typeof Empty, Q extends z.ZodType = typeof Empty>(params: P, body?: B, query?: Q) {
  return z.object({ params, query: (query ?? Empty) as Q, body: (body ?? Empty) as B });
}

/** Who moved a ref, from the server's record: never a Git author or a word in a lock. `user` is null for someone the
    caller isn't to know ("a member"), and then `at` is null too. */
export const Stamp = z.object({ user: Someone.nullable(), as: Role, at: IsoDate.nullable() });
export type Stamp = z.infer<typeof Stamp>;

/** An extension version this project holds in place of its library's. `guests`: everyone whose change is in it that no
    member accepted, most often nobody. With any it runs in the sandbox, on every Mac but that of a guest who is the only
    one named: `user` null is someone else. */
export const HeldExtension = z.object({ id: ExtensionCloudId, extensionId: z.string(), tree: Sha1, base: Sha1.nullable(), by: Stamp, guests: z.array(Stamp) });
export type HeldExtension = z.infer<typeof HeldExtension>;

/** The newest version of an extension the project uses, as far as the caller may read it. `waiting`: a newer one exists
    that needs a member's yes before this project's guests can read it. */
export const ExtensionLine = z.object({ id: ExtensionCloudId, extensionId: z.string(), commit: Sha1, tree: Sha1, by: Stamp, waiting: z.boolean() });
export type ExtensionLine = z.infer<typeof ExtensionLine>;

/** A version that is never loaded, wherever its tree is named from: an owner blocked it, or it was made from one they
    blocked (`derived`), by an edit, a merge or a new version. That ends at a version the workspace had before without it,
    so an older one can be put back, and at one an owner cleared since (`Storage.Block`).

    Every version the cloud knows is judged here, so a Mac needs one more step only for files the cloud never had: they are
    blocked if the last version before them that the cloud has is, unless they, or one saved on this Mac since, are in
    `cleared`. */
export const BlockedVersion = z.object({ id: ExtensionCloudId, tree: Sha1, derived: z.boolean() });
/** A version an owner let go of, though one before it is or was blocked. */
export const ClearedVersion = BlockedVersion.omit({ derived: true });

/** What a project's guests would be able to read for the first time. `guests` are all who would: people invited and not in
    it yet too (`invited`), whose `id` is `invite:<their invite's id>`. An extension is named once for its newest version
    and once more for the version held here, where that is another. `open`: those guests may read already, and whoever is
    invited next will. */
export const Exposure = z.object({
  projectId: Uuid, name: z.string(),
  guests: z.array(Someone.extend({ invited: z.boolean() })),
  extensions: z.array(z.object({ id: ExtensionCloudId, extensionId: z.string(), tree: Sha1 })),
  open: z.array(z.object({ id: ExtensionCloudId, extensionId: z.string() })),
});
export type Exposure = z.infer<typeof Exposure>;

/** The newest version of Main or of a branch. For a guest, the newest one there they may read; `waiting` as in
    `ExtensionLine`. */
const ProjectRef = z.object({ commit: Sha1, by: Stamp, waiting: z.boolean() });

/** What a person calls a branch or a version. */
export const Label = typedName(64);
/** A branch beside Main. `id` is made by the Mac that makes the branch; `name` can change, and is one of its own in the
    project whatever its case and however it is written, never "Main". `by`: who moved it last, or made it. */
export const Branch = ProjectRef.extend({ id: Uuid, name: z.string(), madeBy: Stamp });
export type Branch = z.infer<typeof Branch>;
/** One that was removed. It can be put back until `goneAt`; the versions no other branch has are deleted then. */
export const RemovedBranch = z.object({ id: Uuid, name: z.string(), commit: Sha1, removedBy: Stamp, goneAt: IsoDate });

/** Where Main is, or the branch asked about. */
const RefState = z.object({
  as: Role,
  /** The workspace it is in: another than before, once it was moved. */
  workspaceId: Uuid.optional(),
  /** The workspace takes proxies in place of originals (`Push`). */
  proxiesOnly: z.boolean(),
  /** Null until the first push. */
  project: ProjectRef.nullable(),
  /** The same of Main and of every branch, whichever was asked about. A guest is told of those they may read something of.
      Without `branches`, the server has none to offer. */
  main: ProjectRef.nullable().optional(),
  branches: z.array(Branch).optional(),
  /** Versions somebody gave a name (`Name`), of those the caller may read, newest name first. A guest is told of none that
      only a removed branch has, unless they made that. */
  names: z.array(z.object({ commit: Sha1, name: z.string(), by: Stamp })).optional(),
  extensions: z.array(ExtensionLine),
  held: z.array(HeldExtension),
  blocked: z.array(BlockedVersion),
  cleared: z.array(ClearedVersion),
});

/** `render`: a finished video (renders.ts). `other`: fonts, comments' files, and what gets no proxy, like stills. */
export const MediaKind = z.enum(['original', 'proxy', 'render', 'other']);
export type MediaKind = z.infer<typeof MediaKind>;

/** Moves one extension's line in the project's library. `from` is what this Mac last saw: null starts the line. */
export const LineMove = z.object({ id: ExtensionCloudId, extensionId: z.string().regex(/^[a-z0-9][a-z0-9-]{0,63}$/), from: Sha1.nullable(), to: Sha1 });

const History = z.object({
  /** `made`: somebody changed something: false for a pull's own version, and for one that only notes which extensions and fonts are used. */
  commits: z.array(z.object({ commit: Sha1, made: z.boolean(), by: Stamp })), next: Sha1.nullable(),
});
const PushBody = z.object({
  from: Sha1.nullable(), to: Sha1,
  extensions: z.array(LineMove).max(SYNC_LIMITS.lines).default([]),
  driveMedia: z.array(z.object({ sha256: Sha256, size: Size, noProxy: z.boolean().optional() })).max(SYNC_LIMITS.missing).default([]),
  giveMedia: z.array(Sha256).max(SYNC_LIMITS.missing).default([]),
  withhold: z.boolean().default(false),
});

export const Sync = {
  /** GET /refs. The routine check, on focus and on a slow timer. */
  Refs: { Req: Req(Project), Res: RefState },
  /** GET /history?before=<commit>. The project's versions, newest first, 200 at a time, with who pushed each. */
  History: { Req: Req(Project, Empty, z.object({ before: Sha1.optional() })), Res: History },
  /** GET /branches/:branchId/refs and /branches/:branchId/history. The same for a branch: its history goes on into Main's
      where it left it, and Main's holds a branch's versions once they are merged. */
  BranchRefs: { Req: Req(OnBranch), Res: RefState },
  BranchHistory: { Req: Req(OnBranch, Empty, z.object({ before: Sha1.optional() })), Res: History },
  /** POST /branches. Makes a branch at `from`, a version the project has and the caller may read. Made again with the same
      id it is the same branch. What it has that nobody was sent comes with a push. */
  MakeBranch: { Req: Req(Project, z.object({ id: Uuid, name: Label, from: Sha1 })), Res: RefState },
  /** PATCH /branches/:branchId. A guest's own only, as with removing. */
  RenameBranch: { Req: Req(OnBranch, z.object({ name: Label })), Res: RefState },
  /** DELETE /branches/:branchId?commit=<newest>. `moved` if that isn't its newest: someone's work would go unseen. 204. */
  RemoveBranch: { Req: Req(OnBranch, Empty, z.object({ commit: Sha1 })), Res: z.void() },
  /** GET /branches/removed, and POST /branches/:branchId/restore, with another name if its own was taken meanwhile. */
  RemovedBranches: { Req: Req(Project), Res: z.object({ branches: z.array(RemovedBranch) }) },
  RestoreBranch: { Req: Req(OnBranch, z.object({ name: Label.optional() })), Res: RefState },
  /** PUT /versions/:commit/name. Names a version for everyone in the project; null takes the name away. 204. */
  Name: { Req: Req(Project.extend({ commit: Sha1 }), z.object({ name: Label.nullable() })), Res: z.void() },
  /** PUT /versions/:commit/has. "This Mac has this version now", of Main or of a branch: after taking one in, and only
      when it changed. A push says it by itself. 204. */
  Has: { Req: Req(Project.extend({ commit: Sha1 }), z.object({ branch: Uuid.nullable() })), Res: z.void() },
  /** GET /people/versions. Which version each person last took in or pushed, and since when: the people the project's
      `/people` shows the caller, themselves included. `has` null: none yet, or an app from before this. `commit` null:
      one the caller may not read, or that is gone. `branch` null: Main; it may be one that was removed since. Both are null
      for a guest when it is of a branch they aren't told of, or only a removed one had it. */
  WhoHas: { Req: Req(Project), Res: z.object({ people: z.array(z.object({ user: Someone, as: Role, has: z.object({ commit: Sha1.nullable(), branch: Uuid.nullable(), at: IsoDate }).nullable() })) }) },
  /** GET /extensions/:id/history?before=<commit>. The same for an extension's line; a guest gets the versions this project gave them. */
  ExtensionHistory: { Req: Req(Project.extend({ id: ExtensionCloudId }), Empty, z.object({ before: Sha1.optional() })), Res: z.object({ commits: z.array(z.object({ commit: Sha1, tree: Sha1, by: Stamp })), next: Sha1.nullable() }) },

  /** POST /missing. What must be sent of what is named. What isn't missing is kept for a day, long enough to push. */
  Missing: {
    Req: Req(Project, z.object({ objects: z.array(Sha1).max(SYNC_LIMITS.missing).default([]), media: z.array(Sha256).max(SYNC_LIMITS.missing).default([]) })),
    Res: z.object({ objects: z.array(Sha1), media: z.array(Sha256) }),
  },
  /**
   * POST /objects. Git objects, `multipart/form-data`: each part named by its SHA-1, `application/x-git-loose-object`,
   * its bytes the loose object (zlib of "type size\0body"), as the Store's `/v1/objects` takes them. In any order.
   * `bad_tree`: a tree holding a name a Mac can't write safely (`..`, `.git`, a link, two names that differ by case).
   * `try_again`: the object is being cleaned up; send it again in a moment.
   */
  Objects: { Req: Req(Project, z.instanceof(FormData)), Res: z.object({ stored: z.array(Sha1), rejected: z.array(z.object({ sha: Sha1, code: z.enum(['hash_mismatch', 'bad_object', 'bad_tree', 'too_large', 'object_conflict', 'try_again']) })) }) },
  /** POST /media. Small files whole (footage, fonts, comment files), `multipart/form-data`: each part named by its SHA-256. */
  Media: { Req: Req(Project, z.instanceof(FormData)), Res: z.object({ stored: z.array(Sha256), rejected: z.array(z.object({ sha256: Sha256, code: z.enum(['hash_mismatch', 'too_large', 'try_again']) })) }) },
  /**
   * POST /uploads. Starts a large file, or finds the caller's own unfinished upload of it: after an interruption, start
   * again and send only the parts not in `parts`. `object`: `sha` is a SHA-1 and the bytes are the loose object.
   */
  UploadStart: {
    Req: Req(Project, z.discriminatedUnion('kind', [
      z.object({ kind: z.literal('media'), sha: Sha256, size: z.number().int().positive() }),
      z.object({ kind: z.literal('object'), sha: Sha1, size: z.number().int().positive() }),
    ])),
    Res: z.discriminatedUnion('state', [
      z.object({ state: z.literal('open'), id: Uuid, partBytes: z.number().int().positive(), partCount: z.number().int().positive(), parts: z.array(z.number().int().positive()), expiresAt: IsoDate }),
      z.object({ state: z.literal('checking'), id: Uuid, checked: Size, size: Size }),
      z.object({ state: z.literal('stored') }),
    ]),
  },
  /** PUT /uploads/:uploadId/parts/:part. Raw bytes with a Content-Length: `partBytes` of them, the last part the rest.
      Parts count from 1, in any order, several at once. Sending one again replaces it. 204. */
  UploadPart: { Req: Req(Upload.extend({ part: z.coerce.number().int().min(1).max(10_000) })), Res: z.void() },
  /** POST /uploads/:uploadId/finish. The server hashes the file before anything may name it, a stretch at a time: on
      `checking`, ask again at once until `stored`. */
  UploadFinish: { Req: Req(Upload), Res: z.discriminatedUnion('state', [z.object({ state: z.literal('checking'), checked: Size, size: Size }), z.object({ state: z.literal('stored') })]) },
  /** DELETE /uploads/:uploadId. 204. */
  UploadAbort: { Req: Req(Upload), Res: z.void() },

  /**
   * POST /push. Moves the project and every line it touches together, or nothing. Each ref moves only from what this
   * Mac last saw and only forward: every commit's parents are already there or in this push. The first push is one
   * commit with no parent. The answer to a push that already landed is the same again.
   *
   * A guest moves no line, and every extension they changed is `held` in the lock of the commits they push.
   * `driveMedia`: files the commits name that stay on a drive. They are recorded as such and grant nothing, also when
   * the workspace has the file for another project.
   * `giveMedia`: files the project knows only as kept on a drive, which a member gives it from what the workspace has.
   * Nothing else turns one into a stored file but sending its bytes to this project. Works with no new commit too.
   * `withhold`: send now and let guests wait for what would be new to them (`needs_yes` lists it).
   *
   * A file's small proxy is a file of its own, sent like any other and named in the asset's record beside the original:
   * `"proxy": { "length", "sha256" }` next to `"media"`. Nothing finds one by the original's hash.
   * In a workspace that takes only proxies (`proxiesOnly`), `proxies_only` refuses a push that would give the project an
   * original, or that names one the project didn't know without a stored, smaller proxy. The original goes in `driveMedia`;
   * `noProxy` says the person was told this one gets none and stays where it is. What nothing smaller stands in for is sent
   * as it is, there too: an asset without a proxy whose `kind` isn't `video`, or one that names its own file as its proxy.
   *
   * An extension that is new to the workspace, on a line (`from` null) or held in the project, shows its source to everyone
   * in it: with others there, or invited, the push then needs `share_extension` for all of them. Without one it is checked
   * first and refused (`person_required`) only if it would go through, with the `extensions` to name in the subject, so ask
   * the person then and send it again. Each workspace's copy has an id of its own: `bad_extension` for one that is another's.
   * While the caller syncs the workspace's Library, moving its lines needs their Mac's signature (library.ts).
   */
  Push: {
    Req: Req(Project, PushBody),
    Res: RefState,
  },
  /** POST /branches/:branchId/push. The same onto a branch that was made (`MakeBranch`). Merging one into another is a push
      of the merge: its first parent is the newest version of where it goes, the second that of what was merged. `to` may be
      a version the project has already, for a branch that only catches up. */
  PushBranch: { Req: Req(OnBranch, PushBody), Res: RefState },

  /** POST /objects/list. Every object of `want` (project commits, line commits, or the tree of an extension version)
      and their history that the caller may read and `have` doesn't cover: commits, then trees, then blobs. An extension's
      tree is listed only when wanted by name: a project's commits don't bring it. */
  ObjectList: {
    Req: Req(Project, z.object({ want: z.array(Sha1).min(1).max(500), have: z.array(Sha1).max(500).default([]) })),
    Res: z.object({ objects: z.array(z.object({ sha: Sha1, size: Size })) }),
  },
  /** POST /objects/fetch. Those objects as `application/x-powermove-objects`, in the order asked: a 20-byte raw SHA-1, a
      u32 big-endian length, then that many bytes of the loose object. All of them, or `objects_missing`. */
  ObjectFrames: { Req: Req(Project, z.object({ objects: z.array(Sha1).min(1).max(SYNC_LIMITS.frames) })), Res: z.instanceof(Uint8Array) },
  /**
   * POST /downloads. Where to get each file, for a few minutes: `url` is a path on this server that takes Range and
   * needs no sign-in, and stops working the moment the person asking may no longer open the project. Every file named
   * is answered: `drive` was kept on someone's drive, `removed` was taken out of the cloud, `unknown` was never given to
   * this project, whatever else this Mac may hold under that hash. `kind` is what the project's versions call it: a file
   * that is one asset's proxy and another's original is an original.
   */
  /** POST /finish. An owner's: takes the project's footage out of the cloud, every file no other project stores. The edit and its
      history stay. The files are held for 30 days, and `Storage.Restore` puts them back until then. `render_waiting`: someone was
      asked to render it. */
  Finish: { Req: Req(Project), Res: z.object({ removed: z.array(Sha256), bytes: Size, freedAt: IsoDate }) },
  Downloads: {
    Req: Req(Project, z.object({ media: z.array(Sha256).min(1).max(SYNC_LIMITS.downloads) })),
    Res: z.object({ media: z.array(z.discriminatedUnion('state', [
      z.object({ sha256: Sha256, state: z.literal('stored'), kind: MediaKind, size: Size, url: z.string(), expiresAt: IsoDate }),
      z.object({ sha256: Sha256, state: z.literal('drive'), kind: MediaKind, size: Size, by: Stamp }),
      z.object({ sha256: Sha256, state: z.literal('removed'), kind: MediaKind, size: Size }),
      z.object({ sha256: Sha256, state: z.literal('unknown') }),
    ])) }),
  },

  /** GET /exposure. What this project's guests can't read yet: for the invite sheet, and for a member asked to say yes. */
  Exposure: { Req: Req(Project), Res: Exposure },
  /** POST /exposure. A member's signed yes: these versions, for these readers (`guests`, by the ids of `Exposure`), every
      listed version of an extension together. Refused (`changed`) if either is no longer what was shown. It covers the
      extensions' versions in the project's history, and later ones. */
  Expose: { Req: Req(Project, z.object({ guests: z.array(z.string()), extensions: z.array(z.object({ id: ExtensionCloudId, tree: Sha1 })).min(1).max(SYNC_LIMITS.lines) })), Res: RefState },
  /** POST /accept. A member's signed yes to a guest's change, for exactly this version: it leaves the sandbox and may go
      on the library's line. `guests` are the readers of `Exposure`. Refused (`changed`) if they are others by now, or this
      is no longer the version the project holds. */
  Accept: { Req: Req(Project, z.object({ id: ExtensionCloudId, tree: Sha1, guests: z.array(z.string()) })), Res: RefState },
  /** POST /restart. An owner's signed "start the history again": the project and each line named get a new first commit
      with no parent. Everything before can't be read from then on, videos rendered from it included, and is deleted
      after 30 days. Every branch ends with it: `branches` are those the owner was shown, each at the version it was at, and if
      that isn't exactly what is there by now it is refused (`changed`). */
  Restart: { Req: Req(Project, z.object({ from: Sha1, to: Sha1, extensions: z.array(LineMove.extend({ from: Sha1 })).max(SYNC_LIMITS.lines).default([]), branches: z.array(z.object({ id: Uuid, commit: Sha1 })).default([]) })), Res: RefState },
} as const;

/** What a workspace holds, under `/v2/workspaces/:workspaceId`. */
/** Storage past the plan, on Aero: paid ahead for 30 days by the cardholder's card, within the limit they set. Bytes, and cents
    before tax. */
export const ExtraStorage = z.object({
  limit: Size, /** What the limit costs a month when it is full. */ limitCents: Size, /** The most it can be set to now; more is for support. */ most: Size,
  stored: Size, storedCents: Size, balanceCents: Size, /** How long the balance lasts for what is stored now. */ paidUntil: IsoDate.nullable(),
  /** Null: not sold here. */ centsPerGb: z.number().nullable(), disputed: z.boolean(),
  /** One that didn't go through: the bank wants its person's confirmation, or the card was declined. `url`, the cardholder's
      only, is where to make it. */
  payment: z.object({ trouble: z.enum(['bank', 'card']), cents: Size, url: z.string().nullable() }).nullable(),
});
export type ExtraStorage = z.infer<typeof ExtraStorage>;
export const BillingStorage = {
  /** POST /v2/billing/storage, the cardholder's, on Aero. Raising it needs `raise_storage_limit`. `limit_too_high` says the
      `most`; also `plan_required`, `not_cardholder`, `payment_disputed`. */
  Limit: { Req: Req(Empty, z.object({ limitBytes: Size })), Res: ExtraStorage },
} as const;
export const Storage = {
  /** GET /storage. Every byte stored, once: old versions, unfinished uploads and what is held for deletion included. */
  Get: { Req: Req(Workspace), Res: z.object({ used: Size, limit: Size, held: Size, uploading: Size, /** An owner's to see. */ extra: ExtraStorage.nullable(),
    /** Footage isn't all paid for, and starts to leave the cloud then: `plan`, more than the plan holds; `extra`, what was paid
        for past it runs out. Until then all of it can be downloaded. `onlyReviews`: the plan has no review links, and nothing but
        their videos goes. */
    ending: z.object({ at: IsoDate, why: z.enum(['plan', 'extra']), onlyReviews: z.boolean() }).nullable() }) },
  /** GET /storage/old. An owner's list of files only old versions use, and finished videos, biggest first. */
  Old: { Req: Req(Workspace), Res: z.object({ media: z.array(z.object({ sha256: Sha256, size: Size, kind: MediaKind, projects: z.array(z.object({ id: Uuid, name: z.string() })) })) }) },
  /** POST /storage/remove. Takes such files out of the cloud: old versions show them missing at once. They are held for
      30 days, and count until then. `in_use` if a project's newest version uses one. */
  Remove: { Req: Req(Workspace, z.object({ media: z.array(Sha256).min(1).max(SYNC_LIMITS.missing) })), Res: z.object({ removed: z.array(Sha256), bytes: Size, freedAt: IsoDate }) },
  /** POST /storage/restore. Puts back what is still held. */
  Restore: { Req: Req(Workspace, z.object({ media: z.array(Sha256).min(1).max(SYNC_LIMITS.missing) })), Res: z.object({ restored: z.array(Sha256) }) },
  /** PUT and DELETE /blocked/:id/:tree. An owner blocks an extension version for the whole workspace, under whatever id
      it comes, or with a signature (`unblock_extension`) clears it. What is made from a cleared version may run too. One
      that was only made from a blocked version is cleared the same way, also before it is pushed. 204. */
  Block: { Req: Req(Workspace.extend({ id: ExtensionCloudId, tree: Sha1 })), Res: z.void() },
} as const;

/** The refusals above that carry more than a code, inside `{"error": {...}}`. Plain ones: `not_found`, `suspended`,
    `owners_only`, `bad_request`, `rate_limited`, `changed` (what a yes was for is no longer what is there), `waiting` (a
    guest's push while the project waits for a member's yes), `hash_mismatch` (a finished upload wasn't what it said). */
export const SyncError = z.discriminatedUnion('code', [
  /** 409. Someone else moved a ref: pull, then push. The refs as they are now, of the branch it was about. */
  z.object({ code: z.literal('moved'), refs: RefState }),
  /** 409. The project has a branch of that name, or of that id at another version. */
  z.object({ code: z.literal('branch_exists'), branch: z.object({ id: Uuid, name: z.string() }) }),
  /** 409. The branch was removed: put it back first (`RestoreBranch`). A branch nobody ever made is `not_found`. */
  z.object({ code: z.literal('branch_removed'), branch: RemovedBranch }),
  /** 409. Not a continuation of what is there: a commit whose parent the server doesn't have, or one from before the
      history was started again (`restarted`), which this Mac must take first. */
  z.object({ code: z.literal('not_forward'), reason: z.enum(['parents', 'restarted']), commits: z.array(Sha1) }),
  /** 422. Named by the push and not there for this caller: send them. At most 1,000 of each; there may be more. */
  z.object({ code: z.literal('objects_missing'), objects: z.array(Sha1), media: z.array(Sha256) }),
  /** 409. Guests would read new source, listed as this push would leave it. Push again with `withhold`; if the member
      said yes, `Expose` each project after. */
  z.object({ code: z.literal('needs_yes'), exposures: z.array(Exposure) }),
  /** 403. A guest's push that moves a line, or changes an extension without holding it. */
  z.object({ code: z.literal('guest_extension'), extensions: z.array(ExtensionCloudId) }),
  /** 409. A line or an unheld entry carries a guest's change nobody accepted (`Accept`). */
  z.object({ code: z.literal('guest_change'), extensions: z.array(z.object({ id: ExtensionCloudId, tree: Sha1 })) }),
  /** 409. The library already has another extension with this id, at `newest`: use it (`existing`) or merge into it. */
  z.object({ code: z.literal('extension_exists'), extensionId: z.string(), existing: ExtensionCloudId, newest: z.object({ commit: Sha1, tree: Sha1 }) }),
  /** 422. A lock names an extension the library has no line for, a line commit isn't one (`LINE_IDENTITY`), or it would
      start under an id another workspace made: whoever brings an extension from elsewhere, a guest too, gives it a new one. A
      line move to a blocked version is refused with this too. */
  z.object({ code: z.literal('bad_extension'), extensions: z.array(ExtensionCloudId) }),
  /** 402 (`plan_required`: the workspace's plan includes no storage; `payment_needed`: the card didn't pay for it past the
      plan, or a payment is disputed) or 413 (`storage_full`, `guest_storage_full`). */
  z.object({ code: z.enum(['plan_required', 'payment_needed', 'storage_full', 'guest_storage_full']), used: Size, limit: Size, needed: Size }),
  /** 409. Some parts of the upload haven't arrived. */
  z.object({ code: z.literal('parts_missing'), parts: z.array(z.number().int().positive()) }),
  z.object({ code: z.literal('in_use'), media: z.array(Sha256) }),
  /** 422. This workspace takes only proxies. `original`: this file would be stored; `no_proxy`: it has none here. At most
      1,000; there may be more. An upload refused for this names the one file. */
  z.object({ code: z.literal('proxies_only'), files: z.array(z.object({ sha256: Sha256, name: z.string(), why: z.enum(['original', 'no_proxy']) })) }),
  /** 409. A render can't be asked for (renders.ts). `unknown`: not a version this project or its library holds, or not one
      the caller may read; `blocked`: by an owner; `not_theirs`: the person asked can't read it. `version`: they can't read
      the project's version itself. */
  z.object({ code: z.literal('render_refused'), version: z.boolean(), extensions: z.array(z.object({ id: z.string(), why: z.enum(['unknown', 'blocked', 'not_theirs']) })) }),
]);
export type SyncError = z.infer<typeof SyncError>;
