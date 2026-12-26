import { expect, spyOn, test } from 'bun:test';
import { and, eq, like, ne, sql } from 'drizzle-orm';
import { medianSecret, medianSiteSigningKey, publicKeyFromMedianKey } from '@mediansh/agent-tools';
import { setClock, withData } from './db';
import { seedSession } from './helpers';
import { type Stack, buyPack, checkout, invoiceOf, pay, selling, stack, subscribe, team, unheard } from './billing-helpers';
import { createAuth } from '../src/auth';
import { storageBalance } from '../src/billing/storage';
import { on } from './storage-fixture';
import { session as sessionTable, user, verification } from '../src/db/auth-schema';
import { aeroBlocks, moderationLog, workspaces } from '../src/db/schema';

/* Support (Median): Mallo's tools route, and signing people in to the help site (the app's ticket, or the browser). */

const hex = (bytes: number) => Array.from(crypto.getRandomValues(new Uint8Array(bytes)), b => b.toString(16).padStart(2, '0')).join('');
/** A well-formed Median key, made up for the test. */
const testKey = () => ['median', 'key', hex(16), hex(32)].join('_');

async function signature(key: string, body: string): Promise<string> {
  const secret = await medianSecret(key, 'tools');
  const hmac = await crypto.subtle.importKey('raw', new TextEncoder().encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const t = Date.now();
  const mac = new Uint8Array(await crypto.subtle.sign('HMAC', hmac, new TextEncoder().encode(`${t}.${body}`)));
  return `t=${t},v1=${Array.from(mac, b => b.toString(16).padStart(2, '0')).join('')}`;
}

type Visitor = { externalId?: string; verified?: boolean };
/** A tool call exactly as Median sends it: a signed POST. */
async function call(s: Stack, tool: string, input: Record<string, unknown> = {}, visitor: Visitor = {}, extra: { toolCallId?: string; approvedBy?: string } = {}) {
  await s.stripe.settled();
  const body = JSON.stringify({ tool, input, toolCallId: extra.toolCallId ?? crypto.randomUUID(), context: { conversationId: 'conv_test', visitor, ...(extra.approvedBy && { approvedBy: extra.approvedBy }) } });
  const r = await s.app.request('/v1/median', { method: 'POST', headers: { 'content-type': 'application/json', 'median-signature': await signature(s.env.MEDIAN_KEY!, body) }, body }, s.env);
  expect(r.status).toBe(200);
  expect(r.headers.get('cache-control')).toBe('private, no-store');
  return await r.json() as { result?: any; error?: { code: string; message: string } };
}
const as = (s: Stack, userId = s.user.id): Visitor => ({ externalId: userId, verified: true });

async function supported(data: Parameters<typeof stack>[0]) {
  const s = await stack(data);
  s.env.MEDIAN_KEY = testKey();
  s.env.MEDIAN_TOOLS_URL = 'https://cloud.trypowermove.com/v1/median';
  return s;
}

const TOOLS = {
  accountStatus: 'low', signOutEverywhere: 'medium', billingHistory: 'low', billingPortalLink: 'medium', startCheckout: 'medium',
  resumeSubscription: 'medium', cancelSubscription: 'high', refundInvoice: 'high', aeroUsage: 'low', grantCredits: 'high', adjustExtraUsage: 'high', resumeExtraUsage: 'high', unblockAero: 'high', keepFootageLonger: 'high',
  myExtensions: 'low', latestVersion: 'low',
};

test('the tools route: anonymous and wrong-key requests get 401 with no tool names; Median’s signed read gets the manifest', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      const attempts: RequestInit[] = [{ method: 'GET' }, { method: 'GET', headers: { authorization: `Bearer ${testKey()}` } }, { method: 'POST', body: '{"tool":"accountStatus"}' },
        { method: 'POST', body: '{"tool":"accountStatus"}', headers: { 'median-signature': await signature(testKey(), '{"tool":"accountStatus"}') } }];
      for (const init of attempts) {
        const r = await s.app.request('/v1/median', init, s.env);
        expect(r.status).toBe(401);
        expect(r.headers.get('cache-control')).toBe('private, no-store');
        const text = await r.text();
        for (const name of Object.keys(TOOLS)) expect(text).not.toContain(name);
      }
      const r = await s.app.request('/v1/median', { headers: { 'median-signature': await signature(s.env.MEDIAN_KEY!, '') } }, s.env);
      expect(r.status).toBe(200);
      expect(r.headers.get('cache-control')).toBe('private, no-store');
      const manifest = await r.json() as { tools: Array<{ name: string; risk: string; description: string }>; diagnostics: boolean };
      expect(Object.fromEntries(manifest.tools.map(t => [t.name, t.risk]))).toEqual(TOOLS);
      for (const t of manifest.tools) expect(t.description.length).toBeLessThanOrEqual(500);
      expect(manifest.diagnostics).toBe(true);
    } finally { await s.stop(); }
  }));

