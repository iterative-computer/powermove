/* `GET /v1/live`: a WebSocket on which the app hears that something changed, so that it needn't keep asking.

   Server to app, one key each: `{"project":"<id>"}`, `{"workspace":"<id>"}`, `{"review":"<id>"}` (a review link, or its notes)
   or `{"you":true}` (their invites, notices, Macs
   and account). A message is only a reason to look: what changed, the app reads as it always does, and is let in or not.
   The app says nothing; it keeps the line open with the protocol's own pings. Closed with 4401 it is signed out. After any
   other close it connects again, after a moment that isn't the same for everyone (a deploy closes every line at once), and
   it looks at everything then, so a message that is lost is never missed for long.

   Each account has an object that holds its lines (live-object.ts). Who hears of a change is asked of the database after
   it is written, each time: whoever was removed is no longer there, and a line whose sign-in has ended is closed instead.

   All of it is sent from one place, `telling`, around every request. What a request changed it knows from the path, and
   from what is written down where others are told anyway (`changed`, in `tell`, `record` and a few more). A new route that
   changes something is under a path that says so, or has to be put among the QUIET ones (test/live.test.ts). */
import { AsyncLocalStorage } from 'node:async_hooks';
import { and, gt, inArray, sql } from 'drizzle-orm';
import { Hono, type MiddlewareHandler } from 'hono';
import { routePath } from 'hono/route';
import type { Data, Db } from './db/client';
import { session as sessions } from './db/auth-schema';
import { rows, rowsOf } from './db/list';
import type { Env } from './env';
import { reviewReaders } from './access';
import type { Telling } from './live-object';
import { reachLink } from './reviews/reach';
import { requireSession } from './routes/session';
import { V2Error } from './v2-error';

/** What changed: something in a project or about it, about a workspace, an invite, a review link, or an account. `link`: a
    review link by the hash of its secret, whose own object has to know (reviews/link-object.ts). */
export type Change = { project: string } | { workspace: string } | { invite: string } | { review: string } | { you: string } | { link: string };
type Changes = Map<string, Change>;
const current = new AsyncLocalStorage<Changes>();
const add = (changes: Changes | undefined, change: Change) => { changes?.set(JSON.stringify(change), change); };
/** Notes what the request or the scheduled run at hand changed. Whoever can see it hears of it when that is done. */
export const changed = (change: Change) => add(current.getStore(), change);

/** The changing routes whose path isn't told of. */
const QUIET = [
  // Nobody's project or workspace. What an admin suspends is recorded.
  /^\/v1\/(admin|human|installs|median|objects|repos|store|support|sweep)\b/, /^\/v2\/(aero|transcribe|reports)\b/,
  // A machine isn't anyone; what it changes is noted where that is written.
  /^\/v2\/machine\b/,
  // These note it where they write.
  /^\/v1\/auth\/(desktop|email|sign-in|web)\b/, /^\/v2\/(billing|stripe)\b/, /^\/v2\/(projects|workspaces)$/, /^\/v2\/(workspaces\/:workspaceId\/)?reviews\b/,
  // What is on its way up is nothing yet: the push that uses it is. The others only read.
  /\/(missing|media|downloads|objects(\/list|\/fetch)?|uploads(\/.+)?)$/,
  // Everyone does this for each push they get, and would be told of everyone's.
  /\/versions\/:commit\/has$/, /\/renders\/:renderId\/progress$/, /^\/v2\/cloud-renders\/(price|:renderId\/files)$/, /^\/v2\/notices\/read$/,
  /^\/v2\/person\/(challenges|keys\/:keyId\/code)$/,
];
/** What a changing route changed, going by its path: null for a QUIET one, undefined for one nobody thought of. */
export function changeAt(route: string, path: string, userId: string): Change | null | undefined {
  if (QUIET.some((quiet) => quiet.test(route))) return null;
  // Whoever left hears of it as themselves: they are no longer in it.
  if (/^\/v1\/(me|auth\/sign-out)\b|^\/v2\/(person|invites|cloud-renders)\b|\/leave$/.test(route)) return { you: userId };
  const [, kind, id] = /^\/v2\/(project|workspace)s\/([^/]+)/.exec(path) ?? [];
  return kind === 'project' ? { project: id! } : kind === 'workspace' ? { workspace: id! } : undefined;
}

