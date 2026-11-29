import { expect, test } from 'bun:test';
import { and, eq } from 'drizzle-orm';
import { medianSecret, publicKeyFromMedianKey, signMedianUser } from '@mediansh/agent-tools';
import { withData } from './db';
import { seedSession } from './helpers';
import { type Stack, stack, subscribe } from './billing-helpers';
import { verification } from '../src/db/auth-schema';
import { aeroBlocks, moderationLog } from '../src/db/schema';

/* Support (Median): Mallo's tools route, and the desktop app's ticket hand-off to the website's widget. */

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
  resumeSubscription: 'medium', cancelSubscription: 'high', refundInvoice: 'high', aeroUsage: 'low', grantCredits: 'high', unblockAero: 'high',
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

test('account tools refuse without a verified visitor and read only that visitor’s account', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      for (const tool of ['accountStatus', 'billingHistory', 'aeroUsage', 'myExtensions', 'billingPortalLink', 'startCheckout', 'signOutEverywhere', 'cancelSubscription', 'grantCredits', 'unblockAero']) {
        const input = tool === 'grantCredits' ? { credits: 10, reason: 'goodwill' } : tool === 'cancelSubscription' ? { reason: 'other' } : {};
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

test('credits: goodwill only on a paid period, once per call, bounded; the review pause lifts once', async () =>
  withData(async (data) => {
    const s = await supported(data);
    try {
      expect((await call(s, 'grantCredits', { credits: 50, reason: 'failed_run' }, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: false, reason: 'no_active_period' });
      await subscribe(s);
      const id = crypto.randomUUID();
      const granted = (await call(s, 'grantCredits', { credits: 50, reason: 'failed_run' }, as(s), { toolCallId: id, approvedBy: 'Jude' })).result;
      expect(granted).toMatchObject({ known: true, ok: true, status: 'updated', balance: { included: 1050, used: 0, remaining: 1050 } });
      expect((await call(s, 'grantCredits', { credits: 50, reason: 'failed_run' }, as(s), { toolCallId: id, approvedBy: 'Jude' })).result).toMatchObject({ status: 'unchanged', balance: { included: 1050 } });
      expect((await call(s, 'grantCredits', { credits: 5000, reason: 'goodwill' }, as(s))).error?.code).toBe('execution_failed');
      expect((await call(s, 'grantCredits', { credits: 1.5, reason: 'goodwill' }, as(s))).error?.code).toBe('execution_failed');
      expect((await call(s, 'grantCredits', { credits: 5, reason: 'goodwill' }, as(s), { toolCallId: '' })).error?.code).toBe('execution_failed');
      expect((await call(s, 'accountStatus', {}, as(s))).result.credits).toEqual({ included: 1050, used: 0, remaining: 1050 });
      const usage = (await call(s, 'aeroUsage', {}, as(s))).result;
      expect(usage).toMatchObject({ known: true, plan: 'Aerolite', credits: { included: 1050 }, days: [], requests: [] });

      await data.db.insert(aeroBlocks).values({ userId: s.user.id, reason: 'spend over hold' });
      expect((await call(s, 'accountStatus', {}, as(s))).result.aeroPausedForReview).toBe(true);
      expect((await call(s, 'unblockAero', {}, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'updated' });
      expect((await call(s, 'unblockAero', {}, as(s), { approvedBy: 'Jude' })).result).toEqual({ known: true, ok: true, status: 'unchanged' });
      expect((await call(s, 'accountStatus', {}, as(s))).result.aeroPausedForReview).toBe(false);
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

test('the app’s support ticket: signed in only, single use, short-lived, and exchanged only from the website', async () =>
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
      const site = { origin: 'https://trypowermove.com', 'content-type': 'application/json' };
      const exchange = (ticket: string, headers: Record<string, string> = site) =>
        s.app.request('/v1/support/identity', { method: 'POST', headers, body: JSON.stringify({ ticket }) }, s.env);

      const { ticket, expiresIn } = await mint();
      expect(expiresIn).toBe(120);
      // Stored hashed: the ticket itself is nowhere in the database.
      const rows = await data.db.select().from(verification);
      expect(rows.some(row => row.id.includes(ticket) || row.value.includes(ticket))).toBe(false);

      const elsewhere = await exchange(ticket, { origin: 'https://evil.example', 'content-type': 'application/json' });
      expect(elsewhere.status).toBe(403);
      expect(elsewhere.headers.get('access-control-allow-origin')).toBeNull();
      const preflight = await s.app.request('/v1/support/identity', { method: 'OPTIONS', headers: { origin: 'https://trypowermove.com', 'access-control-request-method': 'POST' } }, s.env);
      expect(preflight.status).toBe(204);
      expect(preflight.headers.get('access-control-allow-origin')).toBe('https://trypowermove.com');

      const r = await exchange(ticket);
      expect(r.status).toBe(200);
      expect(r.headers.get('access-control-allow-origin')).toBe('https://trypowermove.com');
      expect(r.headers.get('cache-control')).toContain('no-store');
      const signed = await r.json() as { apiKey: string; user: { id: string; hash: string; email: string; name: string } };
      expect(signed.apiKey).toBe(publicKeyFromMedianKey(s.env.MEDIAN_KEY));
      expect(signed.user).toMatchObject({ id: s.user.id, email: 'jude@example.com', name: 'Jude' });
      expect(signed.user.hash).toBe(await signMedianUser(s.user.id, s.env.MEDIAN_KEY));

      // Used once: the same ticket again is an anonymous visitor.
      expect(await (await exchange(ticket)).json() as unknown).toEqual({ apiKey: signed.apiKey });
      expect(await (await exchange('not-a-ticket')).json() as unknown).toEqual({ apiKey: signed.apiKey });

      const late = await mint();
      await data.db.update(verification).set({ expiresAt: new Date(Date.now() - 1000) }).where(and(eq(verification.value, s.user.id)));
      expect(await (await exchange(late.ticket)).json() as unknown).toEqual({ apiKey: signed.apiKey });
    } finally { await s.stop(); }
  }));
