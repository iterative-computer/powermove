import { Hono, type Context } from 'hono';
import { and, eq, gt, sql } from 'drizzle-orm';
import { median, medianIdentity } from '@mediansh/agent-tools';
import type { Env } from '../env';
import { session as sessionTable, user, verification } from '../db/auth-schema';
import { createAuth } from '../auth';
import { joinNews } from '../newsletter';
import { clientIp, enforce, enforceVerify } from '../abuse';
import { medianConfig } from '../median/config';
import { base64url } from '../base64url';
import { constantTimeEqual } from '../constant-time';
import { escapeHtml, icons, page } from '../page';
import { rateAuth, requireSession } from './session';

/* Support (Median). The help center and Mallo's chat live on Median's site, support.trypowermove.com, which signs
   visitors in with their Powermove account ("Your app" sign-in). Routes:
   - /v1/median: Mallo's tools. Median connects it with the bearer key and calls it signed; anything else is 401.
   - POST /v1/support/ticket: the desktop app, with its bearer session, asks for a short-lived single-use ticket.
   - GET /v1/support/open#ticket=…: the app opens this in the browser (a fragment, so the ticket never reaches a log).
     Its page trades the ticket (POST /v1/support/open) for a support cookie on this origin, then goes to the site.
   - GET /v1/support/site?median_request=…: the site's sign-in route. It signs whoever this browser is (the app's
     support cookie, or a browser sign-in with Google or an email code) into the site: the cookie ends here, and the
     session a minute later. Nobody, and it offers the browser sign-in at /v1/support/sign-in.
   Every identity here comes from a ticket, a session or a code we verified: never from an id the browser sent. */

const TICKET_SECONDS = 120;
/** The app's support cookie: long enough to press Sign in on the site, used once. */
const VISIT_SECONDS = 30 * 60;
/** What is left of a browser sign-in once it has signed the site in: enough for a browser that loads the page twice. */
const SIGNED_IN_SECONDS = 60;
const VISIT_COOKIE = '__Host-pm-support';
const SITE = 'https://support.trypowermove.com';
const MEDIAN_REQUEST = /^[A-Za-z0-9._~-]{1,512}$/;

const random = () => base64url(crypto.getRandomValues(new Uint8Array(32)));
async function hashed(kind: 'support' | 'support-visit', secret: string): Promise<string> {
  return `${kind}:${base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(secret))))}`;
}
const siteOf = (env: CloudflareBindings) => env.SUPPORT_SITE_URL ?? SITE;

/** Whose sign-in a ticket or a visit comes from. It ends with that sign-in. */
interface From { userId: string; sessionId: string }
const keep = (c: Context<Env>, id: string, { userId, sessionId }: From, seconds: number) => c.var.data.db.insert(verification).values({ id, identifier: id, value: `${userId} ${sessionId}`, expiresAt: new Date(Date.now() + seconds * 1000) });
/** Deletes what was kept as it is read, only while unexpired: whose it is, once. */
async function take(c: Context<Env>, id: string): Promise<From | null> {
  const [row] = await c.var.data.db.delete(verification).where(and(eq(verification.id, id), gt(verification.expiresAt, new Date())))
    .returning({ value: verification.value });
  const [userId, sessionId] = row?.value.split(' ') ?? [];
  if (!userId || !sessionId) return null;
  const [there] = await c.var.data.db.select({ userId: sessionTable.userId, sessionId: sessionTable.id }).from(sessionTable)
    .where(and(eq(sessionTable.id, sessionId), eq(sessionTable.userId, userId), gt(sessionTable.expiresAt, new Date()))).limit(1);
  return there ?? null;
}

/** The person the site signs in: id, email and name from our own user row. */
async function person(c: Context<Env>, userId: string) {
  const [account] = await c.var.data.db.select({ id: user.id, name: user.name, email: user.email }).from(user).where(eq(user.id, userId)).limit(1);
  if (!account) return null;
  return { id: account.id, name: account.name, email: account.email };
}

