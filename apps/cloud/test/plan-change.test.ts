import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { setClock, withData } from './db';
import { answer, billing, checkout, invoiceOf, later, pay, selling, signer, stack, state, subscribe, team, unheard, type Stack } from './billing-helpers';
import { seedSession } from './helpers';
import { creditLedger, subscriptions } from '../src/db/schema';
import type { Data } from '../src/db/client';
import { CREDIT_NANO_USD } from './pricing';

/** Moves the subscription's month `days` back, in Stripe and here, as if it had begun then. */
async function begun(s: Stack, data: Data, id: string, days: number) {
  const item = s.stripe.state.subscriptions.get(id)!.items.data[0], by = days * 86_400;
  item.current_period_start -= by; item.current_period_end -= by;
  const back = sql.raw(`- interval '${days} days'`);
  await data.db.execute(sql`update subscriptions set current_period_start = current_period_start ${back}, current_period_end = current_period_end ${back}, stripe_updated_at = stripe_updated_at ${back} where id = ${id}`);
  await data.db.execute(sql`update credit_ledger set period_start = period_start ${back}, period_end = period_end ${back} where subscription_id = ${id}`);
}
const quote = async (s: Stack, plan: string | null, headers = s.user.headers) => (await s.request('/v2/billing/plan/quote', { json: { plan } }, headers)).json() as any;
async function opened(data: Data) { const s = await stack(data); return { s, sign: await signer(s, data, s.user), subject: (cents: number, plan = 'aero') => ({ workspaceId: s.user.workspaceId!, plan, cents: String(cents) }) }; }

test('moving up takes effect now, for exactly the amount shown: a new period, its whole credits, and what was left of the old gone with it', () => withData(async (data) => selling(async () => {
  const { s, sign, subject } = await opened(data);
  try {
    const { subscriptionId } = await subscribe(s);
    s.stripe.state.tax = 10;
    await begun(s, data, subscriptionId, 10);
    const old = (await billing(s)).period;
    await data.db.insert(creditLedger).values({ workspaceId: s.user.workspaceId!, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: 'some', credits: 0, costNanoUsd: 300 * CREDIT_NANO_USD, periodStart: new Date(old.start), periodEnd: new Date(old.end) });
    expect((await billing(s)).credits.remaining).toBe(700);
    const shown = await quote(s, 'aero');
    // About twenty days of $9.99 back, on $19.99, and tax on the rest.
    expect(shown).toMatchObject({ plan: 'aero', when: 'now', monthlyCents: 1999, credits: 2000, storage: { used: 0, limit: 250e9 } });
    expect(shown.creditedCents).toBeGreaterThan(620); expect(shown.creditedCents).toBeLessThan(700);
    expect(shown.dueCents).toBe(1999 - shown.creditedCents + shown.taxCents);
    // Shown, nothing has happened. Without a person's yes to that amount, nothing does.
    expect((await billing(s)).plan.id).toBe('aerolite');
    expect(await answer(await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }))).toEqual([403, 'person_required']);
    expect(await answer(await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(shown.dueCents - 1)) }))).toEqual([403, 'person_required']);
    expect((await billing(s)).plan.id).toBe('aerolite');
    const r = await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(shown.dueCents)) });
    expect(await r.json()).toEqual({ state: 'done' } as never);
    const paid = s.stripe.state.invoices.get(invoiceOf(s, subscriptionId))!;
    expect(paid.amount_paid).toBe(shown.dueCents);
    const now = await billing(s);
    expect([now.plan.id, now.credits, new Date(now.period.start) > new Date(old.start)]).toEqual(['aero', { included: 2000, used: 0, remaining: 2000 }, true]);
    // The same yes again, or the same webhooks, change nothing.
    expect(await answer(await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(shown.dueCents)) }))).toEqual([409, 'changed']);
    for (const event of [...s.stripe.state.events].reverse()) expect(await s.stripe.redeliver(event.id)).toBe(200);
    expect(await billing(s)).toEqual(now);
    await later(); await s.stripe.renew(subscriptionId);
    expect((await billing(s)).credits.included).toBe(2000);
  } finally { await s.stop(); }
})));

test('an amount that is another one by now is not charged: it is shown again', () => withData(async (data) => selling(async () => {
  const { s, sign, subject } = await opened(data);
  try {
    const { subscriptionId } = await subscribe(s), invoices = s.stripe.state.invoices.size;
    const yes = async (shown: { dueCents: number; quote: string }) => s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(shown.dueCents)) });
    const shown = await quote(s, 'aero');
    await begun(s, data, subscriptionId, 1);
    expect(await answer(await yes(shown))).toEqual([409, 'changed']);
    expect([(await billing(s)).plan.id, s.stripe.state.invoices.size]).toEqual(['aerolite', invoices]);
    const again = await quote(s, 'aero');
    expect(again.dueCents).toBeGreaterThan(shown.dueCents);
    expect((await yes(again)).status).toBe(200);
    expect(s.stripe.state.invoices.get(invoiceOf(s, subscriptionId))!.amount_paid).toBe(again.dueCents);
  } finally { await s.stop(); }
})));