test('connecting the tools route: only the key connects, and reads without a signature have a budget per caller', async () =>
  withData(async (data) => {
    const s = await supported(data);
    const real = globalThis.fetch;
    // Median's own API, which a connect registers the route with: answered here, never called.
    const registered: Array<string | null> = [];
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      if (!String(input).endsWith('/tool-endpoints')) return real(input, init);
      registered.push(new Headers(init?.headers).get('authorization'));
      return Response.json({});
    }) as typeof fetch;
    try {
      const read = (headers: Record<string, string>, ip = '203.0.113.5') => s.app.request('/v1/median', { headers: { 'cf-connecting-ip': ip, ...headers } }, s.env);
      const key = s.env.MEDIAN_KEY!;
      // Keys that differ from the real one anywhere, or only in length, connect nothing.
      for (const wrong of [testKey(), `${key.slice(0, -1)}${key.endsWith('0') ? '1' : '0'}`, key.slice(0, -1), `${key}0`]) {
        expect((await read({ authorization: `Bearer ${wrong}` })).status).toBe(401);
      }
      expect(registered).toEqual([]);
      const connected = await read({ authorization: `Bearer ${key}` });
      expect(connected.status).toBe(200);
      expect(await connected.json() as unknown).toMatchObject({ connected: true, tools: Object.keys(TOOLS).length });
      expect(registered).toEqual([`Bearer ${key}`]);
      // Twenty unsigned reads an hour from one caller; then even the key waits.
      for (let i = 5; i < 20; i++) expect((await read({})).status).toBe(401);
      const limited = await read({ authorization: `Bearer ${key}` });
      expect(limited.status).toBe(429);
      expect(limited.headers.get('retry-after')).toBeTruthy();
      expect(limited.headers.get('cache-control')).toBe('private, no-store');
      expect(registered).toHaveLength(1);
      // Median's signed reads are not counted, and another caller has its own budget.
      expect((await read({ 'median-signature': await signature(key, '') })).status).toBe(200);
      expect((await read({}, '203.0.113.6')).status).toBe(401);
    } finally { globalThis.fetch = real; await s.stop(); }
  }));

test('account tools refuse without a verified visitor and read only that visitor’s account', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      for (const tool of ['accountStatus', 'billingHistory', 'aeroUsage', 'myExtensions', 'billingPortalLink', 'startCheckout', 'signOutEverywhere', 'cancelSubscription', 'grantCredits', 'adjustExtraUsage', 'keepFootageLonger', 'resumeExtraUsage', 'unblockAero']) {
        const input = tool === 'keepFootageLonger' ? { days: 3 } : tool === 'grantCredits' ? { credits: 10, reason: 'goodwill' } : tool === 'adjustExtraUsage' ? { credits: 10, reason: 'test' } : tool === 'resumeExtraUsage' ? { payments: 'all' } : tool === 'cancelSubscription' ? { reason: 'other' } : {};
        expect((await call(s, tool, input)).result).toEqual({ known: false });
        // An id the page claimed but nobody signed is no one.
        expect((await call(s, tool, input, { externalId: s.user.id, verified: false })).result).toEqual({ known: false });
      }
      expect((await call(s, 'refundInvoice', { invoiceId: 'in_x' })).result).toEqual({ known: false });
      const status = (await call(s, 'accountStatus', {}, as(s))).result;
      expect(status).toMatchObject({ known: true, email: 'jude@example.com', plan: 'Free', status: null, credits: { included: 0, used: 0, remaining: 0 }, signedInDevices: 1, aeroPausedForReview: false });
      expect((await call(s, 'billingHistory', {}, as(s))).result).toEqual({ known: true, hasBillingAccount: false, invoices: [] });
      expect((await call(s, 'billingPortalLink', {}, as(s))).result).toEqual({ known: true, ok: false, reason: 'no_billing_account' });
      expect((await call(s, 'myExtensions', {}, as(s))).result).toEqual({ known: true, handle: null, extensions: [] });
    } finally { await s.stop(); }
  }));