function cookieOf(c: Context<Env>, name: string): string | null {
  for (const part of (c.req.header('Cookie') ?? '').split(';')) {
    const [key, ...value] = part.trim().split('=');
    if (key === name) return value.join('=') || null;
  }
  return null;
}
const visitCookie = (value: string, maxAge: number) => `${VISIT_COOKIE}=${value}; Path=/; Max-Age=${maxAge}; HttpOnly; Secure; SameSite=Lax`;

/** Who this browser is: the app's support cookie, else a browser session from signing in on this origin. The cookie is
    used up here (`spent` takes it out of the browser); the session ends a minute after its first use, and using it
    again never puts that off. The cookie session alone: a bearer header never stands in for it. */
async function browserUser(c: Context<Env>): Promise<{ userId: string; spent?: string } | null> {
  const visit = cookieOf(c, VISIT_COOKIE);
  if (visit && /^[A-Za-z0-9_-]{43}$/.test(visit)) {
    const from = await take(c, await hashed('support-visit', visit));
    if (from) return { userId: from.userId, spent: visitCookie('', 0) };
  }
  const cookie = c.req.header('Cookie');
  if (!cookie) return null;
  // Reading a session this close to its end would renew it for its full length.
  const browser = await createAuth(c.var.data, c.env).api.getSession({ headers: new Headers({ cookie }), query: { disableRefresh: true } }).catch(() => null);
  if (!browser) return null;
  const end = new Date(Date.now() + SIGNED_IN_SECONDS * 1000).toISOString();
  await c.var.data.db.update(sessionTable).set({ expiresAt: sql`least(${sessionTable.expiresAt}, ${end}::timestamptz)` }).where(eq(sessionTable.id, browser.session.id));
  return { userId: browser.user.id };
}

/** A same-origin POST from our own pages (fetch always sends Origin): no other site can sign a browser in. */
function sameOrigin(c: Context<Env>): boolean {
  return c.req.header('Origin') === new URL(c.env.APP_ORIGIN).origin;
}

/** The site's sign-in route URL a browser sign-in returns to, or null for anything else (no open redirect). */
function returnOf(c: Context<Env>, value: string | undefined): string | null {
  if (!value) return null;
  try {
    const url = new URL(value);
    const request = url.searchParams.get('median_request');
    const origin = new URL(c.env.APP_ORIGIN).origin;
    if (url.origin !== origin || url.pathname !== '/v1/support/site' || [...url.searchParams.keys()].length !== 1 || !request || !MEDIAN_REQUEST.test(request)) return null;
    return `${origin}/v1/support/site?median_request=${encodeURIComponent(request)}`;
  } catch {
    return null;
  }
}

function browserPage(c: Context<Env>, nonce: string, csp: string) {
  c.header('Content-Security-Policy', csp);
  c.header('Cache-Control', 'no-store');
  c.header('Referrer-Policy', 'no-referrer');
  c.header('X-Frame-Options', 'DENY');
  return nonce;
}

const signInStyle = `
.stack{display:flex;flex-direction:column;gap:8px;width:100%;margin-top:24px}
.stack .button{margin-top:0;width:100%;border:0;font:inherit;font-weight:500;cursor:default}
.foot a{color:var(--tx-2);text-underline-offset:3px}
#status:empty{display:none}
.or+.stack{margin-top:0}
.button.quiet{background:transparent;color:var(--tx);box-shadow:inset 0 0 0 1px var(--line)}
.button.quiet:hover{background:var(--line)}
.button[disabled]{opacity:.5;pointer-events:none}
.or{display:flex;align-items:center;gap:12px;width:100%;margin:16px 0;color:var(--tx-3);font-size:12px}
.or::before,.or::after{content:"";flex:1;height:1px;background:var(--line)}
input{width:100%;min-height:40px;padding:0 12px;border:0;border-radius:6px;background:var(--bg);color:var(--tx);font:inherit;box-shadow:inset 0 0 0 1px var(--line)}
input:focus-visible{outline:0;box-shadow:inset 0 0 0 1px var(--tx-3)}
#status{min-height:21px}
#status[data-tone=danger]{color:var(--danger)}
#widget{display:flex;justify-content:center}
`;

