import { Hono } from 'hono';
import { and, asc, eq, isNull, ne, sql } from 'drizzle-orm';
import { PersonKeys } from '@powermove/registry/wire';
import { callerOf, notFound } from '../access';
import { constantTimeEqual } from '../constant-time';
import type { Db } from '../db/client';
import { session, user } from '../db/auth-schema';
import { personKeys } from '../db/schema';
import { macCodeEmail, messageEmail, reaches } from '../email';
import type { Env } from '../env';
import { limited, mail, tell } from '../people';
import { challenge, codeHash, everApproved, fingerprint, importKey, newCode, onSignIn, RECOVERY_DAYS, requirePerson, toKey, type KeyRow } from '../person';
import { V2Error } from '../v2-error';
import { bodyOf } from './session';

const CODE_MS = 10 * 60000, CODE_TRIES = 5;

/** One of the account's keys that hasn't ended, or a 404. */
async function keyOf(tx: Db, userId: string, keyId: string, lock = false): Promise<KeyRow> {
  const query = tx.select().from(personKeys).where(and(eq(personKeys.id, keyId), eq(personKeys.userId, userId), isNull(personKeys.endedAt))).limit(1);
  const [row] = lock ? await query.for('update') : await query;
  if (!row) throw notFound();
  return row;
}
/** The account's row, locked: one key at a time is let in, so two can't both be the first. */
async function lockAccount(tx: Db, userId: string) {
  const [row] = await tx.select({ email: user.email, verified: user.emailVerified }).from(user).where(eq(user.id, userId)).for('update').limit(1);
  if (!row) throw new V2Error(401, 'unauthorized');
  return row;
}
const macOf = (row: KeyRow) => ({ id: row.id, name: row.name });

