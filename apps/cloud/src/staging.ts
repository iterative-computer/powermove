/* Staging (`ENVIRONMENT=staging`) is a second Powermove Cloud for the people who make it. Only they get in: whoever isn't
   on the list has no session, however they came by one, and without a session nothing answers but `OPEN`. A route added
   later is closed until it is written there. */
import type { Context, Next } from 'hono';
import { ApiError } from '@powermove/registry/wire';
import type { Env } from './env';
import { isStaging } from './production';

/** An address as the list compares it: `name+anything@domain` is `name@domain`'s. */
function mailbox(address: string): string | null {
  const match = /^([^\s@+]+)(?:\+[^\s@]*)?@([^\s@]+)$/.exec(address.trim().toLowerCase());
  return match ? `${match[1]}@${match[2]}` : null;
}
/** Whether this environment lets the address in: anyone's, but on staging. */
export function letsIn(env: CloudflareBindings, address: string | null | undefined): boolean {
  if (!isStaging(env)) return true;
  const mine = address ? mailbox(address) : null;
  return mine !== null && (env.STAGING_PEOPLE ?? '').split(/[\s,]+/).some((one) => mailbox(one) === mine);
}
/** The account a session is for, on staging only while its address is on the list and was proven. */
export const letsInAccount = (env: CloudflareBindings, account: { email: string; emailVerified: boolean }) =>
  !isStaging(env) || account.emailVerified && letsIn(env, account.email);

/** What staging answers without a session: signing in and what leads there, the Store as anyone may browse it, Stripe's
    webhook (signed), a file's download link (sealed, and its person is asked about again), and what a machine that renders asks
    (by its ticket and pass, routes/machine.ts). routes/staging.ts comes before. */
const OPEN: readonly (readonly [method: string, path: RegExp])[] = [
  ['GET', /^\/health\/?$/],
  ['GET', /^\/v1\/human$/], ['POST', /^\/v1\/human\/(verify|result)$/],
  ['GET', /^\/v1\/auth\/(desktop|web)(\/done)?$/], ['POST', /^\/v1\/auth\/(desktop|web)\/exchange$/], ['POST', /^\/v1\/auth\/web\/email$/],
  ['POST', /^\/v1\/auth\/email\/(send|verify)$/], ['POST', /^\/v1\/auth\/sign-out$/],
  ['GET', /^\/v1\/auth\/(oauth2\/callback\/google|error)$/],
  ['GET', /^\/v1\/store\//], ['POST', /^\/v1\/store\/versions$/],
  ['POST', /^\/v2\/stripe\/webhook$/],
  ['GET', /^\/v2\/(billing\/return|invites\/open)$/],
  ['GET', /^\/v2\/(media|reviews\/file)\/[^/]+$/],
  ['POST', /^\/v2\/machine\/(exchange|alive|uploads|uploads\/[^/]+\/finish|finish|stop)$/], ['GET', /^\/v2\/machine\/files(\/[^/]+)?$/], ['PUT', /^\/v2\/machine\/uploads\/[^/]+\/parts\/[^/]+$/],
];
/** Refuses whoever has no session, everywhere but `OPEN`. Asked twice: first whoever brings none at all, so that nobody passing
    by wakes staging's database, and again once the session is known. */
export const onlyOurs = (has: (c: Context<Env>) => boolean) => async (c: Context<Env>, next: Next): Promise<Response | void> => {
  const method = c.req.method === 'HEAD' ? 'GET' : c.req.method;
  if (!c.env || !isStaging(c.env) || has(c) || OPEN.some(([m, path]) => m === method && path.test(c.req.path))) return next();
  return c.req.path.startsWith('/v2/') ? c.json({ error: { code: 'unauthorized' } }, 401) : c.json({ error: 'unauthorized' }, 401);
};
export const notOurs = () => new ApiError({ error: 'forbidden', detail: 'This is Powermove’s staging, for the people who make it. This address isn’t on its list.' });

/** Where a page sends the browser back to: this environment's app. */
export const appLink = (env: CloudflareBindings, path: string) => `${isStaging(env) ? 'powermove-staging' : 'powermove'}://${path}`;
