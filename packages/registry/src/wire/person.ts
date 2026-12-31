import { z } from 'zod';
import { IsoDate, Uuid } from './common';
import { Empty, NoContent, Req } from './req';

/* What only a person may do. An agent can hold the account's sign-in, so these also need a signature from a key made in
   a Mac's Secure Enclave, which signs only after Touch ID or the Mac's password:

   1. POST /v2/person/challenges with the action and its subject. The answer's `message` is
      "powermove-person\n1\n<id>\n<user id>\n<action>\n<subject as JSON, keys and lists sorted>".
   2. The app checks that the message says what it showed, and signs its UTF-8 bytes: ECDSA P-256 with SHA-256, the
      signature as r and s, 64 bytes (CryptoKit's `rawRepresentation`), not DER.
   3. The request itself, within five minutes, with `X-Powermove-Person: <key id>.<challenge id>.<signature, base64url>`.

   A challenge works once, for the action and subject it names. Without a good signature the answer is `person_required`,
   its `reason` one of: missing, unknown_key (none of the account's approved Macs), challenge (used, expired, or for
   something else), signature. */
export const PERSON_HEADER = 'X-Powermove-Person';
/** Each action, with the subject its route checks. Lists are of account ids. */
export const PersonAction = z.enum([
  /** { workspaceId, to, role, extensions } or { projectId, to, extensions }: the ids of those the person will read */
  'invite',
  /** { inviteId } */
  'accept_invite',
  /** { workspaceId, userId } */
  'make_owner',
  /** { keyId, fingerprint }: that Mac's two keys, so what it changes in the person's extensions reaches their other Macs from
      then on too, in each workspace whose Library they sync (library.ts). */
  'approve_mac',
  /** { keyId, fingerprint }: also refuses one that is asking or waiting. Signs that Mac out, unless it is the one that asks. */
  'remove_mac',
  /** { projectId, id, tree, guests }: `guests` the ids of `Exposure`, here and below. */
  'accept_guest_change',
  /** { projectId, guests, extensions }: each extension as "<id> <tree>" */
  'widen_guest_reading',
  /** { workspaceId, id, tree } */
  'unblock_extension',
  /** { workspaceId, extensions }: each extension new to the others in a workspace as "<id> <its line's newest commit>", or "<id> <tree>" for
      one only held in a project; the `extensions` of the push's `person_required` */
  'share_extension',
  /** { workspaceId, bytes, cents }: storing up to so much past the plan, for up to so much a month before tax */
  'raise_storage_limit',
  /** { workspaceId, plan, cents }: moving up to a plan now, for exactly this much, tax included */
  'change_plan',
  /** { projectId, from, to, extensions, branches }: the project's newest commit and its new first one, each extension as
      "<id> <its line's newest commit> <its new first commit>", each branch as "<id> <its newest commit>"; without
      `branches` when there are none */
  'start_history_again',
  /** { projectId, renderId, commit, drive }: `drive` is the SHA-256, in hex, of the accepted files' hashes, sorted and
      joined by newlines */
  'accept_render_request',
  /** { workspaceId, renderId, maximum, offCloud }: a render in Powermove Cloud, for at most so many credits, with these files that are
      normally kept off the cloud, hashed as `drive` is above */
  'start_cloud_render',
  /** { workspaceId }: its people may let originals go up for one render, in a workspace that takes only proxies */
  'allow_cloud_originals',
  /** { workspaceId, readers }: on again, and who a change reaches (`Library.Start`) */
  'sync_library',
  /** { workspaceId } */
  'stop_library_sync',
  /** { workspaceId, id, otherWorkspaceId, otherId, readers }: the copy at home and the other */
  'keep_together',
  /** { workspaceId, id, otherWorkspaceId, otherId } */
  'keep_separate',
]);
export type PersonAction = z.infer<typeof PersonAction>;
export const PersonSubject = z.record(z.string().regex(/^[a-zA-Z]{1,40}$/), z.union([z.string().max(400), z.array(z.string().max(200)).max(2000)]));
export type PersonSubject = z.infer<typeof PersonSubject>;

/** One of the account's Macs. `asking` waits for an approved Mac or an emailed code, `waiting` (a recovery) for
    `usableAt`; only `approved` signs. `fingerprint` is 12 letters and digits, shown on both Macs to compare: of the bytes of
    `publicKey` and then those of `syncKey`. */
export const PersonKey = z.object({
  id: Uuid, name: z.string(), fingerprint: z.string().regex(/^[0-9a-f]{12}$/), state: z.enum(['asking', 'waiting', 'approved']),
  createdAt: IsoDate, usableAt: IsoDate.nullable(), lastUsedAt: IsoDate.nullable(),
  /** Let in by email because no approved Mac was left to do it. */
  recovered: z.boolean(),
});
export type PersonKey = z.infer<typeof PersonKey>;
const KeyId = z.object({ keyId: Uuid });
const PublicKey = z.string().regex(/^[A-Za-z0-9_-]{87}$/);

export const PersonKeys = {
  /** GET /v2/person/keys. `codeApproves`: an emailed code approves a Mac at once while the account has never had an
      approved one, and only starts a wait after that. */
  List: { Req: Req(), Res: z.object({ items: z.array(PersonKey), codeApproves: z.enum(['now', 'after_wait']) }) },
  /** POST /v2/person/keys. Both keys: base64url of the uncompressed point, 65 bytes. `syncKey` signs without asking anybody,
      for what this Mac moves in a workspace's Library (library.ts), and counts while `publicKey` does. The same two again
      answer with the one that is there. */
  Add: { Req: Req(Empty, Empty, z.object({ name: z.string().trim().min(1).max(80), publicKey: PublicKey, syncKey: PublicKey })), Res: PersonKey },
  /** POST /v2/person/keys/:keyId/code: emails a code to the account's address, for this key only. */
  SendCode: { Req: Req(KeyId), Res: NoContent },
  /** POST /v2/person/keys/:keyId/confirm. A wrong or old code: `bad_code` 400. */
  Confirm: { Req: Req(KeyId, Empty, z.object({ code: z.string().regex(/^\d{6}$/) })), Res: PersonKey },
  /** POST /v2/person/keys/:keyId/approve, signed by an approved Mac. */
  Approve: { Req: Req(KeyId), Res: PersonKey },
  /** DELETE /v2/person/keys/:keyId, signed by an approved Mac: removes it, or refuses one that is asking or waiting, and
      ends the sign-in it is on, unless this request is on it: a Mac can remove itself, and stays signed in. Signing out removes no key. */
  Remove: { Req: Req(KeyId), Res: NoContent },
  /** POST /v2/person/challenges */
  Challenge: { Req: Req(Empty, Empty, z.object({ action: PersonAction, subject: PersonSubject })), Res: z.object({ id: z.string(), message: z.string(), expiresAt: IsoDate }) },
} as const;