test('billing workflow: checkout, history, cancel at period end, resume, and a refund that revokes the period', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      const checkout = (await call(s, 'startCheckout', {}, as(s))).result;
      expect(checkout).toMatchObject({ known: true, ok: true, plan: 'aerolite' });
      expect(checkout.url).toStartWith(`${s.stripe.url}/checkout/`);
      await s.stripe.pay(checkout.url.split('/').at(-1));
      expect((await call(s, 'startCheckout', {}, as(s))).result).toEqual({ known: true, ok: false, reason: 'has_plan' });
      expect((await call(s, 'accountStatus', {}, as(s))).result).toMatchObject({ plan: 'Aerolite', status: 'active', cancelAtPeriodEnd: false, credits: { included: 1000, remaining: 1000 } });

      const history = (await call(s, 'billingHistory', {}, as(s))).result;
      expect(history.invoices).toHaveLength(1);
      const [invoice] = history.invoices;
      expect(invoice).toMatchObject({ amountPaid: 9.99, currency: 'usd', status: 'paid', reversed: null });
      expect(invoice.hostedInvoiceUrl).toContain(invoice.id);

      // Someone else asking about this invoice is told nothing.
      const other = await seedSession(data, s.env, 'other@example.com');
      expect((await call(s, 'refundInvoice', { invoiceId: invoice.id }, as(s, other.id), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: false, reason: 'not_found' });
      expect((await call(s, 'billingHistory', {}, as(s, other.id))).result).toEqual({ known: true, hasBillingAccount: false, invoices: [] });

      const cancelId = crypto.randomUUID();
      expect((await call(s, 'cancelSubscription', { reason: 'not_using' }, as(s), { toolCallId: cancelId, approvedBy: 'Jude' })).result).toMatchObject({ ok: true, status: 'updated', cancelAtPeriodEnd: true });
      expect((await call(s, 'cancelSubscription', { reason: 'not_using' }, as(s), { toolCallId: cancelId, approvedBy: 'Jude' })).result).toMatchObject({ ok: true, status: 'unchanged' });
      expect((await call(s, 'accountStatus', {}, as(s))).result).toMatchObject({ plan: 'Aerolite', status: 'active', cancelAtPeriodEnd: true });
      expect((await call(s, 'resumeSubscription', {}, as(s))).result).toMatchObject({ ok: true, status: 'updated', cancelAtPeriodEnd: false });
      expect((await call(s, 'accountStatus', {}, as(s))).result).toMatchObject({ cancelAtPeriodEnd: false });
      expect((await call(s, 'resumeSubscription', {}, as(s))).result).toMatchObject({ ok: true, status: 'unchanged' });

      const portal = (await call(s, 'billingPortalLink', {}, as(s))).result;
      expect(portal.url).toStartWith(`${s.stripe.url}/portal/`);

      expect((await call(s, 'refundInvoice', { invoiceId: invoice.id }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ ok: true, amount: 9.99, refundStatus: 'succeeded' });
      expect((await call(s, 'accountStatus', {}, as(s))).result).toMatchObject({ credits: { remaining: 0 } });
      expect((await call(s, 'refundInvoice', { invoiceId: invoice.id }, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: false, reason: 'already_reversed', how: 'charge.refunded' });
      expect((await call(s, 'billingHistory', {}, as(s))).result.invoices[0].reversed).toBe('charge.refunded');

      const log = await data.db.select({ action: moderationLog.action, actor: moderationLog.actor }).from(moderationLog).where(eq(moderationLog.userId, s.user.id));
      expect(log).toEqual([{ action: 'support_cancel_subscription', actor: 'median:Jude' }, { action: 'support_refund_invoice', actor: 'median:Jude' }]);
    } finally { await s.stop(); }
  }));