export const support = new Hono<Env>()
  .post('/ticket', async (c) => {
    const session = requireSession(c);
    await enforce(c, 'support_ticket_user', session.userId);
    const ticket = random();
    const id = await hashed('support', ticket);
    await keep(c, id, { userId: session.userId, sessionId: session.id }, TICKET_SECONDS);
    c.header('Cache-Control', 'no-store');
    return c.json({ ticket, expiresIn: TICKET_SECONDS });
  })
  .get('/open', (c) => {
    const nonce = browserPage(c, crypto.randomUUID(), '');
    c.header('Content-Security-Policy', `default-src 'none'; script-src 'nonce-${nonce}'; style-src 'nonce-${nonce}'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`);
    const site = JSON.stringify(`${siteOf(c.env)}/support`);
    return c.html(page({
      title: 'Opening support',
      nonce,
      body: `<div class="badge">${icons.spinner}</div><h1>Opening support</h1><p>Taking you to Powermove support.</p><script nonce="${nonce}">
const site=${site};const match=location.hash.match(/^#ticket=([A-Za-z0-9_-]{43})$/);history.replaceState(null,'',location.pathname);
(match?fetch('/v1/support/open',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({ticket:match[1]})}).catch(()=>null):Promise.resolve()).then(()=>location.replace(site));
</script>`,
    }));
  })
  .post('/open', async (c) => {
    c.header('Cache-Control', 'no-store');
    if (!sameOrigin(c)) return c.json({ error: 'forbidden' }, 403);
    await enforce(c, 'support_site_ip', clientIp(c));
    const body = await c.req.json().catch(() => null) as { ticket?: unknown } | null;
    const ticket = body?.ticket;
    const from = typeof ticket === 'string' && /^[A-Za-z0-9_-]{43}$/.test(ticket) ? await take(c, await hashed('support', ticket)) : null;
    if (!from) return c.json({ signedIn: false });
    const visit = random();
    const id = await hashed('support-visit', visit);
    await keep(c, id, from, VISIT_SECONDS);
    c.header('Set-Cookie', visitCookie(visit, VISIT_SECONDS));
    return c.json({ signedIn: true });
  })
  .get('/site', async (c) => {
    const request = c.req.query('median_request');
    if (!request || !MEDIAN_REQUEST.test(request)) return c.json({ error: 'not_found' }, 404);
    await enforce(c, 'support_site_ip', clientIp(c));
    let spent: string | undefined;
    const answer = await medianIdentity(async () => {
      const found = await browserUser(c);
      if (!found) return null;
      spent = found.spent;
      return await person(c, found.userId);
    }, {
      key: c.env.MEDIAN_KEY,
      signIn: (returnTo) => `/v1/support/sign-in?return=${encodeURIComponent(returnTo)}`,
    }).GET(c.req.raw);
    const headers = new Headers(answer.headers);
    headers.set('Referrer-Policy', 'no-referrer');
    if (spent) headers.append('Set-Cookie', spent);
    return new Response(answer.body, { status: answer.status, headers });
  })
  .get('/sign-in', (c) => {
    const back = returnOf(c, c.req.query('return'));
    const nonce = browserPage(c, crypto.randomUUID(), '');
    c.header('Content-Security-Policy', `default-src 'none'; script-src 'nonce-${nonce}' https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; connect-src 'self'; style-src 'nonce-${nonce}'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`);
    const site = `${siteOf(c.env)}/support`;
    if (!back) {
      return c.html(page({
        title: 'Sign-in didn’t finish', nonce,
        body: `<div class="badge" data-tone="danger">${icons.alert}</div><h1>Sign-in didn’t finish</h1><p>This sign-in link has expired. Go back to support and press Sign in again.</p><a class="button" href="${escapeHtml(site)}">Back to support</a>`,
      }), 400);
    }
    const google = `/v1/support/google?return=${encodeURIComponent(back)}`;
    // The page's human check carries the ticket's hash as its cData, which /v1/human/verify requires of every check.
    const config = JSON.stringify({ back, sitekey: c.env.TURNSTILE_SITE_KEY ?? null }).replaceAll('<', '\\u003c');
    return c.html(page({
      title: 'Sign in to support', nonce,
      head: `<style nonce="${nonce}">${signInStyle}</style>`,
      body: `<h1>Sign in to support</h1><p>Use your Powermove account, so Mallo can see your plan and billing.</p>
<div class="stack"><a class="button" href="${escapeHtml(google)}">Continue with Google</a></div>
<div class="or" role="separator">or</div>
<div class="stack" id="email-step"><input id="email" type="email" autocomplete="email" placeholder="Email address" aria-label="Email address" required><button class="button quiet" id="send" type="button">Email me a code</button></div>
<div class="stack" id="code-step" hidden><input id="code" inputmode="numeric" autocomplete="one-time-code" maxlength="6" placeholder="6-digit code" aria-label="Code"><button class="button" id="verify" type="button">Sign in</button></div>
<div id="widget"></div><p id="status" role="status" aria-live="polite"></p>
<script nonce="${nonce}">
const config=${config};const $=(id)=>document.getElementById(id);let clearance=null;
function say(text,tone){$('status').textContent=text;$('status').dataset.tone=tone||'';}
async function post(path,body,extra){const response=await fetch(path,{method:'POST',headers:{'Content-Type':'application/json',...(extra||{})},body:JSON.stringify(body)});return{response,body:await response.json().catch(()=>({}))};}
async function human(ticket){const digest=new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(ticket)));
const cData=btoa(String.fromCharCode(...digest)).replaceAll('+','-').replaceAll('/','_').replaceAll('=','');
return new Promise((resolve,reject)=>{const render=()=>turnstile.render('#widget',{sitekey:config.sitekey,action:'email_send',cData,appearance:'interaction-only',
'error-callback':()=>{reject();return true;},'expired-callback':reject,'timeout-callback':reject,
callback:async(token)=>{try{if(!(await post('/v1/human/verify',{ticket,token})).response.ok)throw Error();const answer=await post('/v1/human/result',{ticket});if(!answer.body.clearance)throw Error();$('widget').innerHTML='';resolve(answer.body.clearance);}catch{reject();}}});
if(window.turnstile)return render();const script=document.createElement('script');script.src='https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';script.nonce=${JSON.stringify(nonce)};script.onload=render;script.onerror=reject;document.head.append(script);});}
async function send(){const email=$('email').value.trim();if(!email){say('Enter your email address.','danger');return;}$('send').disabled=true;say('Sending a code…');
try{let answer=await post('/v1/auth/email/send',{email},clearance?{'X-Powermove-Human':clearance}:{});
if(answer.body.error==='human_verification_required'&&config.sitekey){say('A quick check first.');clearance=await human(answer.body.ticket);answer=await post('/v1/auth/email/send',{email},{'X-Powermove-Human':clearance});}
if(!answer.response.ok)throw Error(answer.body.detail||'');$('email-step').hidden=true;$('code-step').hidden=false;$('code').focus();say('We sent a code to '+email+'.');}
catch(error){say((error&&error.message)||'Couldn’t send the code. Try again.','danger');}finally{$('send').disabled=false;}}
async function verify(){const otp=$('code').value.trim();$('verify').disabled=true;say('Signing in…');
try{const answer=await post('/v1/support/email',{email:$('email').value.trim(),otp});if(!answer.response.ok)throw Error(answer.body.detail||'');location.replace(config.back);}
catch(error){say((error&&error.message)||'Couldn’t verify the code. Try again.','danger');$('verify').disabled=false;}}
$('send').addEventListener('click',send);$('verify').addEventListener('click',verify);
$('email').addEventListener('keydown',(e)=>{if(e.key==='Enter')send();});$('code').addEventListener('keydown',(e)=>{if(e.key==='Enter')verify();});
</script>`,
      foot: `We’ll email you about updates. Unsubscribe anytime.<br>In Powermove, Help ▸ Contact Support… signs you in for you. <a href="${escapeHtml(site)}">Continue without signing in</a>`,
    }));
  })
  .get('/google', async (c) => {
    const back = returnOf(c, c.req.query('return'));
    if (!back) return c.redirect(`${siteOf(c.env)}/support`);
    await rateAuth(c);
    await enforce(c, 'auth_start_ip', clientIp(c));
    const result = await createAuth(c.var.data, c.env).api.signInSocial({
      body: { provider: 'google', callbackURL: back },
      headers: c.req.raw.headers,
      returnHeaders: true,
    }).catch(() => null);
    if (!result?.response.url) return c.redirect(`/v1/support/sign-in?return=${encodeURIComponent(back)}`);
    const redirect = c.redirect(result.response.url);
    for (const cookie of result.headers?.getSetCookie() ?? []) redirect.headers.append('set-cookie', cookie);
    redirect.headers.set('Cache-Control', 'no-store');
    return redirect;
  })
  .post('/email', async (c) => {
    c.header('Cache-Control', 'no-store');
    if (!sameOrigin(c)) return c.json({ error: 'forbidden' }, 403);
    const body = await c.req.json().catch(() => null) as { email?: unknown; otp?: unknown } | null;
    const email = typeof body?.email === 'string' ? body.email.trim().toLowerCase() : '';
    const otp = typeof body?.otp === 'string' ? body.otp.trim() : '';
    if (!email || email.length > 320 || !/^\d{6}$/.test(otp)) return c.json({ error: 'bad_request', detail: "Couldn't verify the code. Try again." }, 400);
    await rateAuth(c);
    await enforceVerify(c, email);
    const result = await createAuth(c.var.data, c.env, { joined: joinNews(c) }).api.signInEmailOTP({ body: { email, otp }, headers: new Headers(), returnHeaders: true }).catch(() => null);
    if (!result) return c.json({ error: 'bad_request', detail: "Couldn't verify the code. Try again." }, 400);
    for (const cookie of result.headers?.getSetCookie() ?? []) c.header('Set-Cookie', cookie, { append: true });
    return c.json({ ok: true });
  });

/** One handler per request: the Worker hands its env and connection to each call. Median signs its tool calls and its
    reads of the manifest. A read without a signature is someone offering the key to connect the route: those have a
    budget per caller, and the offered key is compared here in constant time, so one that is not the key never reaches
    the library's own comparison. */
export const medianTools = new Hono<Env>().on(['GET', 'POST'], '/', async (c) => {
  const routes = median(medianConfig(c.var.data, c.env, new URL(c.req.url).origin), { key: c.env.MEDIAN_KEY, url: c.env.MEDIAN_TOOLS_URL });
  if (c.req.method === 'POST') return routes.POST(c.req.raw);
  const request = new Request(c.req.raw);
  if (!request.headers.has('median-signature') && !request.headers.has('portal-signature')) {
    c.header('Cache-Control', 'private, no-store');
    await enforce(c, 'median_connect_ip', clientIp(c));
  }
  const offered = request.headers.get('Authorization')?.match(/^Bearer\s+(.+)$/i)?.[1];
  if (offered !== undefined && !constantTimeEqual(offered, c.env.MEDIAN_KEY ?? '')) request.headers.delete('Authorization');
  return routes.GET(request);
});
