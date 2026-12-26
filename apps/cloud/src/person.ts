/* Proof that a person, not only their sign-in, said yes (the wire side is registry/wire/person.ts).

   An agent with a shell can hold the account's session. It can't unlock a key in the Mac's Secure Enclave, so what only
   a person may do needs a signature from one. That moves the question to which keys to trust, because an agent can make
   a key of its own and send it here with the session. The server can't tell an Enclave key from any other, so a session
   alone never makes a key count:

   - The account's first key needs a code mailed to its verified address. It then counts at once: the mailbox is what
     proved the account in the first place, there is no Mac yet that could object, and a wait would keep every new
     person from answering the invite they came for.
   - Every later key is approved by a Mac that counts already, with a signature that names the new key.
   - With no such Mac left, the mailed code starts a wait instead. Every approved Mac and the mailbox hear of it, and any
     approved Mac can refuse it. "First" means the account never had a key that counted, so removing the keys, or
     pretending to have lost them, can't skip the wait.

   What this can't stop: someone who holds the sign-in and also reads the mailbox, on an account that never had a key.
   They could sign in as the person anyway. The mail says what the code does, and a notice stays in the app. */
import { and, eq, gt, isNull, lte, sql } from 'drizzle-orm';
import type { Context } from 'hono';
import { PERSON_HEADER, type PersonAction, type PersonKey, type PersonSubject } from '@powermove/registry/wire';
import { callerOf } from './access';
import { base64url } from './base64url';
import type { Db } from './db/client';
import { personChallenges, personKeys } from './db/schema';
import type { Env } from './env';
import { V2Error } from './v2-error';

export const CHALLENGE_MS = 5 * 60000;
export const RECOVERY_DAYS = 3;
export type KeyRow = typeof personKeys.$inferSelect;
/** The keys that may sign now. */
export const usable = and(isNull(personKeys.endedAt), lte(personKeys.usableAt, sql`now()`));

const bytes = (text: string) => Uint8Array.from(atob(text.replaceAll('-', '+').replaceAll('_', '/')), (char) => char.charCodeAt(0));
export const importKey = (publicKey: string) => crypto.subtle.importKey('raw', bytes(publicKey), { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify']);
/** Whether this key signed this message. */
export const signedBy = async (publicKey: string, signature: string, message: string) =>
  crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, await importKey(publicKey), bytes(signature), new TextEncoder().encode(message));
/** What a person compares on two Macs: of both its keys, so that letting one in is a yes to the two. */
export async function fingerprint({ publicKey, syncKey }: Pick<KeyRow, 'publicKey' | 'syncKey'>): Promise<string> {
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array([...bytes(publicKey), ...bytes(syncKey)])));
  return Array.from(hash.slice(0, 6), (byte) => byte.toString(16).padStart(2, '0')).join('');
}
export async function toKey(row: KeyRow, now = new Date()): Promise<PersonKey> {
  return {
    id: row.id, name: row.name, fingerprint: await fingerprint(row), state: !row.usableAt ? 'asking' : row.recovered && row.usableAt > now ? 'waiting' : 'approved',
    createdAt: row.createdAt.toISOString(), usableAt: row.usableAt?.toISOString() ?? null, lastUsedAt: row.lastUsedAt?.toISOString() ?? null, recovered: row.recovered,
  };
}
/** The sign-in of this request, as the one its Mac is on: a Mac that signs in again is on another. None if it has just ended. */
export const onSignIn = (c: Context<Env>) => sql`(select s.id from session s where s.id = ${c.var.session!.id} for key share)`;
/** Whether the account ever had a key that counted. */
export async function everApproved(tx: Db, userId: string): Promise<boolean> {
  const [row] = await tx.select({ id: personKeys.id }).from(personKeys)
    .where(and(eq(personKeys.userId, userId), sql`${personKeys.usableAt} <= coalesce(${personKeys.endedAt}, now())`)).limit(1);
  return Boolean(row);
}

/** A subject as the one string both sides mean by it: keys in order, lists as sets. */
const canonical = (subject: PersonSubject) => JSON.stringify(Object.fromEntries(Object.keys(subject).sort()
  .map((key) => { const value = subject[key]!; return [key, typeof value === 'string' ? value : [...new Set(value)].sort()]; })));
const messageOf = (row: { id: string; userId: string; action: string; subject: string }) =>
  ['powermove-person', '1', row.id, row.userId, row.action, row.subject].join('\n');

export async function challenge(db: Db, userId: string, action: PersonAction, subject: PersonSubject) {
  const row = { id: base64url(crypto.getRandomValues(new Uint8Array(24))), userId, action, subject: canonical(subject), expiresAt: new Date(Date.now() + CHALLENGE_MS) };
  await db.insert(personChallenges).values(row);
  return { id: row.id, message: messageOf(row), expiresAt: row.expiresAt.toISOString() };
}

/** The signature that `action` on exactly `subject` needs, from one of the caller's approved Macs: used up, or a 403.
    Call it after checking access, so nobody learns from it that a thing exists, and before the transaction, so a yes
    is spent even when what it was for then fails. */
export async function requirePerson(c: Context<Env>, action: PersonAction, subject: PersonSubject): Promise<{ userId: string; keyId: string }> {
  const { userId } = callerOf(c), { db } = c.var.data;
  const refuse = (reason: 'missing' | 'unknown_key' | 'challenge' | 'signature') => new V2Error(403, 'person_required', undefined, reason);
  const [, keyId, id, signature] = c.req.header(PERSON_HEADER)?.match(/^([0-9a-f-]{36})\.([A-Za-z0-9_-]{32})\.([A-Za-z0-9_-]{86})$/) ?? [];
  if (!keyId || !id || !signature) throw refuse('missing');
  const [key] = await db.select().from(personKeys).where(and(sql`${personKeys.id}::text = ${keyId}`, eq(personKeys.userId, userId), usable)).limit(1);
  if (!key) throw refuse('unknown_key');
  const asked = { id, userId, action, subject: canonical(subject) };
  const signed = await signedBy(key.publicKey, signature, messageOf(asked));
  // Signed or not, one that names this challenge can't be tried again.
  const [spent] = await db.update(personChallenges).set({ usedAt: new Date() }).where(and(
    eq(personChallenges.id, id), eq(personChallenges.userId, userId), eq(personChallenges.action, action), eq(personChallenges.subject, asked.subject),
    isNull(personChallenges.usedAt), gt(personChallenges.expiresAt, sql`now()`),
  )).returning({ id: personChallenges.id });
  if (!spent) throw refuse('challenge');
  if (!signed) throw refuse('signature');
  await db.update(personKeys).set({ lastUsedAt: new Date(), sessionId: onSignIn(c) }).where(eq(personKeys.id, keyId));
  return { userId, keyId };
}

/** The keyed hash a mailed code is kept as, good for its one key. */
export async function codeHash(env: CloudflareBindings, keyId: string, code: string): Promise<string> {
  const secret = await crypto.subtle.importKey('raw', new TextEncoder().encode(env.BETTER_AUTH_SECRET), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return base64url(new Uint8Array(await crypto.subtle.sign('HMAC', secret, new TextEncoder().encode(`person-code:${keyId}:${code}`))));
}
/** Six random digits, each equally likely. */
export function newCode(): string {
  for (;;) {
    const [value] = crypto.getRandomValues(new Uint32Array(1));
    if (value! < 4294000000) return String(value! % 1000000).padStart(6, '0');
  }
}
