import { createAuth } from '../src/auth';
import { afterAll, beforeAll, expect, test } from 'bun:test';
import { createApp } from '../src/app';
import { desktopAuth } from '../src/db/schema';
import { session } from '../src/db/auth-schema';
import { eq } from 'drizzle-orm';
import { withData } from './db';
import { makeEnv } from './env';
import { seedSession } from './helpers';
const discoveryURL = 'https://accounts.google.test/.well-known/openid-configuration';
const originalFetch = globalThis.fetch;
beforeAll(() => {
  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    if (String(input) === discoveryURL) return Promise.resolve(Response.json({
      authorization_endpoint: 'https://accounts.google.test/o/oauth2/v2/auth',
      token_endpoint: 'https://accounts.google.test/oauth2/token',
    }));
    return originalFetch(input, init);
  }) as typeof fetch;
});
afterAll(() => { globalThis.fetch = originalFetch; });
const b64 = (bytes: Uint8Array) =>
  btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
/** A started flow, the browser's sign-in after it (as Google's callback makes one), and the done page's token. */
async function setup(
  data: Parameters<typeof makeEnv>[0],
  env: CloudflareBindings,
  signIn: () => Promise<Record<string, string>> = async () => (await seedSession(data, env, `${crypto.randomUUID()}@example.com`)).headers,
  expired = false,
) {
  const verifier = b64(crypto.getRandomValues(new Uint8Array(32)));
  const bytes = Uint8Array.from(atob(verifier.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
  const challenge = b64(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)));
  const state = crypto.randomUUID().replaceAll('-', '');
  await data.db.insert(desktopAuth).values({
    state,
    challenge,
    expiresAt: new Date(Date.now() + (expired ? -1000 : 600000)),
  });
  const app = createApp({ data: () => data });
  const headers = await signIn();
  const done = await app.request(`/v1/auth/desktop/done?state=${state}`, { headers }, env);
  if (expired) {
    expect(done.status).toBe(401);
    return { app, state, verifier, token: '', headers };
  }
  expect(done.status).toBe(200);
  const html = await done.text();
  const match = html.match(/powermove:\/\/auth\?state=[^"<]+/);
  expect(match).not.toBeNull();
  const url = new URL(match![0].replaceAll('&amp;', '&'));
  return { app, state, verifier, token: url.searchParams.get('token')!, headers };
}
/** A browser signing in on the cloud origin: its session cookie, as a sign-in's callback sets it. */
async function cookieSignIn(data: Parameters<typeof makeEnv>[0], env: CloudflareBindings, email: string) {
  let otp = '';
  env.OTP_SENDER = async (_email, code) => {
    otp = code;
  };
  await createApp({ data: () => data }).request('/v1/auth/email/send', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ email }),
  }, env);
  expect(otp).toBeTruthy();
  const login = await createAuth(data, env).api.signInEmailOTP({ body: { email, otp }, returnHeaders: true });
  const cookie = login.headers?.get('set-cookie')?.split(';')[0];
  expect(cookie).toBeDefined();
  return { headers: { Cookie: cookie! }, ...login.response as { user: { id: string }; token: string } };
}
test('desktop exchange creates separate bearer session, consumes state and ends the browser session', async () =>
  withData(async (data) => {
    const env = makeEnv(data);
    let browser!: Awaited<ReturnType<typeof cookieSignIn>>;
    const flow = await setup(data, env, async () => (browser = await cookieSignIn(data, env, 'desktop@example.com')).headers);
    const body = { state: flow.state, verifier: flow.verifier, token: flow.token };
    const exchange = () =>
      flow.app.request('/v1/auth/desktop/exchange', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      }, env);
    const first = await exchange();
    expect(first.status).toBe(200);
    const result = await first.json() as any;
    expect(result.token).not.toBe(browser.token);
    expect(new Date(result.expiresAt).getTime()).toBeGreaterThan(Date.now());
    const me = await flow.app.request('/v1/me', { headers: { Authorization: `Bearer ${result.token}` } }, env);
    expect(me.status).toBe(200);
    expect((await me.json() as any).user.id).toBe(browser.user.id);
    expect((await exchange()).status).toBe(401);
    // The browser's own session is over.
    expect((await flow.app.request('/v1/me', { headers: { Authorization: `Bearer ${browser.token}` } }, env)).status).toBe(401);
    // Signing out of the app then leaves the account with no session at all.
    expect((await flow.app.request('/v1/auth/sign-out', { method: 'POST', headers: { Authorization: `Bearer ${result.token}` } }, env)).status).toBe(200);
    expect(await data.db.select().from(session).where(eq(session.userId, browser.user.id))).toHaveLength(0);
  }));
