import { Hono, type Context } from 'hono';
import type { Env } from '../env';
import { billingState } from '../billing/ledger';
import { isForSale } from '../billing/plans';
import { checkoutUrl, extraUsageCheckoutUrl, portalUrl } from '../billing/checkout';
import { packById, packsForSale } from '../billing/packs';
import { creditUnit } from '../aero/pricing';
import { consume } from '../abuse';
import { icons, page } from '../page';
import { V2Error } from '../v2-error';

function signedIn(c: Context<Env>): string {
  const session = c.var.session;
  if (!session) throw new V2Error(401, 'unauthorized');
  return session.userId;
}

async function limited(c: Context<Env>, userId: string) {
  const result = await consume(c.var.data.db, 'billing_user', userId);
  if (!result.ok) throw new V2Error(429, 'rate_limited', result.retryAfterSeconds);
}

export const billing = new Hono<Env>()
  .get('/', async (c) => {
    const userId = signedIn(c);
    c.header('Cache-Control', 'no-store');
    return c.json({ ...await billingState(c.var.data.db, userId, creditUnit(c.env)), packs: packsForSale(c.env) });
  })
  .post('/checkout', async (c) => {
    const userId = signedIn(c);
    const body = await c.req.json().catch(() => null) as { plan?: unknown } | null;
    if (!isForSale(body?.plan)) throw new V2Error(400, 'invalid_plan');
    await limited(c, userId);
    const url = await checkoutUrl(c.var.data, c.env, userId, body.plan, new URL(c.req.url).origin);
    return c.json({ url });
  })
  .post('/extra-usage/checkout', async (c) => {
    const userId = signedIn(c);
    const body = await c.req.json().catch(() => null) as { pack?: unknown } | null;
    const pack = packById(c.env, body?.pack);
    if (!pack) throw new V2Error(400, 'invalid_pack');
    await limited(c, userId);
    return c.json({ url: await extraUsageCheckoutUrl(c.var.data, c.env, userId, pack, new URL(c.req.url).origin) });
  })
  .post('/portal', async (c) => {
    const userId = signedIn(c);
    await limited(c, userId);
    return c.json({ url: await portalUrl(c.var.data, c.env, userId, new URL(c.req.url).origin) });
  })
  .get('/return', (c) => {
    const raw = c.req.query('status');
    const status = raw === 'success' || raw === 'cancel' || raw === 'extra' ? raw : 'portal';
    const link = `powermove://billing/return?status=${status}`;
    const nonce = crypto.randomUUID();
    c.header('Content-Security-Policy', `default-src 'none'; style-src 'nonce-${nonce}'`);
    c.header('Cache-Control', 'no-store');
    c.header('Referrer-Policy', 'no-referrer');
    const [badge, title, text] = status === 'success'
      ? [`<div class="badge" data-tone="success">${icons.check}</div>`, 'You’re subscribed', 'Your plan is ready. You can return to Powermove.']
      : status === 'extra'
        ? [`<div class="badge" data-tone="success">${icons.check}</div>`, 'Extra usage purchased', 'Your credits show in Powermove in a moment. You can return to Powermove.']
      : status === 'cancel'
        ? [`<div class="badge">${icons.alert}</div>`, 'Checkout canceled', 'Nothing was charged. You can return to Powermove.']
        : [`<div class="badge" data-tone="success">${icons.check}</div>`, 'Billing updated', 'You can return to Powermove.'];
    return c.html(page({
      title,
      nonce,
      head: `<meta http-equiv="refresh" content="0;url=${link}">`,
      body: `${badge}<h1>${title}</h1><p>${text}</p><a class="button" href="${link}">Open Powermove</a>`,
      foot: 'You can close this tab once Powermove opens.',
    }));
  });
