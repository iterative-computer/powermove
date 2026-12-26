import { Hono, type Context } from 'hono';
import { zValidator } from '@hono/zod-validator';
import { ApiError, Auth } from '@powermove/registry/wire';
import { and, eq, inArray, isNull } from 'drizzle-orm';
import { adminSessions, desktopAuth } from '../db/schema';
import { session as sessionTable } from '../db/auth-schema';
import type { Env } from '../env';
import { createAuth } from '../auth';
import { signInByCode } from './auth-email';
import { rateAuth } from './session';
import { constantTimeEqual } from '../constant-time';
import { clientIp, enforce } from '../abuse';
import { base64url } from '../base64url';
import { escapeHtml, icons, page } from '../page';
import { appLink, letsInAccount } from '../staging';
function decode(value: string): Uint8Array | null {
  try {
    if (!/^[A-Za-z0-9_-]+$/.test(value)) {
      return null;
    }
    return Uint8Array.from(atob(value.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}
async function sha(value: string): Promise<string> {
  return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(value)))).map((v) =>
    v.toString(16).padStart(2, '0')
  ).join('');
}
async function challengeOf(verifier: string): Promise<string | null> {
  const bytes = decode(verifier);
  if (!bytes || bytes.length !== 32) {
    return null;
  }
  return base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array(bytes))));
}
/** How long a started flow stays usable: its row's expiry less this is when it started. */
const FLOW_MS = 600000;
async function start(c: Context<Env>, done: string, state: string, challenge: string): Promise<Response> {
  await rateAuth(c);
  await enforce(c, 'auth_start_ip', clientIp(c));
  if (decode(challenge)?.length !== 32) {
    throw new ApiError({ error: 'bad_request' });
  }
  try {
    await c.var.data.db.insert(desktopAuth).values({ state, challenge, expiresAt: new Date(Date.now() + FLOW_MS) });
  } catch (error) {
    if (
      (error as {
          code?: string;
          cause?: {
            code?: string;
          };
        }).code === '23505' || (error as {
            cause?: {
              code?: string;
            };
          }).cause?.code === '23505'
    ) {
      // The same link loaded again (a reload, or a browser that opens it
      // twice) carries on while nothing has used it; any other reuse of a
      // state is refused.
      const [row] = await c.var.data.db.select().from(desktopAuth).where(eq(desktopAuth.state, state)).limit(1);
      if (!row || row.challenge !== challenge || row.consumedAt || row.tokenHash || row.expiresAt <= new Date()) {
        throw new ApiError({ error: 'bad_request' });
      }
    } else {
      throw error;
    }
  }
  try {
    const result = await createAuth(c.var.data, c.env).api.signInSocial({
      body: {
        provider: 'google',
        callbackURL: `${c.env.APP_ORIGIN}${done}?state=${encodeURIComponent(state)}`,
      },
      headers: c.req.raw.headers,
      returnHeaders: true,
    });
    if (!result.response.url) {
      throw new Error('no redirect');
    }
    const redirect = c.redirect(result.response.url);
    for (const cookie of result.headers?.getSetCookie() ?? []) {
      redirect.headers.append('set-cookie', cookie);
    }
    return redirect;
  } catch (error) {
    console.error('google sign-in start failed', (error as Error)?.name, (error as Error)?.message);
    await c.var.data.db.update(desktopAuth).set({ consumedAt: new Date() }).where(eq(desktopAuth.state, state));
    throw new ApiError({ error: 'bad_request' });
  }
}

/* The browser routes answer a person, not a program: a failure is a page
   that says what to do, never raw JSON. */
async function inBrowser(c: Context<Env>, run: () => Promise<Response>): Promise<Response> {
  try {
    return await run();
  } catch (error) {
    if (!(error instanceof ApiError)) throw error;
    const limited = error.status === 429;
    const nonce = crypto.randomUUID();
    c.header('Content-Security-Policy', `default-src 'none'; style-src 'nonce-${nonce}'`);
    c.header('Cache-Control', 'no-store');
    c.header('Referrer-Policy', 'no-referrer');
    return c.html(page({
      title: 'Sign-in didn’t finish',
      nonce,
      body: `<div class="badge" data-tone="danger">${icons.alert}</div><h1>Sign-in didn’t finish</h1><p>${
        limited
          ? 'Too many sign-in attempts. Wait a minute, then try again in Powermove.'
          : 'This sign-in link has expired or was already used. Go back to Powermove and choose Continue with Google again.'
      }</p>`,
      foot: 'You can close this tab.',
    }), error.status as 400);
  }
}

