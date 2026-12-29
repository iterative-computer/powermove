/* Everyone with an account is on the newsletter list at Loops until they unsubscribe there or delete the account. A new account
   is put on it at once, beside the answer to its sign-in. The clean-up job (gc.ts, every six hours) adds whoever Loops didn't
   take then, and takes deleted accounts off, so neither signing in nor deleting an account waits for Loops. Beside the
   address, the list has each person's name, and their plan as the user group, so a newsletter can go to one plan only. */
import type { Context } from 'hono';
import { and, asc, eq, gt, sql } from 'drizzle-orm';
import type { Db } from './db/client';
import { user } from './db/auth-schema';
import { abuseCounters, subscriptions } from './db/schema';
import { currentSubscription, publicStatus } from './billing/ledger';
import { isPlanId, planById } from './billing/plans';
import { callLoops } from './email';
import type { Env } from './env';

/** Rows of abuse_counters that are no counters: the last account put on the list (its id and time, and 1 once there were no
    more), and the ids of deleted accounts still to be taken off. */
export const NEWS_UPTO = 'news_upto', NEWS_LEAVE = 'news_leave';
const PAGE = 100;
/** An account is stamped a little before it is stored, so once there were no more, the last hour is
    gone through again. Asking twice is harmless. */
const OVERLAP_MS = 60 * 60_000;
/** How far back each run looks for a plan that changed, in case Loops was away when it did. */
const PLANS_MS = 24 * 60 * 60_000;

interface Person { id: string; email: string; name: string }
/** What Loops has of someone. Loops keeps a first and a last name; whoever signed in by email has none. */
export async function contactOf(db: Db, { id, email, name }: Person) {
  const [firstName, ...rest] = name.trim().split(/\s+/), lastName = rest.join(' ');
  const sub = await currentSubscription(db, id), status = sub && publicStatus(sub.status);
  return {
    email, userId: id, ...(firstName && { firstName }), ...(lastName && { lastName }),
    userGroup: sub && isPlanId(sub.plan) && (status === 'active' || status === 'past_due') ? planById(sub.plan).name : 'Free',
  };
}

type Ask = (path: string, body: unknown, fine: number[]) => Promise<number | false>;
/** 409: that address or account is on it already, maybe one without the other. Both are said again, for deleting the
    account to find it; whoever unsubscribed stays unsubscribed. 400: no address, says Loops. */
async function join(ask: Ask, db: Db, person: Person): Promise<boolean> {
  const contact = await contactOf(db, person), status = await ask('/contacts/create', { ...contact, source: 'Account' }, [200, 409, 400]);
  return !!status && (status !== 409 || !!await ask('/contacts/update', contact, [200, 400]));
}
/** Production only: other stacks have made-up people. */
const real = (env: CloudflareBindings) => env.ENVIRONMENT === 'production';

/** Tells Loops beside the answer to a request. */
function beside(c: Context<Env>, tell: (ask: Ask) => Promise<boolean>): void {
  if (!real(c.env)) return;
  const telling = tell(async (path, body, fine) => {
    const status = await callLoops(c.env, path, body);
    return status !== null && fine.includes(status) && status;
  }).catch(() => false).then((done) => { if (!done) console.error('newsletter: left to the clean-up job'); });
  try { c.executionCtx.waitUntil(telling); } catch { /* no execution context: it runs on its own */ }
}
/** For `createAuth`: puts an account just made on the list while its sign-in is answered. */
export const joinNews = (c: Context<Env>) => (person: Person): void => beside(c, (ask) => join(ask, c.var.data.db, person));
/** For whatever changes an account's plan: the list has it at once. */
export const tellNews = (c: Context<Env>) => (userId: string): void => beside(c, (ask) => update(ask, c.var.data.db, userId));
async function update(ask: Ask, db: Db, userId: string): Promise<boolean> {
  const [person] = await db.select({ id: user.id, email: user.email, name: user.name }).from(user).where(and(eq(user.id, userId), user.emailVerified)).limit(1);
  // A closed account is on its way off the list.
  return !person || !!await ask('/contacts/update', await contactOf(db, person), [200, 400]);
}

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
  const changed = await db.selectDistinct({ userId: subscriptions.userId }).from(subscriptions).where(gt(subscriptions.updatedAt, new Date(Date.now() - PLANS_MS))).limit(PAGE);
  for (const { userId } of changed) if (left <= 0 || !await update(ask, db, userId)) return;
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
    const page = await db.select({ id: user.id, email: user.email, name: user.name, verified: user.emailVerified, at }).from(user)
      .where(sql`(${at}, ${user.id}) > (${last.at.toISOString()}::timestamptz, ${last.id})`).orderBy(asc(at), asc(user.id)).limit(size);
    let stopped = false;
    for (const one of page) {
      stopped = one.verified && !await join(ask, db, one);
      if (stopped) break;
      last = one;
    }
    const over = !stopped && page.length < size;
    // Nobody since: the mark stays where it is, not at where the look back began.
    if (last.id) await keep(last, over);
    if (stopped || over) return;
  }
}