test('a plan about to become the smaller one can be ended by support too', async () =>
  withData(async (data) => selling(async () => {
    const s = await supported(data);
    try {
      await subscribe(s, 'aero');
      expect((await s.request('/v2/billing/plan', { json: { plan: 'aerolite' } })).status).toBe(200);
      expect((await call(s, 'cancelSubscription', { reason: 'other' }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ ok: true, status: 'updated', cancelAtPeriodEnd: true });
      expect((await call(s, 'accountStatus', {}, as(s))).result).toMatchObject({ plan: 'Aero', cancelAtPeriodEnd: true });
    } finally { await s.stop(); }
  })));

test('credits: goodwill is extra usage, once per call, bounded, in credits or dollars; the review pause lifts once', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      // Extra usage needs no plan to be granted: it waits on the account until there is one.
      expect((await call(s, 'grantCredits', { credits: 50, reason: 'failed_run' }, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'updated', credits: 50, extraUsage: { remaining: 50 } });
      expect((await call(s, 'accountStatus', {}, as(s))).result.extraUsage).toEqual({ remaining: 50, usable: false, paused: false, pausedFor: [], adjustments: [] });
      await subscribe(s);
      const id = crypto.randomUUID();
      const granted = (await call(s, 'grantCredits', { credits: 20_000, reason: 'failed_run' }, as(s), { toolCallId: id, approvedBy: 'Jude' })).result;
      expect(granted).toEqual({ known: true, ok: true, status: 'updated', credits: 20_000, extraUsage: { remaining: 20_050 } });
      expect((await call(s, 'grantCredits', { credits: 20_000, reason: 'failed_run' }, as(s), { toolCallId: id, approvedBy: 'Jude' })).result).toMatchObject({ status: 'unchanged', extraUsage: { remaining: 20_050 } });
      // Dollars at the extra usage price, whatever the internal credit cost: $2.50 is 250 credits.
      const fromDollars = 250;
      expect((await call(s, 'grantCredits', { dollars: 2.5, reason: 'goodwill' }, as(s))).result).toMatchObject({ status: 'updated', credits: fromDollars, extraUsage: { remaining: 20_050 + fromDollars } });
      for (const input of [{ credits: 20_001 }, { credits: 0 }, { credits: 1.5 }, { dollars: 1_000 }, { dollars: 0.001 }, { credits: 5, dollars: 1 }, {}]) {
        expect((await call(s, 'grantCredits', { ...input, reason: 'goodwill' }, as(s))).error?.code).toBe('execution_failed');
      }
      expect((await call(s, 'grantCredits', { credits: 5, reason: 'goodwill' }, as(s), { toolCallId: '' })).error?.code).toBe('execution_failed');
      // The plan's credits are untouched: goodwill is its own pool.
      const status = (await call(s, 'accountStatus', {}, as(s))).result;
      expect(status.credits).toEqual({ included: 1000, used: 0, remaining: 1000 });
      expect(status.extraUsage).toEqual({ remaining: 20_050 + fromDollars, usable: true, paused: false, pausedFor: [], adjustments: [] });
      const usage = (await call(s, 'aeroUsage', {}, as(s))).result;
      expect(usage).toMatchObject({ known: true, plan: 'Aerolite', credits: { included: 1000 }, extraUsage: { remaining: 20_050 + fromDollars, usable: true, paused: false }, days: [], requests: [] });

      await data.db.insert(aeroBlocks).values({ userId: s.user.id, reason: 'spend over hold' });
      expect((await call(s, 'accountStatus', {}, as(s))).result.aeroPausedForReview).toBe(true);
      expect((await call(s, 'unblockAero', {}, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'updated' });
      expect((await call(s, 'unblockAero', {}, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'unchanged' });
      expect((await call(s, 'accountStatus', {}, as(s))).result.aeroPausedForReview).toBe(false);
    } finally { await s.stop(); }
  }));

test('a refunded extra usage payment: accountStatus shows the pause and the payment; adjustExtraUsage settles it by hand, once per call, never below zero; resumeExtraUsage lifts it', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      await subscribe(s);
      const pack = await buyPack(s);
      await s.stripe.refundPayment(pack.sessionId);
      const paused = (await call(s, 'accountStatus', {}, as(s))).result.extraUsage;
      expect(paused).toMatchObject({ remaining: 1000, usable: false, paused: true, pausedFor: [{ payment: pack.paymentIntent, reason: 'charge.refunded' }] });
      // The teammate takes back the refunded, unspent pack.
      const id = crypto.randomUUID();
      const settle = { credits: -1000, reason: 'refund of an unspent $5 pack', cause: pack.paymentIntent };
      expect((await call(s, 'adjustExtraUsage', settle, as(s), { toolCallId: id, approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'updated', extraUsage: { remaining: 0 } });
      expect((await call(s, 'adjustExtraUsage', settle, as(s), { toolCallId: id, approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'unchanged', extraUsage: { remaining: 0 } });
      // Never below zero; whole, bounded, explained.
      expect((await call(s, 'adjustExtraUsage', { credits: -1, reason: 'more' }, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: false, reason: 'not_enough_extra_usage', extraUsage: { remaining: 0 } });
      for (const input of [{ credits: 0, reason: 'x' }, { credits: 1.5, reason: 'x' }, { credits: 20_001, reason: 'x' }, { credits: 5, reason: ' ' }]) {
        expect((await call(s, 'adjustExtraUsage', input, as(s))).error?.code).toBe('execution_failed');
      }
      expect((await call(s, 'adjustExtraUsage', { credits: 250, reason: 'goodwill after the refund' }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ status: 'updated', extraUsage: { remaining: 250 } });
      expect((await call(s, 'resumeExtraUsage', { payments: ' ' }, as(s))).error?.code).toBe('execution_failed');
      // Resume every pause open now (one call, its id kept).
      const resume = crypto.randomUUID();
      expect((await call(s, 'resumeExtraUsage', { payments: 'all' }, as(s), { toolCallId: resume, approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'updated', resumed: [pack.paymentIntent] });
      expect((await call(s, 'accountStatus', {}, as(s))).result.extraUsage).toMatchObject({ remaining: 250, usable: true, paused: false, pausedFor: [], adjustments: [{ payment: pack.paymentIntent, credits: -1000 }, { payment: null, credits: 250 }] });
      // A later refund pauses again; the earlier resume, sent again, never clears it.
      const second = await buyPack(s);
      await s.stripe.refundPayment(second.sessionId);
      expect((await call(s, 'resumeExtraUsage', { payments: 'all' }, as(s), { toolCallId: resume, approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'unchanged', resumed: [] });
      expect((await call(s, 'accountStatus', {}, as(s))).result.extraUsage).toMatchObject({ paused: true, pausedFor: [{ payment: second.paymentIntent, reason: 'charge.refunded' }] });
      // Naming another payment resumes nothing; naming this one resumes it.
      expect((await call(s, 'resumeExtraUsage', { payments: pack.paymentIntent }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ status: 'unchanged', resumed: [] });
      expect((await call(s, 'resumeExtraUsage', { payments: `${second.paymentIntent}` }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ status: 'updated', resumed: [second.paymentIntent] });
      expect((await call(s, 'accountStatus', {}, as(s))).result.extraUsage).toMatchObject({ paused: false, pausedFor: [] });
      const log = await data.db.select({ action: moderationLog.action }).from(moderationLog).where(eq(moderationLog.userId, s.user.id));
      expect(log.map(l => l.action)).toEqual(['support_adjust_extra_usage', 'support_adjust_extra_usage', 'support_resume_extra_usage', 'support_resume_extra_usage']);
    } finally { await s.stop(); }
  }));

test('signOutEverywhere ends every session of that account and no other', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      const other = await seedSession(data, s.env, 'other@example.com');
      expect((await call(s, 'signOutEverywhere', {}, as(s))).result).toEqual({ known: true, ok: true, status: 'updated', signedOut: 1, remaining: 0 });
      expect((await s.request('/v1/me', { method: 'GET' })).status).toBe(401);
      expect((await s.request('/v1/me', { method: 'GET' }, other.headers)).status).toBe(200);
      expect((await call(s, 'signOutEverywhere', {}, as(s))).result).toMatchObject({ status: 'unchanged', signedOut: 0 });
    } finally { await s.stop(); }
  }));

test('latestVersion reads the newest published Mac release, and says so when GitHub is unreachable', async () =>
  withData(async (data) => {
    const s = await supported(data);
    const real = globalThis.fetch;
    try {
      globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
        if (!String(input).startsWith('https://api.github.com/')) return real(input, init);
        return Response.json([
          { draft: true, prerelease: false, tag_name: 'v9.9.9', published_at: '2026-11-29T00:00:00Z', html_url: 'https://github.com/x/draft', assets: [{ name: 'Powermove-9.9.9-arm64.dmg', browser_download_url: 'https://example.com/draft.dmg' }] },
          { draft: false, prerelease: false, tag_name: 'v2.0.5', published_at: '2026-11-29T01:09:46Z', html_url: 'https://github.com/iterative-computer/powermove/releases/tag/v2.0.5', assets: [{ name: 'Powermove-2.0.5-arm64.dmg', browser_download_url: 'https://example.com/2.0.5.dmg' }] },
        ]);
      }) as typeof fetch;
      expect((await call(s, 'latestVersion')).result).toEqual({ available: true, version: '2.0.5', publishedAt: '2026-11-29T01:09:46Z', download: 'https://example.com/2.0.5.dmg', releaseNotes: 'https://github.com/iterative-computer/powermove/releases/tag/v2.0.5' });
      globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => String(input).startsWith('https://api.github.com/') ? new Response('rate limited', { status: 403 }) : real(input, init)) as typeof fetch;
      expect((await call(s, 'latestVersion')).result).toEqual({ available: false, releases: 'https://github.com/iterative-computer/powermove/releases' });
    } finally { globalThis.fetch = real; await s.stop(); }
  }));

/** The Median site token a sign-in redirect carries, checked against the key it must be signed with. */
async function siteToken(s: Stack, location: string | null, request: string) {
  const url = new URL(location!);
  expect(`${url.origin}${url.pathname}`).toBe('https://api.median.sh/sites/sign-in');
  const token = url.searchParams.get('token')!;
  const [header, claims, mac] = token.split('.');
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(await medianSiteSigningKey(s.env.MEDIAN_KEY!)), { name: 'HMAC', hash: 'SHA-256' }, false, ['verify']);
  expect(await crypto.subtle.verify('HMAC', key, Buffer.from(mac!, 'base64url'), new TextEncoder().encode(`${header}.${claims}`))).toBe(true);
  expect(JSON.parse(Buffer.from(header!, 'base64url').toString())).toMatchObject({ alg: 'HS256', kid: publicKeyFromMedianKey(s.env.MEDIAN_KEY!) });
  const body = JSON.parse(Buffer.from(claims!, 'base64url').toString());
  expect(body).toMatchObject({ aud: 'median-site', req: request });
  expect(body.exp - body.iat).toBeLessThanOrEqual(600);
  return body as { sub: string; email: string; name?: string };
}
const cookieFrom = (r: Response, name: string) => r.headers.getSetCookie().find(c => c.startsWith(`${name}=`))?.split(';')[0] ?? null;
const own = { origin: 'https://cloud.trypowermove.com', 'content-type': 'application/json' };

test('the app’s ticket signs this browser in to the help site once: same origin only, single use, short-lived', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      expect((await s.request('/v1/support/ticket', { method: 'POST', body: '{}' }, {})).status).toBe(401);
      const mint = async () => {
        const r = await s.request('/v1/support/ticket', { method: 'POST', body: '{}' });
        expect(r.status).toBe(200);
        expect(r.headers.get('cache-control')).toBe('no-store');
        return await r.json() as { ticket: string; expiresIn: number };
      };
      const open = (ticket: string, headers: Record<string, string> = own) =>
        s.app.request('/v1/support/open', { method: 'POST', headers, body: JSON.stringify({ ticket }) }, s.env);
      const site = (request: string, cookie?: string | null) =>
        s.app.request(`/v1/support/site?median_request=${request}`, { headers: cookie ? { cookie } : {} }, s.env);

      // The page the app opens carries no ticket in the URL a server sees, and goes on to the help site.
      const landing = await s.app.request('/v1/support/open', {}, s.env);
      expect(landing.status).toBe(200);
      expect(landing.headers.get('content-security-policy')).toContain("connect-src 'self'");
      expect(await landing.text()).toContain('"https://support.trypowermove.com/support"');

      await data.db.update(user).set({ image: 'https://pictures.example/jude' });
      const { ticket, expiresIn } = await mint();
      expect(expiresIn).toBe(120);
      // Stored hashed: the ticket itself is nowhere in the database.
      expect((await data.db.select().from(verification)).some(row => row.id.includes(ticket) || row.value.includes(ticket))).toBe(false);

      // Another site can't sign a browser in with a ticket (login CSRF), and doesn't use it up.
      expect((await open(ticket, { origin: 'https://evil.example', 'content-type': 'application/json' })).status).toBe(403);
      expect((await open(ticket, { 'content-type': 'application/json' })).status).toBe(403);

      const r = await open(ticket);
      expect(r.status).toBe(200);
      expect(await r.json() as unknown).toEqual({ signedIn: true });
      const raw = r.headers.getSetCookie().find(c => c.startsWith('__Host-pm-support='))!;
      for (const part of ['HttpOnly', 'Secure', 'SameSite=Lax', 'Path=/', 'Max-Age=1800']) expect(raw).toContain(part);
      const visit = cookieFrom(r, '__Host-pm-support');
      // Used once: the same ticket again signs nobody in.
      expect(await (await open(ticket)).json() as unknown).toEqual({ signedIn: false });
      expect(await (await open('not-a-ticket')).json() as unknown).toEqual({ signedIn: false });

      // The site's sign-in route signs that account in, and the cookie is spent.
      const signed = await site('req_one', visit);
      expect(signed.status).toBe(302);
      expect(signed.headers.get('cache-control')).toContain('no-store');
      expect(signed.headers.getSetCookie().some(c => c.startsWith('__Host-pm-support=;') && c.includes('Max-Age=0'))).toBe(true);
      const token = await siteToken(s, signed.headers.get('location'), 'req_one');
      expect(token).toMatchObject({ sub: s.user.id, email: 'jude@example.com', name: 'Jude' });
      expect(JSON.stringify(token)).not.toContain('pictures.example');

      // Spent, unknown, or nobody: the browser sign-in page, coming back to this same request.
      for (const cookie of [visit, '__Host-pm-support=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA', null]) {
        const nobody = await site('req_two', cookie);
        expect(nobody.status).toBe(302);
        const to = new URL(nobody.headers.get('location')!);
        expect(to.pathname).toBe('/v1/support/sign-in');
        expect(to.searchParams.get('return')).toEndWith('/v1/support/site?median_request=req_two');
      }
      // A bearer session is not a browser: it never signs the site in.
      expect(new URL((await s.app.request('/v1/support/site?median_request=req_three', { headers: s.user.headers }, s.env)).headers.get('location')!).pathname).toBe('/v1/support/sign-in');
      expect((await s.app.request('/v1/support/site', {}, s.env)).status).toBe(404);
      expect((await site('bad%20request')).status).toBe(404);

      const late = await mint();
      await data.db.update(verification).set({ expiresAt: new Date(Date.now() - 1000) }).where(like(verification.value, `${s.user.id} %`));
      expect(await (await open(late.ticket)).json() as unknown).toEqual({ signedIn: false });

      // It ends with the sign-in it came from, opened or not; another sign-in of theirs changes nothing.
      const { internalAdapter } = await createAuth(data, s.env).$context, other = await internalAdapter.createSession(s.user.id);
      const [unused, opened] = [(await mint()).ticket, cookieFrom(await open((await mint()).ticket), '__Host-pm-support')];
      await data.db.delete(sessionTable).where(and(eq(sessionTable.userId, s.user.id), ne(sessionTable.id, other!.id)));
      expect(await (await open(unused)).json() as unknown).toEqual({ signedIn: false });
      expect(new URL((await site('req_four', opened)).headers.get('location')!).pathname).toBe('/v1/support/sign-in');
    } finally { await s.stop(); }
  }));

