import { Hono, type Context } from 'hono';
import type { Env } from '../env';
import { billingState, lockBalance, repayExtra, spendingPeriod } from '../billing/ledger';
import { isForSale } from '../billing/plans';
import { checkoutUrl, extraUsageCheckoutUrl, portalUrl } from '../billing/checkout';
import { packForSale } from '../billing/packs';
import { creditUnit } from '../aero/pricing';
import { consume } from '../abuse';
import { icons, page } from '../page';
import { V2Error } from '../v2-error';
import { ownWorkspace } from '../access';

/** Reading the balance makes any repayment a settlement couldn't (plan credits free while extra usage paid for
    them), under the workspace's lock. Best effort: the read never fails for it. */
async function repayOnRead(data: Env['Variables']['data'], workspaceId: string, unit: number | null) {
  if (unit === null) return;
  await data.tx(async (tx) => {
    await lockBalance(tx, workspaceId);
    const current = await spendingPeriod(tx, workspaceId);
    if (current) await repayExtra(tx, workspaceId, current.period, unit);
  }).catch(error => console.error('billing: repay on read', (error as Error)?.name));
}

function signedIn(c: Context<Env>): string {
  const session = c.var.session;
  if (!session) throw new V2Error(401, 'unauthorized');
  return session.userId;
}

const payer = async (c: Context<Env>, userId: string) => ({ workspaceId: await ownWorkspace(c.var.data.db, userId, c.req.header('X-Powermove-Workspace')), userId });

async function limited(c: Context<Env>, userId: string) {
  const result = await consume(c.var.data.db, 'billing_user', userId);
  if (!result.ok) throw new V2Error(429, 'rate_limited', result.retryAfterSeconds);
}

export const billing = new Hono<Env>()
  .get('/', async (c) => {
    const { workspaceId } = await payer(c, signedIn(c));
    c.header('Cache-Control', 'no-store');
    await repayOnRead(c.var.data, workspaceId, creditUnit(c.env));
    return c.json({ ...await billingState(c.var.data.db, workspaceId, creditUnit(c.env)), extraUsagePack: packForSale(c.env) });
  })
  .post('/checkout', async (c) => {
    const userId = signedIn(c);
    const body = await c.req.json().catch(() => null) as { plan?: unknown } | null;
    if (!isForSale(body?.plan)) throw new V2Error(400, 'invalid_plan');
    await limited(c, userId);
    const url = await checkoutUrl(c.var.data, c.env, await payer(c, userId), body.plan, new URL(c.req.url).origin);
    return c.json({ url });
  })
  .post('/extra-usage/checkout', async (c) => {
    const userId = signedIn(c);
    await limited(c, userId);
    return c.json({ url: await extraUsageCheckoutUrl(c.var.data, c.env, await payer(c, userId), new URL(c.req.url).origin) });
  })
  .post('/portal', async (c) => {
    const userId = signedIn(c);
    await limited(c, userId);
    return c.json({ url: await portalUrl(c.var.data, c.env, await payer(c, userId), new URL(c.req.url).origin) });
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