/** Who may hear of each change now, as the messages for each account. */
async function audience(db: Db, changes: Change[]): Promise<Map<string, Set<string>>> {
  const ids = (kind: string) => rows(changes.flatMap((change) => kind in change ? [{ id: Object.values(change)[0] }] : []), 'id uuid');
  // A deleted workspace is still its owners' to see. An invite is whoever's address or account it names.
  const found = rowsOf<{ user_id: string; about: 'project' | 'workspace' | 'review' | 'you'; id: string }>(await db.execute(sql`
    select m.user_id, 'project' as about, p.id::text from ${ids('project')} join projects p on p.id = r.id and p.deleted_at is null
      join workspaces w on w.id = p.workspace_id and w.deleted_at is null join workspace_members m on m.workspace_id = w.id
    union select g.user_id, 'project', p.id::text from ${ids('project')} join projects p on p.id = r.id and p.deleted_at is null
      join workspaces w on w.id = p.workspace_id and w.deleted_at is null join project_guests g on g.project_id = p.id
    union select m.user_id, 'workspace', w.id::text from ${ids('workspace')} join workspaces w on w.id = r.id
      join workspace_members m on m.workspace_id = w.id where w.deleted_at is null or m.role = 'owner'
    union select who.user_id, 'review', r.id::text from (select id from ${ids('review')}) asked join reviews r on r.id = asked.id cross join lateral ${reviewReaders} who
    union select u.id, 'you', '' from ${ids('invite')}
      join (select id, user_id, email from workspace_invites union all select id, user_id, email from project_invites) i on i.id = r.id
      join "user" u on u.email_verified and (u.id = i.user_id or lower(u.email) = i.email)`));
  const heard = new Map<string, Set<string>>(), say = (userId: string, message: object) => { heard.set(userId, (heard.get(userId) ?? new Set()).add(JSON.stringify(message))); };
  for (const { user_id, about, id } of found) say(user_id, { [about]: about === 'you' ? true : id });
  for (const change of changes) if ('you' in change) say(change.you, { you: true });
  return heard;
}
/** The sign-ins of these accounts that haven't ended. */
async function signedIn(db: Db, userIds: string[]): Promise<Map<string, string[]>> {
  const found = new Map<string, string[]>();
  if (userIds.length) for (const { id, userId } of await db.select({ id: sessions.id, userId: sessions.userId }).from(sessions).where(and(inArray(sessions.userId, userIds), gt(sessions.expiresAt, sql`now()`)))) found.set(userId, [...found.get(userId) ?? [], id]);
  return found;
}
/** Hands an account's object what to say; answers with how many apps are there. An object that can't be reached has none:
    its lines are gone with it, and the apps look when they are back. */
async function reach(live: DurableObjectNamespace, userId: string, telling: Telling): Promise<number> {
  try { return await (await live.get(live.idFromName(userId)).fetch('https://live/', { method: 'POST', body: JSON.stringify(telling) })).json(); }
  catch (error) { console.error('live', (error as Error)?.name); return 0; }
}
/** Tells everyone who may know. Never throws: they find out when they next look. */
async function send(env: CloudflareBindings, open: () => Data, all: Change[]): Promise<void> {
  const changes = all.filter((change) => !('link' in change));
  const live = env.LIVE;
  if (!live || !changes.length) return;
  try {
    const data = open();
    try {
      const heard = await audience(data.db, changes), found = await signedIn(data.db, [...heard.keys()]);
      // Without a sign-in there is nobody to tell, but a line may still be open: whoever's account it is about has just lost it.
      await Promise.all([...heard].map(([userId, says]) => (found.has(userId) || says.has('{"you":true}')) && reach(live, userId, { sessions: found.get(userId) ?? [], says: [...says] })));
    } finally { await data.end(); }
  } catch (error) { console.error('live', (error as Error)?.name); }
}

/** Tells the objects of the links that changed. False when one couldn't be reached: whoever asked is to ask again. */
async function tellLinks(env: CloudflareBindings, changes: Changes): Promise<boolean> {
  const links = [...changes.values()].flatMap((change) => 'link' in change ? [change.link] : []);
  let all = true;
  for (let at = 0; at < links.length; at += 20) all = (await Promise.all(links.slice(at, at + 20).map(async (link) => {
    for (let tries = 0; tries < 3; tries++) try { if ((await reachLink(env, link, 'changed')).ok) return true; } catch (error) { console.error('review link', (error as Error)?.name); }
    return false;
  }))).every(Boolean) && all;
  return all;
}

/** Around every request: once it is answered, tells of what it changed. */
export const telling: MiddlewareHandler<Env> = async (c, next) => {
  const changes: Changes = new Map();
  await current.run(changes, next);
  const { session, openData } = c.var;
  // Before it is answered, and also when it was refused halfway: what a link no longer shows can't be had from here on.
  if (!await tellLinks(c.env, changes) && c.res.status < 400) c.res = c.json({ error: { code: 'try_again' } }, 503);
  if (!openData || c.res.status >= 400) return;
  if (session && !['GET', 'HEAD', 'OPTIONS'].includes(c.req.method)) {
    const change = changeAt(routePath(c), c.req.path, session.userId);
    if (change) add(changes, change);
  }
  if (!changes.size) return;
  const sent = send(c.env, openData, [...changes.values()]);
  try { c.executionCtx.waitUntil(sent); } catch { /* no execution context in tests */ }
};
/** The same around the scheduled run. */
export async function tellingAfter(env: CloudflareBindings, open: () => Data, run: () => Promise<void>): Promise<void> {
  const changes: Changes = new Map();
  try { await current.run(changes, run); } finally { await tellLinks(env, changes); await send(env, open, [...changes.values()]); }
}

/** Which of these accounts have the app open. */
export async function here(env: CloudflareBindings, db: Db, userIds: string[]): Promise<Set<string>> {
  const live = env.LIVE, found = live ? await signedIn(db, userIds) : new Map<string, string[]>();
  return new Set((await Promise.all([...found].map(async ([userId, sessions]) => await reach(live!, userId, { sessions, says: [] }) ? userId : null))).filter((id) => id !== null));
}

export const liveRoute = new Hono<Env>().get('/', async (c) => {
  const { id, userId } = requireSession(c), live = c.env.LIVE;
  if (c.req.header('Upgrade')?.toLowerCase() !== 'websocket') return c.body(null, 426, { Upgrade: 'websocket' });
  if (!(await c.env.RL_SYNC.limit({ key: userId })).success) throw new V2Error(429, 'rate_limited', 60);
  if (!live) throw new V2Error(503, 'misconfigured');
  // Nothing of the app's own request goes on: the object needs only to know which sign-in it is.
  return live.get(live.idFromName(userId)).fetch('https://live/', { headers: { Upgrade: 'websocket', 'X-Session': id } });
});