test('browser sign-in for the help site: the page only returns to our own route, and an email code signs the browser in', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      const back = 'https://cloud.trypowermove.com/v1/support/site?median_request=req_email';
      for (const bad of ['https://evil.example/v1/support/site?median_request=x', 'https://cloud.trypowermove.com/v1/me?median_request=x',
        'https://cloud.trypowermove.com/v1/support/site?median_request=x&next=https://evil.example', 'javascript:alert(1)', '']) {
        const r = await s.app.request(`/v1/support/sign-in?return=${encodeURIComponent(bad)}`, {}, s.env);
        expect(r.status).toBe(400);
        expect(await r.text()).not.toContain('evil.example');
        const google = await s.app.request(`/v1/support/google?return=${encodeURIComponent(bad)}`, {}, s.env);
        expect(google.headers.get('location')).toBe('https://support.trypowermove.com/support');
      }
      const page = await s.app.request(`/v1/support/sign-in?return=${encodeURIComponent(back)}`, {}, s.env);
      expect(page.status).toBe(200);
      expect(page.headers.get('content-security-policy')).toContain("frame-ancestors 'none'");
      const html = await page.text();
      expect(html).toContain(`/v1/support/google?return=${encodeURIComponent(back)}`);
      expect(html).toContain('Email me a code');

      const email = 'mara@example.com';
      expect((await s.app.request('/v1/auth/email/send', { method: 'POST', headers: own, body: JSON.stringify({ email }) }, s.env)).status).toBe(200);
      const otp = (s.env.EMAIL as unknown as { outbox: Array<{ text: string }> }).outbox.at(-1)!.text.match(/\b\d{6}\b/)![0];
      const verify = (headers: Record<string, string>, code = otp) => s.app.request('/v1/support/email', { method: 'POST', headers, body: JSON.stringify({ email, otp: code }) }, s.env);
      expect((await verify({ origin: 'https://evil.example', 'content-type': 'application/json' })).status).toBe(403);
      expect((await verify(own, otp === '000000' ? '111111' : '000000')).status).toBe(400);
      const ok = await verify(own);
      expect(ok.status).toBe(200);
      const session = ok.headers.getSetCookie().find(c => c.includes('session_token='))!;
      expect(session).toContain('HttpOnly');
      const visit = (request: string) => s.app.request(`/v1/support/site?median_request=${request}`, { headers: { cookie: session.split(';')[0]! } }, s.env);
      const signed = await visit('req_email');
      expect(signed.status).toBe(302);
      const claims = await siteToken(s, signed.headers.get('location'), 'req_email');
      const [mara] = await data.db.select().from(user).where(eq(user.email, email));
      expect(claims).toMatchObject({ sub: mara!.id, email });
      // Signed in to the site: the browser session has a minute left.
      const ends = async () => (await data.db.select().from(sessionTable).where(eq(sessionTable.userId, mara!.id)))[0]?.expiresAt.getTime();
      const end = (await ends())!;
      expect(end - Date.now()).toBeGreaterThan(50_000);
      expect(end - Date.now()).toBeLessThanOrEqual(60_000);
      // A browser that loads the page twice is signed in both times, one load after the other or together; that
      // never puts the end off.
      await setClock(data, new Date(end - 5000));
      for (const again of [await visit('req_email'), ...await Promise.all([visit('req_email'), visit('req_email')])]) {
        expect(await siteToken(s, again.headers.get('location'), 'req_email')).toMatchObject({ sub: mara!.id, email });
      }
      expect(await ends()).toBe(end);
      // Past it, the browser signs in again.
      await setClock(data, new Date(end + 1000));
      const late = await visit('req_late');
      expect(new URL(late.headers.get('location')!).pathname).toBe('/v1/support/sign-in');
    } finally { await setClock(data); await s.stop(); }
  }));

