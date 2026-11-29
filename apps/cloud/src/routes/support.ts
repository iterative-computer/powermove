import { Hono, type Context } from 'hono';
import { and, eq, gt } from 'drizzle-orm';
import { median, medianIdentity } from '@mediansh/agent-tools';
import type { Env } from '../env';
import { user, verification } from '../db/auth-schema';
import { clientIp, enforce } from '../abuse';
import { medianConfig } from '../median/config';
import { requireSession } from './session';

/* Support (Median). Three routes:
   - /v1/median: Mallo's tools. Median connects it with the bearer key and calls it signed; anything else is 401.
   - POST /v1/support/ticket: the desktop app, with its bearer session, asks for a short-lived single-use ticket.
     The app opens trypowermove.com/support#ticket=… (a fragment, so it never reaches a server log).
   - POST /v1/support/identity: the support page trades the ticket for the signed widget identity
     (medianIdentity signs it). Only the website's origin may call it from a browser. */

const TICKET_SECONDS = 120;
const SITE_ORIGINS = ['https://trypowermove.com', 'https://www.trypowermove.com'];

const encode = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
async function ticketId(ticket: string): Promise<string> {
  return `support:${encode(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(ticket))))}`;
}

/** The browser origins allowed to exchange a ticket: the website, and a local site in development. */
function allowedOrigin(env: CloudflareBindings, origin: string | undefined): string | null {
  if (!origin) return null;
  if (SITE_ORIGINS.includes(origin)) return origin;
  if (env.ENVIRONMENT !== 'production' && /^http:\/\/(localhost|127\.0\.0\.1):\d+$/.test(origin)) return origin;
  return null;
}
function cors(c: Context<Env>): boolean {
  const origin = allowedOrigin(c.env, c.req.header('Origin'));
  c.header('Vary', 'Origin');
  if (!origin) return false;
  c.header('Access-Control-Allow-Origin', origin);
  c.header('Access-Control-Allow-Methods', 'POST');
  c.header('Access-Control-Allow-Headers', 'Content-Type');
  c.header('Access-Control-Max-Age', '600');
  return true;
}

/** The account a ticket was minted for, once: the row is deleted as it is read, and only while unexpired. */
async function redeem(c: Context<Env>, request: Request) {
  const body = await request.json().catch(() => null) as { ticket?: unknown } | null;
  const ticket = body?.ticket;
  if (typeof ticket !== 'string' || !/^[A-Za-z0-9_-]{43}$/.test(ticket)) return null;
  const id = await ticketId(ticket);
  const [row] = await c.var.data.db.delete(verification).where(and(eq(verification.id, id), gt(verification.expiresAt, new Date())))
    .returning({ userId: verification.value });
  if (!row) return null;
  const [account] = await c.var.data.db.select({ id: user.id, name: user.name, email: user.email, image: user.image }).from(user).where(eq(user.id, row.userId)).limit(1);
  if (!account) return null;
  return { id: account.id, name: account.name, email: account.email, ...(account.image?.startsWith('https://') && { avatarUrl: account.image }) };
}

export const support = new Hono<Env>()
  .post('/ticket', async (c) => {
    const session = requireSession(c);
    await enforce(c, 'support_ticket_user', session.userId);
    const ticket = encode(crypto.getRandomValues(new Uint8Array(32)));
    const id = await ticketId(ticket);
    await c.var.data.db.insert(verification).values({ id, identifier: id, value: session.userId, expiresAt: new Date(Date.now() + TICKET_SECONDS * 1000) });
    c.header('Cache-Control', 'no-store');
    return c.json({ ticket, expiresIn: TICKET_SECONDS });
  })
  .options('/identity', (c) => (cors(c) ? c.body(null, 204) : c.body(null, 403)))
  .post('/identity', async (c) => {
    if (!cors(c)) return c.json({ error: 'forbidden' }, 403);
    await enforce(c, 'support_identity_ip', clientIp(c));
    const answer = await medianIdentity((request) => redeem(c, request), { key: c.env.MEDIAN_KEY }).GET(c.req.raw);
    answer.headers.forEach((value, name) => { if (name !== 'vary') c.header(name, value); });
    return c.body(await answer.text(), answer.status as 200);
  });

/** One handler per request: the Worker hands its env and connection to each call. */
export const medianTools = new Hono<Env>().on(['GET', 'POST'], '/', (c) => {
  const routes = median(medianConfig(c.var.data, c.env, new URL(c.req.url).origin), { key: c.env.MEDIAN_KEY, url: c.env.MEDIAN_TOOLS_URL });
  return c.req.method === 'GET' ? routes.GET(c.req.raw) : routes.POST(c.req.raw);
});