/* The browser that just signed in gets a one-time token for the flow's state; the PKCE exchange turns it into a session.
   Only the sign-in this flow sent the browser through finishes it: a session the browser held before the flow started
   is refused, and only the browser's cookie says who it is, never a bearer header. `admin`: the token goes to the admin
   panel, and to nobody else. */
async function mint(c: Context<Env>, state: string, admin: boolean): Promise<string> {
  const auth = createAuth(c.var.data, c.env), headers = new Headers({ cookie: c.req.header('Cookie') ?? '' });
  const browser = await auth.api.getSession({ headers }).catch(() => null);
  if (!browser || !letsInAccount(c.env, browser.user)) {
    throw new ApiError({ error: 'unauthorized' });
  }
  const [row] = await c.var.data.db.select().from(desktopAuth).where(eq(desktopAuth.state, state)).limit(1);
  if (
    !row || row.consumedAt || row.expiresAt <= new Date() ||
    browser.session.createdAt.getTime() < row.expiresAt.getTime() - FLOW_MS
  ) {
    throw new ApiError({ error: 'unauthorized' });
  }
  let token: string;
  try {
    token = (await auth.api.generateOneTimeToken({ headers })).token;
  } catch {
    throw new ApiError({ error: 'unauthorized' });
  }
  // Some browsers load the done page twice; whichever copy the person sees
  // must work, so a repeat load adds its token beside the earlier one (a few
  // at most, until the exchange consumes the flow). Each is kept as its hash,
  // the id of the browser session it came from, and whether the panel got it.
  const minted = row.tokenHash ? row.tokenHash.split(' ') : [];
  if (minted.length >= MAX_TOKENS) {
    throw new ApiError({ error: 'unauthorized' });
  }
  const entry = [await sha(token), browser.session.id, ...admin ? [PANEL] : []].join(':');
  const [updated] = await c.var.data.db.update(desktopAuth).set({ tokenHash: [...minted, entry].join(' ') }).where(
    and(
      eq(desktopAuth.state, state),
      row.tokenHash ? eq(desktopAuth.tokenHash, row.tokenHash) : isNull(desktopAuth.tokenHash),
      isNull(desktopAuth.consumedAt),
    ),
  ).returning();
  if (!updated) {
    throw new ApiError({ error: 'unauthorized' });
  }
  return token;
}
const MAX_TOKENS = 3;
const PANEL = 'admin';

interface Minted { browser: string | undefined; admin: boolean }
/** The flow's tokens, and the one of them that `token` is. */
async function mintedOf(stored: string, token: string): Promise<{ all: Minted[]; mine: Minted | undefined }> {
  const hash = await sha(token), all: Minted[] = [];
  let mine: Minted | undefined;
  for (const entry of stored.split(' ')) {
    const [kept, browser, panel] = entry.split(':'), one = { browser, admin: panel === PANEL };
    all.push(one);
    if (constantTimeEqual(hash, kept!)) mine = one;
  }
  return { all, mine };
}

async function exchange(c: Context<Env>, state: string, token: string, verifier: string): Promise<Response> {
  await rateAuth(c);
  await enforce(c, 'exchange_ip', clientIp(c));
  try {
    const session = await c.var.data.tx(async (tx) => {
      const [row] = await tx.select().from(desktopAuth).where(eq(desktopAuth.state, state)).for('update').limit(1);
      const challenge = await challengeOf(verifier);
      const minted = row?.tokenHash ? await mintedOf(row.tokenHash, token) : null;
      if (
        !row || row.consumedAt || row.expiresAt <= new Date() || !minted?.mine || !challenge ||
        !constantTimeEqual(challenge, row.challenge)
      ) {
        throw new Error('invalid desktop exchange');
      }
      const auth = createAuth({ ...c.var.data, db: tx, authDb: () => tx }, c.env);
      const verified = await auth.api.verifyOneTimeToken({ body: { token }, headers: c.req.raw.headers });
      await tx.update(desktopAuth).set({ consumedAt: new Date() }).where(eq(desktopAuth.state, state));
      const created = await (await auth.$context).internalAdapter.createSession(verified.user.id);
      if (!created) {
        throw new Error('session creation failed');
      }
      if (minted.mine.admin) await tx.insert(adminSessions).values({ sessionId: created.id });
      // The browser sessions that finished this flow have done their work. They end here, so signing out of the app
      // or the panel leaves nothing on this origin that still acts as the account.
      const browsers = minted.all.flatMap(({ browser }) => browser ?? []);
      await tx.delete(sessionTable).where(inArray(sessionTable.id, [verified.session.id, ...browsers]));
      return created;
    });
    return c.json({ token: session.token, expiresAt: session.expiresAt.toISOString() });
  } catch {
    await c.var.data.db.update(desktopAuth).set({ consumedAt: new Date() }).where(eq(desktopAuth.state, state));
    throw new ApiError({ error: 'unauthorized' });
  }
}