test('a browser session from before the flow started cannot finish it, for the app or the panel', async () =>
  withData(async (data) => {
    const env = makeEnv(data), app = createApp({ data: () => data });
    const earlier = await cookieSignIn(data, env, 'earlier@example.com');
    await Bun.sleep(5);
    for (const route of ['desktop', 'web']) {
      const state = crypto.randomUUID().replaceAll('-', '');
      await data.db.insert(desktopAuth).values({ state, challenge: b64(new Uint8Array(32)), expiresAt: new Date(Date.now() + 600000) });
      const done = await app.request(`/v1/auth/${route}/done?state=${state}`, { headers: earlier.headers }, env);
      expect([route, done.status]).toEqual([route, 401]);
      expect(done.headers.get('Location')).toBeNull();
      const [row] = await data.db.select().from(desktopAuth).where(eq(desktopAuth.state, state));
      expect(row!.tokenHash).toBeNull();
    }
  }));
test('a flow two browser sign-ins finished ends both sessions at its exchange', async () =>
  withData(async (data) => {
    const env = makeEnv(data);
    const flow = await setup(data, env);
    // The start link loaded twice: a second sign-in, and a second copy of the done page with its own token.
    const second = await seedSession(data, env, 'second@example.com');
    expect((await flow.app.request(`/v1/auth/desktop/done?state=${flow.state}`, { headers: second.headers }, env)).status).toBe(200);
    const exchanged = await flow.app.request('/v1/auth/desktop/exchange', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ state: flow.state, token: flow.token, verifier: flow.verifier }),
    }, env);
    expect(exchanged.status).toBe(200);
    const { token } = await exchanged.json() as { token: string };
    expect((await data.db.select({ token: session.token }).from(session)).map((row) => row.token)).toEqual([token]);
  }));
test('wrong verifier consumes the desktop row', async () =>
  withData(async (data) => {
    const env = makeEnv(data), flow = await setup(data, env);
    const exchange = (verifier: string) =>
      flow.app.request('/v1/auth/desktop/exchange', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ state: flow.state, token: flow.token, verifier }),
      }, env);
    expect((await exchange(b64(new Uint8Array(32)))).status).toBe(401);
    expect((await exchange(flow.verifier)).status).toBe(401);
  }));
test('expired desktop row is rejected and consumed', async () =>
  withData(async (data) => {
    const env = makeEnv(data), flow = await setup(data, env, undefined, true);
    const res = await flow.app.request('/v1/auth/desktop/exchange', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ state: flow.state, token: 'invalid', verifier: flow.verifier }),
    }, env);
    expect(res.status).toBe(401);
    const [row] = await data.db.select().from(desktopAuth).where(eq(desktopAuth.state, flow.state));
    expect(row.consumedAt).not.toBeNull();
  }));
test('desktop social start carries a state cookie accepted by Better Auth verification', () =>
  withData(async (data) => {
    const env = makeEnv(data);
    env.GOOGLE_CLIENT_ID = 'test-google-client';
    env.GOOGLE_CLIENT_SECRET = 'test-google-secret';
    env.GOOGLE_DISCOVERY_URL = discoveryURL;
    const app = createApp({ data: () => data });
    const state = crypto.randomUUID().replaceAll('-', '');
    const challenge = b64(crypto.getRandomValues(new Uint8Array(32)));
    const start = await app.request(`/v1/auth/desktop?provider=google&state=${state}&challenge=${challenge}`, {}, env);
    expect(start.status).toBe(302);
    const cookie = start.headers.getSetCookie().find((value) => value.includes('.state='));
    expect(cookie).toBeDefined();
    const location = new URL(start.headers.get('Location')!);
    const oauthState = location.searchParams.get('state');
    expect(oauthState).toBeTruthy();
    const { getSignedCookie } = await import('hono/cookie');
    const packageEntry = import.meta.resolve('better-auth');
    const stateModule = await import(packageEntry.replace(/\/dist\/index\.mjs$/, '/dist/state.mjs')) as {
      parseGenericState: (ctx: unknown, state: string) => Promise<{
        callbackURL: string;
      }>;
    };
    const authContext = await createAuth(data, env).$context;
    const requestContext = {
      req: { raw: new Request(env.APP_ORIGIN, { headers: { Cookie: cookie!.split(';')[0]! } }) },
    };
    const parsed = await stateModule.parseGenericState({
      context: authContext,
      getSignedCookie: (name: string, secret: string) => getSignedCookie(requestContext as never, secret, name),
      setCookie: () => {
      },
    }, oauthState!);
    expect(parsed.callbackURL).toContain(`/v1/auth/desktop/done?state=${state}`);
  }));
