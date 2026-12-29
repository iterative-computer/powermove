/* Everyone with an account is on the newsletter list at Loops until they unsubscribe there or delete the account. The clean-up
   job (gc.ts, every six hours) keeps the list, so neither signing in nor deleting an account waits for Loops. */
import { and, asc, eq, sql } from 'drizzle-orm';
import type { Db } from './db/client';
import { user } from './db/auth-schema';
import { abuseCounters } from './db/schema';
import { callLoops } from './email';

/** Rows of abuse_counters that are no counters: the last account put on the list (its id and time, and 1 once there were no
    more), and the ids of deleted accounts still to be taken off. */
export const NEWS_UPTO = 'news_upto', NEWS_LEAVE = 'news_leave';
const PAGE = 100;
/** An account is stamped a little before it is stored, so once there were no more, the last hour is
    gone through again. Asking twice is harmless. */
const OVERLAP_MS = 60 * 60_000;

/** For the transaction that deletes the account: its id is all that is kept, until it is off the list. */
export const leaveNews = (db: Db, userId: string) => db.insert(abuseCounters).values({ scope: NEWS_LEAVE, key: userId, windowStart: new Date() });

/** About three a second, `most` a run: Loops takes ten a second from us, and sign-in codes come first. Stops when Loops
    doesn't do as asked; the next run goes on from there. Production only: other stacks have made-up people. */
export async function keepNews(db: Db, env: CloudflareBindings, most = 1_500, pause = 250): Promise<void> {
  if (env.ENVIRONMENT !== 'production') return;
  let left = most;
  /** What Loops answered, where that is `fine`. */
  const ask = async (path: string, body: unknown, fine: number[]): Promise<number | false> => {
    left--;
    await new Promise((resolve) => setTimeout(resolve, pause));
    const status = await callLoops(env, path, body), ok = status !== null && fine.includes(status);
    // Never who.
    if (!ok || status === 400) console.error(ok ? 'newsletter: one refused' : 'newsletter: stopped', path, status ?? 'no answer');
    return ok && status;
  };
  /** 409: that address or account is on it already, maybe one without the other. Both are said again, for deleting the
      account to find it; whoever unsubscribed stays unsubscribed. 400: no address, says Loops. */
  const join = async (email: string, userId: string): Promise<boolean> => {
    const status = await ask('/contacts/create', { email, userId, source: 'Account' }, [200, 409, 400]);
    return !!status && (status !== 409 || !!await ask('/contacts/update', { email, userId }, [200, 400]));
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
      stopped = one.verified && !await join(one.email, one.id);
      if (stopped) break;
      last = one;
    }
    const over = !stopped && page.length < size;
    // Nobody since: the mark stays where it is, not at where the look back began.
    if (last.id) await keep(last, over);
    if (stopped || over) return;
  }
}
