/* Everyone with an account is on the newsletter list at Loops until they unsubscribe there or delete the account. A new account
   is put on it at once, beside the answer to its sign-in. The clean-up job (gc.ts, every six hours) adds whoever Loops didn't
   take then, and takes deleted accounts off, so neither signing in nor deleting an account waits for Loops. */
import type { Context } from 'hono';
import { and, asc, eq, sql } from 'drizzle-orm';
import type { Db } from './db/client';
import { user } from './db/auth-schema';
import { abuseCounters } from './db/schema';
import { callLoops } from './email';
import type { Env } from './env';

/** Rows of abuse_counters that are no counters: the last account put on the list (its id and time, and 1 once there were no
    more), and the ids of deleted accounts still to be taken off. */
export const NEWS_UPTO = 'news_upto', NEWS_LEAVE = 'news_leave';
const PAGE = 100;
/** An account is stamped a little before it is stored, so once there were no more, the last hour is
    gone through again. Asking twice is harmless. */
const OVERLAP_MS = 60 * 60_000;

type Ask = (path: string, body: unknown, fine: number[]) => Promise<number | false>;
/** 409: that address or account is on it already, maybe one without the other. Both are said again, for deleting the
    account to find it; whoever unsubscribed stays unsubscribed. 400: no address, says Loops. */
async function join(ask: Ask, email: string, userId: string): Promise<boolean> {
  const status = await ask('/contacts/create', { email, userId, source: 'Account' }, [200, 409, 400]);
  return !!status && (status !== 409 || !!await ask('/contacts/update', { email, userId }, [200, 400]));
}
/** Production only: other stacks have made-up people. */
const real = (env: CloudflareBindings) => env.ENVIRONMENT === 'production';

/** For `createAuth`: puts an account just made on the list while its sign-in is answered. */
export const joinNews = (c: Context<Env>) => (one: { id: string; email: string }): void => {
  if (!real(c.env)) return;
  const joining = join(async (path, body, fine) => {
    const status = await callLoops(c.env, path, body);
    return status !== null && fine.includes(status) && status;
  }, one.email, one.id).then((done) => { if (!done) console.error('newsletter: left to the clean-up job'); });
  try { c.executionCtx.waitUntil(joining); } catch { /* no execution context: it runs on its own */ }
};

/** For the transaction that deletes the account: its id is all that is kept, until it is off the list. */
export const leaveNews = (db: Db, userId: string) => db.insert(abuseCounters).values({ scope: NEWS_LEAVE, key: userId, windowStart: new Date() });

/** About three a second, `most` a run: Loops takes ten a second from us, and sign-in codes come first. Stops when Loops
    doesn't do as asked; the next run goes on from there. */
export async function keepNews(db: Db, env: CloudflareBindings, most = 1_500, pause = 250): Promise<void> {
  if (!real(env)) return;
  let left = most;
  /** What Loops answered, where that is `fine`. */
  const ask: Ask = async (path, body, fine) => {
    left--;
    await new Promise((resolve) => setTimeout(resolve, pause));
    const status = await callLoops(env, path, body), ok = status !== null && fine.includes(status);
    // Never who.
    if (!ok || status === 400) console.error(ok ? 'newsletter: one refused' : 'newsletter: stopped', path, status ?? 'no answer');
    return ok && status;
  };
  for (const { key } of await db.select({ key: abuseCounters.key }).from(abuseCounters).where(eq(abuseCounters.scope, NEWS_LEAVE)).limit(left)) {
    // 404: it wasn't on it.
    if (!await ask('/contacts/delete', { userId: key }, [200, 404])) return;
    await db.delete(abuseCounters).where(and(eq(abuseCounters.scope, NEWS_LEAVE), eq(abuseCounters.key, key)));
  }
  const [mark] = await db.select().from(abuseCounters).where(eq(abuseCounters.scope, NEWS_UPTO));
  let last = { id: mark?.key ?? '', at: mark?.windowStart ?? new Date(0) };
  const keep = async (one: typeof last, over: boolean) => {
    const row = { key: one.id, windowStart: one.at, count: over ? 1 : 0 };
    const kept = await db.update(abuseCounters).set(row).where(eq(abuseCounters.scope, NEWS_UPTO)).returning({ key: abuseCounters.key });
    if (!kept.length) await db.insert(abuseCounters).values({ scope: NEWS_UPTO, ...row });
  };
  if (mark?.count) last = { id: '', at: new Date(mark.windowStart.getTime() - OVERLAP_MS) };
  // To the millisecond, all a Date holds.
  const at = sql<Date>`date_trunc('milliseconds', ${user.createdAt})`.mapWith(user.createdAt);
  while (left > 0) {
    const size = Math.min(PAGE, left);
    const page = await db.select({ id: user.id, email: user.email, verified: user.emailVerified, at }).from(user)
      .where(sql`(${at}, ${user.id}) > (${last.at.toISOString()}::timestamptz, ${last.id})`).orderBy(asc(at), asc(user.id)).limit(size);
    let stopped = false;
    for (const one of page) {
      stopped = one.verified && !await join(ask, one.email, one.id);
      if (stopped) break;
      last = one;
    }
    const over = !stopped && page.length < size;
    // Nobody since: the mark stays where it is, not at where the look back began.
    if (last.id) await keep(last, over);
    if (stopped || over) return;
  }
}