export const desktop = new Hono<Env>()
  .get(
    '/',
    zValidator('query', Auth.DesktopStart.Req.shape.query, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    (c) => {
      const { state, challenge } = c.req.valid('query');
      return inBrowser(c, () => start(c, '/v1/auth/desktop/done', state, challenge));
    },
  )
  .get(
    '/done',
    zValidator('query', Auth.DesktopDone.Req.shape.query, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    (c) => inBrowser(c, async () => {
      const { state } = c.req.valid('query');
      const token = await mint(c, state, false);
      const link = appLink(c.env, `auth?state=${encodeURIComponent(state)}&token=${encodeURIComponent(token)}`);
      const nonce = crypto.randomUUID();
      c.header('Content-Security-Policy', `default-src 'none'; style-src 'nonce-${nonce}'`);
      c.header('Content-Type', 'text/html; charset=utf-8');
      c.header('Cache-Control', 'no-store');
      c.header('Referrer-Policy', 'no-referrer');
      return c.html(page({
        title: 'Signed in',
        nonce,
        head: `<meta http-equiv="refresh" content="0;url=${escapeHtml(link)}">`,
        body: `<div class="badge" data-tone="success">${icons.check}</div><h1>You’re signed in</h1><p>Powermove should open on its own. If it doesn’t, open it below.</p><a class="button" href="${escapeHtml(link)}">Open Powermove</a>`,
        foot: 'You can close this tab once Powermove opens.',
      }));
    }),
  )
  .post(
    '/exchange',
    zValidator('json', Auth.DesktopExchange.Req.shape.body, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    (c) => {
      const { state, token, verifier } = c.req.valid('json');
      return exchange(c, state, token, verifier);
    },
  );

/* Signing in to the admin panel (apps/admin), which alone opens /v1/admin. The same PKCE hand-off: the one-time token
   goes back to ADMIN_ORIGIN, whose server holds the verifier and exchanges it, and it is where the token went that makes
   the sign-in the panel's. An email code goes back nowhere: a fresh one, sent here, is as much. Without ADMIN_ORIGIN the
   routes 404. */
function adminOrigin(c: Context<Env>): string {
  const origin = c.env.ADMIN_ORIGIN;
  if (!origin) throw new ApiError({ error: 'not_found' });
  return new URL(origin).origin;
}
export const web = new Hono<Env>()
  .get(
    '/',
    zValidator('query', Auth.WebStart.Req.shape.query, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    (c) => {
      adminOrigin(c);
      const { state, challenge } = c.req.valid('query');
      return start(c, '/v1/auth/web/done', state, challenge);
    },
  )
  .get(
    '/done',
    zValidator('query', Auth.WebDone.Req.shape.query, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    async (c) => {
      const origin = adminOrigin(c);
      const { state } = c.req.valid('query');
      const token = await mint(c, state, true);
      const target = new URL('/auth/callback', origin);
      target.searchParams.set('state', state);
      target.searchParams.set('token', token);
      c.header('Cache-Control', 'no-store');
      c.header('Referrer-Policy', 'no-referrer');
      return c.redirect(target.toString(), 302);
    },
  )
  .post(
    '/exchange',
    zValidator('json', Auth.WebExchange.Req.shape.body, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    (c) => {
      adminOrigin(c);
      const { state, token, verifier } = c.req.valid('json');
      return exchange(c, state, token, verifier);
    },
  )
  .post(
    '/email',
    zValidator('json', Auth.WebEmail.Req.shape.body, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    async (c) => {
      adminOrigin(c);
      const { email, otp } = c.req.valid('json');
      const session = await signInByCode(c, email, otp);
      await c.var.data.db.insert(adminSessions).values({ sessionId: session.id });
      return c.json({ token: session.token, expiresAt: session.expiresAt.toISOString() });
    },
  );