test('a reloaded start link carries on; a reused state is a page, not JSON; done page is not cacheable', () =>
  withData(async (data) => {
    const env = makeEnv(data), app = createApp({ data: () => data });
    env.GOOGLE_CLIENT_ID = 'test-google-client';
    env.GOOGLE_CLIENT_SECRET = 'test-google-secret';
    env.GOOGLE_DISCOVERY_URL = discoveryURL;
    const state = crypto.randomUUID().replaceAll('-', '');
    const challenge = b64(crypto.getRandomValues(new Uint8Array(32)));
    const path = `/v1/auth/desktop?provider=google&state=${state}&challenge=${challenge}`;
    expect((await app.request(path, {}, env)).status).toBe(302);
    // The same link again (a reload, a browser opening it twice) still reaches Google.
    expect((await app.request(path, {}, env)).status).toBe(302);
    // Another challenge on that state is refused, with a page that says what to do.
    const other = b64(crypto.getRandomValues(new Uint8Array(32)));
    const duplicate = await app.request(`/v1/auth/desktop?provider=google&state=${state}&challenge=${other}`, {}, env);
    expect(duplicate.status).toBe(400);
    expect(duplicate.headers.get('Content-Type')).toContain('text/html');
    expect(await duplicate.text()).toContain('choose Continue with Google again');
    // Once used, the same link is refused too.
    await data.db.update(desktopAuth).set({ consumedAt: new Date() }).where(eq(desktopAuth.state, state));
    expect((await app.request(path, {}, env)).status).toBe(400);
    const doneState = crypto.randomUUID().replaceAll('-', '');
    await data.db.insert(desktopAuth).values({ state: doneState, challenge, expiresAt: new Date(Date.now() + 600000) });
    const browser = await seedSession(data, env);
    const done = await app.request(`/v1/auth/desktop/done?state=${doneState}`, { headers: browser.headers }, env);
    expect(done.status).toBe(200);
    expect(done.headers.get('Cache-Control')).toBe('no-store');
    expect(done.headers.get('Referrer-Policy')).toBe('no-referrer');
  }));

test('desktop handoff token is not written to application logs', () =>
  withData(async (data) => {
    const env = makeEnv(data);
    const calls: unknown[][] = [];
    const previous = console.log;
    console.log = (...args) => {
      calls.push(args);
    };
    let token: string;
    try {
      token = (await setup(data, env)).token;
    } finally {
      console.log = previous;
    }
    expect(token!).toBeTruthy();
    expect(JSON.stringify(calls)).not.toContain(token!);
  }));

test('a done page loaded twice: either copy\'s token signs the app in, once, and repeats are capped', () =>
  withData(async (data) => {
    const env = makeEnv(data);
    const first = await setup(data, env);
    // The browser loads the done page again: a second token for the same flow.
    const again = await first.app.request(`/v1/auth/desktop/done?state=${first.state}`, { headers: first.headers }, env);
    expect(again.status).toBe(200);
    const exchange = (token: string) => first.app.request('/v1/auth/desktop/exchange', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ state: first.state, token, verifier: first.verifier }),
    }, env);
    // The first copy's token still works, and the flow is then used up.
    expect((await exchange(first.token)).status).toBe(200);
    const [row] = await data.db.select().from(desktopAuth).where(eq(desktopAuth.state, first.state));
    expect(row!.consumedAt).not.toBeNull();
    expect((await first.app.request(`/v1/auth/desktop/done?state=${first.state}`, { headers: first.headers }, env)).status).toBe(401);
    // An unused flow takes a few loads at most.
    const capped = await setup(data, env);
    for (let i = 0; i < 2; i++) {
      expect((await capped.app.request(`/v1/auth/desktop/done?state=${capped.state}`, { headers: capped.headers }, env)).status).toBe(200);
    }
    expect((await capped.app.request(`/v1/auth/desktop/done?state=${capped.state}`, { headers: capped.headers }, env)).status).toBe(401);
  }));