test('a payment that needs the bank changes nothing until it is made, and one given up leaves the old plan paid', () => withData(async (data) => selling(async () => {
  const { s, sign, subject } = await opened(data);
  try {
    const { subscriptionId, sessionId } = await subscribe(s), customer = s.stripe.state.sessions.get(sessionId)!.customer as string, before = await billing(s);
    const move = async () => { const shown = await quote(s, 'aero'); return (await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(shown.dueCents)) })).json() as any; };
    for (const card of ['asks', 'declines'] as const) {
      s.stripe.setCard(customer, card);
      const { state, url } = await move();
      expect([state, url]).toEqual(['confirm', expect.stringContaining('/invoice/')]);
      expect(await billing(s)).toEqual(before);
      await s.stripe.expireUpdate(subscriptionId);
      expect(await billing(s)).toEqual(before);
      // It may still host: its own month was paid.
      expect((await s.request(`/v2/workspaces/${s.user.workspaceId}/storage`)).status).toBe(200);
      expect((await (await s.request(`/v2/workspaces/${s.user.workspaceId}/storage`)).json() as any).limit).toBe(10e9);
      await later();
    }
    s.stripe.setCard(customer, 'asks');
    const { url } = await move();
    await s.stripe.payInvoice(url.split('/').at(-1));
    expect((await billing(s)).credits).toEqual({ included: 2000, used: 0, remaining: 2000 });
  } finally { await s.stop(); }
})));

test('moving down, and ending the plan, wait for the period; each undoes the other, and nothing is charged for either', () => withData(async (data) => selling(async () => {
  const { s, sign, subject } = await opened(data);
  try {
    const { subscriptionId } = await subscribe(s, 'aero'), invoices = s.stripe.state.invoices.size;
    const to = async (plan: string | null) => { expect(await (await s.request('/v2/billing/plan', { json: { plan } })).json()).toEqual({ state: 'done' } as never); const now = await billing(s); return [now.plan.id, now.nextPlan, now.cancelAtPeriodEnd, now.credits.included]; };
    expect(await quote(s, 'aerolite')).toMatchObject({ when: 'period_end', at: (await billing(s)).period.end, dueCents: 0, monthlyCents: 999, storage: { limit: 10e9 }, quote: null });
    expect(await to('aerolite')).toEqual(['aero', 'aerolite', false, 2000]);
    expect(await to(null)).toEqual(['aero', null, true, 2000]);
    expect(await to('aerolite')).toEqual(['aero', 'aerolite', false, 2000]);
    expect(await to('aero')).toEqual(['aero', null, false, 2000]);
    expect(await to('aerolite')).toEqual(['aero', 'aerolite', false, 2000]);
    expect(s.stripe.state.invoices.size).toBe(invoices);
    await later(); await s.stripe.renew(subscriptionId);
    const now = await billing(s);
    expect([now.plan.id, now.nextPlan, now.credits.included]).toEqual(['aerolite', null, 1000]);
    // Moving up takes a yes to an amount.
    expect(await answer(await s.request('/v2/billing/plan', { json: { plan: 'aero' } }))).toEqual([409, 'changed']);
    // Soon after it can be changed again: up, or to end.
    await setClock(data, new Date(Date.now() + 120_000));
    const shown = await quote(s, 'aero');
    expect(await (await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(shown.dueCents)) })).json()).toEqual({ state: 'done' } as never);
    expect((await billing(s)).credits.included).toBe(2000);
  } finally { await setClock(data); await s.stop(); }
})));

test('only the cardholder changes a plan; one without members needs them gone; one that failed to pay can only end', () => withData(async (data) => selling(async () => {
  const s = await stack(data);
  try {
    const other = await seedSession(data, s.env, 'other@example.com'), member = await seedSession(data, s.env, 'member@example.com');
    const studio = await team(data, [[s.user, 'owner'], [other, 'owner'], [member, 'member']]), { subscription } = await pay(s, await checkout(s, studio.as(s.user)));
    for (const path of ['/v2/billing/plan', '/v2/billing/plan/quote']) {
      const ask = async (plan: unknown, who: typeof other) => answer(await s.request(path, { json: { plan } }, studio.as(who)));
      expect(await ask(null, member)).toEqual([403, 'owners_only']);
      expect(await ask(null, other)).toEqual([403, 'not_cardholder']);
      expect(await ask('aerolite', s.user)).toEqual([409, 'has_members']);
      expect(await ask('gold', s.user)).toEqual([400, 'invalid_plan']);
      expect(await answer(await s.request(path, { json: { plan: null } }))).toEqual([409, 'plan_required']);
    }
    expect(s.stripe.state.subscriptions.get(subscription)!.cancel_at_period_end).toBe(false);
    await subscribe(s);
    const [own] = await data.db.select().from(subscriptions).where(eq(subscriptions.workspaceId, s.user.workspaceId!));
    await later(); await s.stripe.failRenewal(own!.id);
    expect(await answer(await s.request('/v2/billing/plan/quote', { json: { plan: 'aero' } }))).toEqual([409, 'payment_failed']);
    expect((await s.request('/v2/billing/plan', { json: { plan: null } })).status).toBe(200);
    expect((await state(s, s.user.headers)).cancelAtPeriodEnd).toBe(true);
  } finally { await s.stop(); }
})));