export const personRoutes = new Hono<Env>()
  .get('/keys', async (c) => {
    const { userId } = callerOf(c), { db } = c.var.data;
    const rows = await db.select().from(personKeys).where(and(eq(personKeys.userId, userId), isNull(personKeys.endedAt))).orderBy(asc(personKeys.createdAt));
    return c.json(PersonKeys.List.Res.parse({ items: await Promise.all(rows.map((row) => toKey(row))), codeApproves: await everApproved(db, userId) ? 'after_wait' : 'now' }));
  })
  .post('/keys', async (c) => {
    const { userId } = callerOf(c);
    const { name, publicKey, syncKey } = await bodyOf(c, PersonKeys.Add.Req.shape.body);
    await limited(c, 'person_key_user', userId);
    // Refuses anything that isn't a point on the curve.
    await Promise.all([publicKey, syncKey].map(importKey)).catch(() => { throw new V2Error(400, 'bad_request'); });
    const row = await c.var.data.tx(async (tx) => {
      const [made] = await tx.insert(personKeys).values({ userId, name, publicKey, syncKey, sessionId: onSignIn(c) }).onConflictDoNothing().returning();
      if (!made) {
        const [there] = await tx.select().from(personKeys).where(and(eq(personKeys.userId, userId), eq(personKeys.publicKey, publicKey), eq(personKeys.syncKey, syncKey), isNull(personKeys.endedAt))).limit(1);
        if (!there) throw new V2Error(409, 'changed');
        // Signed in again. Naming a key isn't having it, so this never takes one from the sign-in it is on.
        if (!there.sessionId) await tx.update(personKeys).set({ sessionId: onSignIn(c) }).where(and(eq(personKeys.id, there.id), isNull(personKeys.sessionId)));
        return there;
      }
      if (await everApproved(tx, userId)) await tell(tx, [userId], 'mac_asking', { mac: macOf(made) });
      return made;
    });
    return c.json(await toKey(row), 201);
  })
  .post('/keys/:keyId/code', async (c) => {
    const { userId } = callerOf(c), { keyId } = PersonKeys.SendCode.Req.shape.params.parse(c.req.param());
    await keyOf(c.var.data.db, userId, keyId);
    await limited(c, 'person_code_user', userId);
    const code = newCode(), hash = await codeHash(c.env, keyId, code);
    const { to, mac, wait } = await c.var.data.tx(async (tx) => {
      const account = await lockAccount(tx, userId), key = await keyOf(tx, userId, keyId, true);
      if (!account.verified) throw new V2Error(403, 'email_unverified');
      if (key.usableAt) throw new V2Error(409, 'already_approved');
      await tx.update(personKeys).set({ codeHash: hash, codeExpiresAt: new Date(Date.now() + CODE_MS), codeTries: 0 }).where(eq(personKeys.id, keyId));
      return { to: account.email, mac: key.name, wait: await everApproved(tx, userId) };
    });
    if (!await reaches(c.var.data.db, c.env, to.toLowerCase(), true)) throw new V2Error(422, 'email_blocked');
    if (!await mail(c, to, macCodeEmail(code, mac, wait ? `${RECOVERY_DAYS} days` : null), true)) throw new V2Error(503, 'email_unavailable');
    return c.body(null, 204);
  })
  .post('/keys/:keyId/confirm', async (c) => {
    const { userId } = callerOf(c), { keyId } = PersonKeys.Confirm.Req.shape.params.parse(c.req.param());
    const { code } = await bodyOf(c, PersonKeys.Confirm.Req.shape.body);
    await keyOf(c.var.data.db, userId, keyId);
    await limited(c, 'person_try_user', userId);
    const hash = await codeHash(c.env, keyId, code);
    const done = await c.var.data.tx(async (tx) => {
      const account = await lockAccount(tx, userId), key = await keyOf(tx, userId, keyId, true);
      if (key.usableAt) throw new V2Error(409, 'already_approved');
      if (!key.codeHash || !key.codeExpiresAt || key.codeExpiresAt < new Date() || key.codeTries >= CODE_TRIES) return null;
      if (!constantTimeEqual(key.codeHash, hash)) {
        await tx.update(personKeys).set({ codeTries: key.codeTries + 1 }).where(eq(personKeys.id, keyId));
        return null;
      }
      const recovered = await everApproved(tx, userId);
      const [row] = await tx.update(personKeys).set({ usableAt: recovered ? sql`now() + make_interval(days => ${RECOVERY_DAYS})` : sql`now()`, recovered, codeHash: null, codeExpiresAt: null })
        .where(eq(personKeys.id, keyId)).returning();
      await tell(tx, [userId], recovered ? 'mac_recovering' : 'mac_approved', { mac: macOf(key) });
      return { row: row!, to: account.email };
    });
    if (!done) throw new V2Error(400, 'bad_code');
    await mail(c, done.to, done.row.recovered
      ? messageEmail('A computer is asking to approve things for you', [`In ${RECOVERY_DAYS} days it can approve invites and sharing on your Powermove account, and what you change in your extensions there reaches your other computers.`, 'If this wasn’t you, open Powermove on a computer you already use, and refuse it in Settings.'])
      : messageEmail('A computer can now approve things for you', ['It can approve invites and sharing on your Powermove account, with your fingerprint or password, and keeps your extensions the same as on your other computers.', 'If this wasn’t you, tell us at support.trypowermove.com.']), true);
    return c.json(await toKey(done.row));
  })
  .post('/keys/:keyId/approve', async (c) => {
    const { userId } = callerOf(c), { keyId } = PersonKeys.Approve.Req.shape.params.parse(c.req.param());
    const key = await keyOf(c.var.data.db, userId, keyId);
    const { keyId: by } = await requirePerson(c, 'approve_mac', { keyId, fingerprint: await fingerprint(key) });
    const { row, to } = await c.var.data.tx(async (tx) => {
      const account = await lockAccount(tx, userId), current = await keyOf(tx, userId, keyId, true);
      if (current.usableAt && current.usableAt <= new Date()) return { row: current, to: null };
      // One let in by a Mac that came back by email is as new to the others as that one.
      const [approver] = await tx.select({ recovered: personKeys.recovered }).from(personKeys).where(eq(personKeys.id, by));
      const [updated] = await tx.update(personKeys).set({ usableAt: sql`now()`, recovered: approver?.recovered ?? true, codeHash: null, codeExpiresAt: null }).where(eq(personKeys.id, keyId)).returning();
      await tell(tx, [userId], 'mac_approved', { mac: macOf(key) });
      return { row: updated!, to: account.email };
    });
    if (to) await mail(c, to, messageEmail('A computer can now approve things for you', ['One of your other computers let it approve invites and sharing on your Powermove account. It also keeps your extensions the same as there.', 'If this wasn’t you, remove it in Settings on a computer you already use.']), true);
    return c.json(await toKey(row));
  })
  .delete('/keys/:keyId', async (c) => {
    const { userId } = callerOf(c), { keyId } = PersonKeys.Remove.Req.shape.params.parse(c.req.param());
    const key = await keyOf(c.var.data.db, userId, keyId);
    await requirePerson(c, 'remove_mac', { keyId, fingerprint: await fingerprint(key) });
    await c.var.data.tx(async (tx) => {
      // It is lost, sold or somebody else's, and could still read every project. A key on this very sign-in is of the Mac
      // the person has before them, which stays signed in. Before its key, as signing out goes.
      await tx.delete(session).where(and(eq(session.userId, userId), ne(session.id, c.var.session!.id), sql`${session.id} = (select k.session_id from person_keys k where k.id = ${keyId})`));
      const ended = await tx.update(personKeys).set({ endedAt: sql`now()` }).where(and(eq(personKeys.id, keyId), isNull(personKeys.endedAt))).returning({ id: personKeys.id });
      if (ended.length) await tell(tx, [userId], 'mac_removed', { mac: macOf(key) });
    });
    return c.body(null, 204);
  })
  .post('/challenges', async (c) => {
    const { userId } = callerOf(c);
    const { action, subject } = await bodyOf(c, PersonKeys.Challenge.Req.shape.body);
    await limited(c, 'person_challenge_user', userId);
    return c.json(await challenge(c.var.data.db, userId, action, subject), 201);
  });
