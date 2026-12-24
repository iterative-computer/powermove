import { Hono, type Context } from 'hono';
import type { Env } from '../env';
import { billingState, lockBalance, repayExtra, spendingPeriod } from '../billing/ledger';
import { atPeriodEnd, moveUp, planQuote, quoted } from '../billing/change';
import { isForSale, isPlanId, type PlanId } from '../billing/plans';
import { checkoutUrl, extraUsageCheckoutUrl, portalUrl } from '../billing/checkout';
import { packForSale } from '../billing/packs';
import { extraStorage, monthlyCents, setStorageLimit } from '../billing/storage';
import { usage } from '../storage';
import { BillingStorage } from '@powermove/registry/wire';
import { creditUnit } from '../aero/pricing';
import { consume } from '../abuse';
import { icons, page } from '../page';
import { V2Error } from '../v2-error';
import { callerOf, requestWorkspace } from '../access';
import { requirePerson } from '../person';
import { canTeam } from '../billing/workspace-plan';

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

/** The caller, as an owner of the workspace the request is about: only owners pay for it. */
async function payer(c: Context<Env>, options?: { suspended: boolean }) {
  await limited(c, callerOf(c).userId);
  const member = await requestWorkspace(c, options);
  if (member.role !== 'owner') throw new V2Error(403, 'owners_only');
  return member;
}

async function limited(c: Context<Env>, userId: string) {
  const result = await consume(c.var.data.db, 'billing_user', userId);
  if (!result.ok) throw new V2Error(429, 'rate_limited', result.retryAfterSeconds);
}

/** The plan a workspace asks for: one it may have, or null for none. */
function nextPlan(body: { plan?: unknown } | null, personal: boolean): PlanId | null {
  if (body?.plan === null) return null;
  // A team needs a plan with teams in it.
  if (!isPlanId(body?.plan) || !personal && !canTeam(body.plan)) throw new V2Error(400, 'invalid_plan');
  return body.plan;
}

export const billing = new Hono<Env>()
  .get('/', async (c) => {
    const { workspaceId } = await requestWorkspace(c, { suspended: true });
    c.header('Cache-Control', 'no-store');
    await repayOnRead(c.var.data, workspaceId, creditUnit(c.env));
    return c.json({ ...await billingState(c.var.data.db, workspaceId, creditUnit(c.env)), extraUsagePack: packForSale(c.env) });
  })
  .post('/checkout', async (c) => {
    callerOf(c);
    const body = await c.req.json().catch(() => null) as { plan?: unknown } | null;
    if (!isForSale(body?.plan)) throw new V2Error(400, 'invalid_plan');
    const paying = await payer(c);
    nextPlan(body, paying.personal);
    const url = await checkoutUrl(c.var.data, c.env, paying, body.plan, new URL(c.req.url).origin);
    return c.json({ url });
  })
  // What changing the plan costs, and when it happens: `{ plan }`, null to end it.
  .post('/plan/quote', async (c) => {
    const body = await c.req.json().catch(() => null) as { plan?: unknown } | null, paying = await payer(c, { suspended: true });
    return c.json(await planQuote(c.var.data, c.env, paying, nextPlan(body, paying.personal)));
  })
  // Changes it. `{ plan, quote }` moves up now, for what the quote said, with a person's signature on that amount; without
  // a quote nothing is charged, and it happens when the period ends.
  .post('/plan', async (c) => {
    const body = await c.req.json().catch(() => null) as { plan?: unknown; quote?: string } | null, paying = await payer(c, { suspended: true }), plan = nextPlan(body, paying.personal);
    if (!plan || !body?.quote) { await atPeriodEnd(c.var.data, c.env, paying, plan); return c.json({ state: 'done' }); }
    const quote = await quoted(c.env, paying, plan, body.quote);
    await requirePerson(c, 'change_plan', { workspaceId: paying.workspaceId, plan, cents: String(quote.cents) });
    return c.json(await moveUp(c.var.data, c.env, paying, quote));
  })
  // How much the workspace may store past its plan: `{ limitBytes }`. More than now takes a person's signature on it, and on
  // what it costs a month when it is full.
  .post('/storage', async (c) => {
    const { limitBytes: bytes } = BillingStorage.Limit.Req.shape.body.parse(await c.req.json().catch(() => null)), paying = await payer(c), { workspaceId } = paying;
    await setStorageLimit(c.var.data, c.env, paying, bytes, () => requirePerson(c, 'raise_storage_limit', { workspaceId, bytes: String(bytes), cents: String(monthlyCents(bytes)) }));
    const { db } = c.var.data;
    return c.json(await extraStorage(db, c.env, workspaceId, paying.userId, (await usage(db, workspaceId)).used));
  })
  .post('/extra-usage/checkout', async (c) => {
    return c.json({ url: await extraUsageCheckoutUrl(c.var.data, c.env, await payer(c), new URL(c.req.url).origin) });
  })
  .post('/portal', async (c) => {
    return c.json({ url: await portalUrl(c.var.data, c.env, await payer(c, { suspended: true }), new URL(c.req.url).origin) });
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