test('a change that fails leaves what was chosen before: an end stays an end, and a smaller plan a smaller plan', () => withData(async (data) => selling(async () => {
  const { s } = await opened(data);
  try {
    const { subscriptionId } = await subscribe(s, 'aero'), to = async (plan: string | null) => (await s.request('/v2/billing/plan', { json: { plan } })).status;
    const sub = () => s.stripe.state.subscriptions.get(subscriptionId)!, chosen = async () => { const now = await billing(s); return [now.nextPlan, now.cancelAtPeriodEnd, sub().cancel_at_period_end, sub().schedule ? s.stripe.state.schedules.get(sub().schedule)!.phases.length : 0]; };
    expect(await to(null)).toBe(200);
    for (const step of [/subscription_schedules$/, /subscription_schedules\/sub_sched_\w+$/]) {
      s.stripe.failRequests(step);
      expect(await to('aerolite')).toBeGreaterThanOrEqual(500);
      s.stripe.failRequests(null);
      expect(await chosen()).toEqual([null, true, true, 0]);
    }
    expect(await to('aerolite')).toBe(200);
    expect(await chosen()).toEqual(['aerolite', false, false, 2]);
    s.stripe.failRequests(/POST \/v1\/subscriptions\/sub_\w+$/);
    expect(await to(null)).toBeGreaterThanOrEqual(500);
    s.stripe.failRequests(null);
    expect(await chosen()).toEqual(['aerolite', false, false, 2]);
  } finally { await s.stop(); }
})), 60_000);

test('moving up in the last minute of a month brings the whole credits of the new plan', () => withData(async (data) => selling(async () => {
  const { s, sign, subject } = await opened(data);
  try {
    const { subscriptionId } = await subscribe(s), item = s.stripe.state.subscriptions.get(subscriptionId)!.items.data[0];
    await begun(s, data, subscriptionId, (item.current_period_end - Date.now() / 1000 - 60) / 86_400);
    const shown = await quote(s, 'aero');
    expect(shown).toMatchObject({ creditedCents: 0, dueCents: 1999 });
    expect(await (await s.request('/v2/billing/plan', { json: { plan: 'aero', quote: shown.quote } }, { ...s.user.headers, ...await sign('change_plan', subject(1999)) })).json()).toEqual({ state: 'done' } as never);
    expect((await billing(s)).credits).toEqual({ included: 2000, used: 0, remaining: 2000 });
  } finally { await s.stop(); }
})));

test('a page opened for one plan is not handed to someone who chose the other', () => withData(async (data) => selling(async () => {
  const s = await stack(data);
  try {
    const open = async (plan: string) => ((await (await s.request('/v2/billing/checkout', { json: { plan } })).json()) as { url: string }).url.split('/').at(-1)!;
    const aero = await open('aero'), lite = await open('aerolite');
    expect(await open('aerolite')).toBe(lite);
    expect([s.stripe.state.sessions.get(aero)!.status, s.stripe.state.prices.get(s.stripe.state.sessions.get(lite)!.line_items[0].price)!.lookup_key]).toEqual(['expired', 'powermove_aerolite_monthly']);
  } finally { await s.stop(); }
})));

test('a dispute heard of before the payment, and won, leaves the month its credits; so does one of a month paid twice', () => withData(async (data) => selling(async () => {
  const s = await stack(data);
  try {
    let id = '';
    await unheard(s, async () => { id = (await subscribe(s)).subscriptionId; });
    const event = (type: string) => s.stripe.state.events.find((event) => event.type === type)!.id;
    await s.stripe.redeliver(event('customer.subscription.created'));
    await s.stripe.dispute(invoiceOf(s, id));
    await s.stripe.redeliver(event('invoice.paid'));
    expect((await billing(s)).credits).toMatchObject({ included: 0, remaining: 0 });
    await s.stripe.closeDispute(invoiceOf(s, id), 'won');
    expect((await billing(s)).credits).toEqual({ included: 1000, used: 0, remaining: 1000 });
    // Two payments for one period, the later disputed: both halves are there again.
    const first = invoiceOf(s, id);
    await later(); await s.stripe.switchPlan(id, 'powermove_aero_monthly');
    expect((await billing(s)).credits.included).toBe(2000);
    await s.stripe.dispute(first);
    expect((await billing(s)).credits.included).toBe(0);
    await s.stripe.closeDispute(first, 'won');
    expect((await billing(s)).credits.included).toBe(2000);
  } finally { await s.stop(); }
})));