test("a workspace's paused extra usage is the workspace's to settle, by an owner, and its payments by who pays", async () => selling(async () => withData(async (data) => {
  const s = await supported(data);
  try {
    const bo = await seedSession(data, s.env, 'bo@example.com'), cy = await seedSession(data, s.env, 'cy@example.com');
    const studio = await team(data, [[s.user, 'owner'], [bo, 'owner'], [cy, 'member']]);
    await subscribe(s);
    await buyPack(s);
    const { subscription } = await pay(s, await checkout(s, studio.as(s.user)));
    const pack = (await (await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' }, studio.as(s.user))).json() as { url: string }).url.split('/').at(-1)!;
    await s.stripe.pay(pack);
    const payment = s.stripe.state.sessions.get(pack)!.payment_intent as string;
    await s.stripe.refundPayment(pack, 100);

    const seen = async (userId: string) => (await call(s, 'accountStatus', {}, as(s, userId))).result;
    const mine = await seen(s.user.id);
    expect(mine.extraUsage).toMatchObject({ paused: false, remaining: 1000 });
    expect(mine.otherWorkspaces).toMatchObject([{ id: studio.id, name: 'Studio', role: 'owner', pays: true, plan: 'Aero', credits: { included: 2000 }, extraUsage: { paused: true, pausedFor: [{ payment }] } }]);
    expect((await seen(bo.id)).otherWorkspaces).toMatchObject([{ pays: false, extraUsage: { paused: true } }]);
    expect((await seen(cy.id)).otherWorkspaces).toEqual([{ id: studio.id, name: 'Studio', role: 'member', pays: false, plan: 'Aero', status: 'active' }]);

    // The team's, named; the person's own is not touched.
    const settle = { workspace: studio.id, credits: -1000, cause: payment, reason: 'refunded' };
    expect((await call(s, 'adjustExtraUsage', settle, as(s, bo.id), { approvedBy: 'Jude' })).result).toMatchObject({ ok: true, extraUsage: { remaining: 0 } });
    expect((await call(s, 'resumeExtraUsage', { workspace: studio.id, payments: 'all' }, as(s, bo.id), { approvedBy: 'Jude' })).result).toMatchObject({ ok: true, resumed: [payment] });
    expect((await call(s, 'grantCredits', { workspace: studio.id, credits: 50, reason: 'goodwill' }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ ok: true, extraUsage: { remaining: 50 } });
    expect((await call(s, 'aeroUsage', { workspace: studio.id }, as(s))).result).toMatchObject({ plan: 'Aero', extraUsage: { remaining: 50, paused: false } });
    expect(await seen(s.user.id)).toMatchObject({ plan: 'Aerolite', extraUsage: { remaining: 1000 }, otherWorkspaces: [{ extraUsage: { remaining: 50, paused: false } }] });

    // Its payments are the payer's.
    expect((await call(s, 'billingHistory', { workspace: studio.id }, as(s))).result.invoices).toMatchObject([{ id: invoiceOf(s, subscription), amountPaid: 19.99 }]);
    expect((await call(s, 'cancelSubscription', { workspace: studio.id, reason: 'other' }, as(s), { approvedBy: 'Jude' })).result).toMatchObject({ ok: true, cancelAtPeriodEnd: true });
    expect(await seen(s.user.id)).toMatchObject({ cancelAtPeriodEnd: false, otherWorkspaces: [{ cancelAtPeriodEnd: true }] });
    for (const [tool, input] of [['billingHistory', {}], ['cancelSubscription', { reason: 'other' }], ['resumeSubscription', {}], ['refundInvoice', { invoiceId: invoiceOf(s, subscription) }]] as const)
      expect((await call(s, tool, { workspace: studio.id, ...input }, as(s, bo.id), { approvedBy: 'Jude' })).error!.message).toContain('Another owner pays');
    // Nobody else's, whoever approves it: a member, a stranger's id, someone's own workspace.
    const [theirs] = await data.db.select({ id: workspaces.id }).from(workspaces).where(eq(workspaces.defaultOf, s.user.id));
    for (const [workspace, who] of [[studio.id, cy.id], [crypto.randomUUID(), bo.id], [theirs!.id, bo.id]] as const)
      for (const [tool, input] of [['adjustExtraUsage', { credits: 100, reason: 'x' }], ['resumeExtraUsage', { payments: 'all' }], ['grantCredits', { credits: 1, reason: 'goodwill' }], ['aeroUsage', {}], ['billingPortalLink', {}]] as const)
        expect((await call(s, tool, { workspace, ...input }, as(s, who), { approvedBy: 'Jude' })).error!.message).toContain('not a workspace they own');
  } finally { await s.stop(); }
})));

test("a workspace's storage: what it holds and owes, the unused part of a payment back, and more days before footage leaves", on(async (t, data) => {
  const { s, other } = t, error = spyOn(console, 'warn').mockImplementation(() => {});
  s.env.MEDIAN_KEY = testKey(); s.env.MEDIAN_TOOLS_URL = 'https://cloud.trypowermove.com/v1/median'; (s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '1';
  const team = async (who = s.user.id) => (await call(s, 'accountStatus', {}, as(s, who))).result.otherWorkspaces[0].storage, approved = { approvedBy: 'Jude' };
  const tool = async (name: string, input: object, who = s.user.id, more: object = approved) => (await call(s, name, { workspace: t.id, ...input }, as(s, who), more)).result;
  try {
    await t.limit(100);
    expect((await t.upload(300)).status).toBe(200);
    await data.db.execute(sql`delete from uploads`);
    const file = await t.footage(300), [payment] = await t.payments();
    expect(await team()).toMatchObject({ usedGb: 300, planGb: 250, extra: { limitGb: 100, storedGb: 50, balance: 5, waitingPayment: null }, footageLeaves: null });
    // 50 GB for 20 days came to 83 cents.
    await t.pass(20);
    expect((await tool('billingHistory', {})).invoices.map(({ id }: { id: string }) => id)).toContain(payment!.invoiceId);
    expect((await call(s, 'refundInvoice', { workspace: t.id, invoiceId: payment!.invoiceId }, as(s, other.id), approved)).error!.message).toContain('Another owner pays');
    const back = await tool('refundInvoice', { invoiceId: payment!.invoiceId });
    expect([back.ok, Math.round(back.amount * 10)]).toEqual([true, 42]);
    expect(await tool('refundInvoice', { invoiceId: payment!.invoiceId })).toMatchObject({ ok: false, reason: 'used_up' });
    expect(await tool('keepFootageLonger', { days: 5 })).toEqual({ known: true, ok: false, reason: 'nothing_leaving' });
    await t.pass(1);
    const leaves = async () => Math.round((Date.parse((await team(other.id)).footageLeaves.at) - Date.now()) / 86_400_000);
    expect(await team()).toMatchObject({ extra: { limitGb: 0, balance: 0 }, footageLeaves: { why: 'extra' } });
    expect(await leaves()).toBe(7);
    // Any owner may ask, once for each yes.
    const toolCallId = crypto.randomUUID();
    for (const status of ['updated', 'unchanged']) expect(await tool('keepFootageLonger', { days: 10 }, other.id, { ...approved, toolCallId })).toMatchObject({ ok: true, status });
    expect(await leaves()).toBe(17);
    await t.pass(8);
    expect([await leaves(), await t.fate(file)]).toEqual([9, 'stored']);
  } finally { error.mockRestore(); }
}));

test('support can give back what is left of storage once, whichever payments it is asked for, and however Stripe answers', on(async (t, data) => {
  const { s } = t, tool = async (invoiceId: string, more: object = {}) => call(s, 'refundInvoice', { workspace: t.id, invoiceId }, as(s), { approvedBy: 'Jude', ...more });
  s.env.MEDIAN_KEY = testKey(); s.env.MEDIAN_TOOLS_URL = 'https://cloud.trypowermove.com/v1/median';
  s.stripe.state.tax = 10;
  await t.limit(400); await t.upload(400); await t.upload(150); await data.db.execute(sql`delete from uploads`);
  await t.footage(550);
  await t.pass(10, { cron: false }); await t.run();
  const paid = await t.payments(), left = async () => Math.round(await storageBalance(data.db, t.id) / 1e7);
  expect(paid.length).toBeGreaterThan(1);
  const had = await left(), charges = [...s.stripe.state.charges.values()].filter(({ payment_intent }) => paid.some(({ invoiceId }) => s.stripe.state.invoices.get(invoiceId!)!.payment_intent === payment_intent)), given = () => charges.reduce((sum, { amount_refunded }) => sum + amount_refunded, 0);
  // Refused at first: nothing went, and nothing is lost.
  s.stripe.failRequests(/POST \/v1\/refunds/);
  const [first, ...rest] = paid.map(({ invoiceId }) => invoiceId!);
  await tool(first!);
  expect(given()).toBe(0);
  s.stripe.failRequests(null);
  // Nobody tells us of the refunds.
  await unheard(s, async () => { for (const invoice of [first!, first!, ...rest, ...rest]) await tool(invoice); });
  expect(Math.abs(given() - Math.round(had * 1.1))).toBeLessThanOrEqual(2);
  // Less than a cent of it can't be given back.
  expect(await left()).toBeLessThanOrEqual(1);
  for (const event of [...s.stripe.state.events]) await s.stripe.redeliver(event.id);
  expect(await left()).toBeLessThanOrEqual(1);
}), 30_000);
