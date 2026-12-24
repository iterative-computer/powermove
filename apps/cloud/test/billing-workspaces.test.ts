import { expect, test } from 'bun:test';
import { and, eq } from 'drizzle-orm';
import { withData } from './db';
import { billing, periodOf, priceId, stack, subscribe, type Stack } from './billing-helpers';
import { seedSession } from './helpers';
import { releaseCards } from '../src/billing/cardholder';
import { planById } from '../src/billing/plans';
import type { Data } from '../src/db/client';
import { creditLedger, stripeCustomers, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';

test('what is not AI is paid from the same credits, and is neither AI in the breakdown nor in AI\'s own limits', () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const period = await periodOf(data, s.user.id);
    const used = (id: string, credits: number, row: Partial<typeof creditLedger.$inferInsert>): typeof creditLedger.$inferInsert => ({ workspaceId: s.user.workspaceId, userId: s.user.id, kind: 'spend' as const, usage: 'inference', idempotencyKey: id, credits: 0, costNanoUsd: credits * CREDIT_NANO_USD, ...period, ...row });
    await data.db.insert(creditLedger).values([
      used('a', 10, { usage: 'inference', model: 'openai/gpt-6-luna' }), used('b', 5, { usage: 'transcription', model: 'transcribe/scribe-v3' }),
      used('c', 20, { usage: 'storage' }), used('d', 40, { usage: 'render' }),
      ...[1, 2, 3].map(i => used(`e${i}`, 0, { kind: 'hold', usage: 'render', holdNanoUsd: 1e6, holdExpiresAt: new Date(Date.now() + 60_000) })),
    ]);
    const state = await billing(s);
    expect(state.credits.used).toBe(75);
    expect(state.usage).toEqual({ inference: 10, transcription: 5 });
    // Three renders under way are not three requests under way, and what storage and render cost is no AI spend.
    const env = { ...s.env, AERO_GLOBAL_DAILY_USD: String((15 * CREDIT_NANO_USD) / 1e9 + 0.05) } as CloudflareBindings;
    s.calls.env = () => env;
    const r = await s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', max_tokens: 100, stream: true, messages: [{ role: 'user', content: 'hi' }] } });
    expect(r.status).toBe(200);
    await r.text();
  } finally { await s.stop(); }
}));

/** Aero as it will be once it is sold. */
async function selling(run: () => Promise<void>) {
  const aero = planById('aero');
  aero.forSale = true;
  try { await run(); } finally { aero.forSale = false; }
}

test('once Aero is sold its paid period grants its 2,000 credits, and switching to it tops the period up to them', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      expect((await billing(s)).credits.included).toBe(1000);
      await s.stripe.switchPlan(subscriptionId, 'powermove_aero_monthly');
      expect((await billing(s)).credits.included).toBe(2000);
      await new Promise(resolve => setTimeout(resolve, 1100));
      await s.stripe.renew(subscriptionId);
      expect((await billing(s)).credits).toEqual({ included: 2000, used: 0, remaining: 2000 });
    } finally { await s.stop(); }
  });
}));

type Person = Awaited<ReturnType<typeof seedSession>>;
const later = () => new Promise(resolve => setTimeout(resolve, 1100)); // Stripe's times are whole seconds
/** A team with these people, and requests as each of them that name it. */
async function team(data: Data, people: [Person, 'owner' | 'member'][]) {
  const [row] = await data.db.insert(workspaces).values({ name: 'Studio' }).returning();
  await data.db.insert(workspaceMembers).values(people.map(([person, role], i) => ({ workspaceId: row!.id, userId: person.id, role, createdAt: new Date(Date.now() + i) })));
  return { id: row!.id, as: (person: Person) => ({ ...person.headers, 'X-Powermove-Workspace': row!.id }) };
}
const answer = async (r: Response) => [r.status, (await r.json() as any).error?.code];
const checkout = (s: Stack, headers: Record<string, string>, plan = 'aero') => s.request('/v2/billing/checkout', { json: { plan } }, headers);
const portal = (s: Stack, headers: Record<string, string>) => s.request('/v2/billing/portal', { method: 'POST' }, headers);
const state = async (s: Stack, headers: Record<string, string>) => (await s.request('/v2/billing', {}, headers)).json() as any;
const chat = (s: Stack, headers: Record<string, string>, content = 'hi') => s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', stream: true, messages: [{ role: 'user', content }] } }, headers);
async function pay(s: Stack, r: Response) {
  if (r.status !== 200) throw new Error(`${r.status} ${await r.text()}`);
  const session = ((await r.json()) as { url: string }).url.split('/').at(-1)!;
  await s.stripe.pay(session);
  const { subscription, customer } = s.stripe.state.sessions.get(session)!;
  return { session, subscription: subscription as string, customer: customer as string };
}
const cards = (s: Stack, customer: string) => [...s.stripe.state.paymentMethods.values()].filter(card => card.customer === customer).length;
const invoiceOf = (s: Stack, subscription: string) => [...s.stripe.state.invoices.values()].filter(invoice => invoice.parent.subscription_details.subscription === subscription).at(-1)!.id as string;

test('one person keeps two paid workspaces through every webhook, and nothing that happens to one touches the other', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const studio = await team(data, [[s.user, 'owner']]), sides = { own: s.user.headers, team: studio.as(s.user) };
      const bought = { own: await pay(s, await checkout(s, sides.own, 'aerolite')), team: await pay(s, await checkout(s, sides.team)) };
      expect(bought.own.customer).not.toBe(bought.team.customer);
      const now = async () => ({ own: await state(s, sides.own), team: await state(s, sides.team) });
      const first = await now();
      expect([first.own.plan.id, first.own.credits.included, first.team.plan.id, first.team.credits.included]).toEqual(['aerolite', 1000, 'aero', 2000]);
      // Everything Stripe says about one, in turn, then about the other.
      for (const [side, other] of [['own', 'team'], ['team', 'own']] as const) {
        const { subscription, customer } = bought[side], was = (await now())[other], credits = first[side].credits.included;
        const then = async (what: () => Promise<unknown>, check: (state: any) => void) => { await what(); const after = await now(); check(after[side]); expect(after[other]).toEqual(was); };
        await then(async () => { const { session } = await pay(s, await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' }, sides[side])); expect((await now())[side].extra.remaining).toBe(1000); await s.stripe.disputePayment(session); }, (is) => expect(is.extra.paused).toBe(true));
        await then(() => s.stripe.setCancelAtPeriodEnd(subscription, true), (is) => expect(is.cancelAtPeriodEnd).toBe(true));
        await then(() => s.stripe.setCancelAtPeriodEnd(subscription, false), (is) => expect(is.cancelAtPeriodEnd).toBe(false));
        await later();
        await then(() => s.stripe.failRenewal(subscription), (is) => expect(is.status).toBe('past_due'));
        await then(() => s.stripe.renew(subscription), (is) => expect([is.status, is.credits.remaining]).toEqual(['active', credits]));
        await then(() => s.stripe.refund(invoiceOf(s, subscription)), (is) => expect(is.credits.included).toBe(0));
        await then(() => s.stripe.renew(subscription), (is) => expect(is.credits.included).toBe(credits));
        await then(() => s.stripe.voidInvoice(invoiceOf(s, subscription)), (is) => expect(is.credits.included).toBe(0));
        // A second subscription of the same workspace goes; the first, and the other workspace's, stay.
        await then(async () => {
          const r = await fetch(`${s.stripe.url}/v1/checkout/sessions`, { method: 'POST', headers: { authorization: 'Bearer sk_test_x', 'content-type': 'application/x-www-form-urlencoded' }, body: new URLSearchParams({ mode: 'subscription', customer, 'line_items[0][price]': priceId(s.stripe, 'powermove_aerolite_monthly'), 'line_items[0][quantity]': '1', success_url: 'https://x/s', cancel_url: 'https://x/c' }) });
          await s.stripe.pay(((await r.json()) as { id: string }).id);
          expect([...s.stripe.state.subscriptions.values()].filter(sub => sub.status === 'active').map(sub => sub.id).sort()).toEqual([bought.own.subscription, bought.team.subscription].sort());
        }, (is) => expect(is.status).toBe('active'));
        await then(() => s.stripe.renew(subscription), (is) => expect(is.credits.included).toBe(credits));
      }
      const [ledger, whole] = [await data.db.select().from(creditLedger), await now()];
      for (let round = 0; round < 2; round++) for (const event of s.stripe.state.events) expect(await s.stripe.redeliver(event.id)).toBe(200);
      expect([await data.db.select().from(creditLedger), await now()]).toEqual([ledger, whole]);
      await s.stripe.end(bought.own.subscription);
      expect([(await now()).own.status, (await now()).team]).toEqual(['canceled', whole.team]);
    } finally { await s.stop(); }
  });
}), 60_000);

test('a team is bought a plan by its owners only, one with teams in it, once that is sold; whoever buys holds the card', () => withData(async (data) => {
  const s = await stack(data);
  try {
    const [cofounder, member, stranger] = [await seedSession(data, s.env, 'co@example.com'), await seedSession(data, s.env, 'member@example.com'), await seedSession(data, s.env, 'stranger@example.com')];
    const studio = await team(data, [[s.user, 'owner'], [cofounder, 'owner'], [member, 'member']]);
    // As in production: Aero isn't sold, and Aerolite has no teams.
    expect(await answer(await checkout(s, studio.as(s.user)))).toEqual([400, 'invalid_plan']);
    expect(await answer(await checkout(s, studio.as(s.user), 'aerolite'))).toEqual([400, 'invalid_plan']);
    expect(s.stripe.calls).toEqual([]);
    await selling(async () => {
      for (const open of [checkout, portal, (s: Stack, headers: Record<string, string>) => s.request('/v2/billing/extra-usage/checkout', { method: 'POST' }, headers)]) {
        expect(await answer(await open(s, studio.as(member)))).toEqual([403, 'owners_only']);
        expect(await answer(await open(s, studio.as(stranger)))).toEqual([404, 'not_found']);
      }
      // Someone who opened a Checkout and left holds up nobody: theirs closes as another owner starts one.
      const left = ((await (await checkout(s, studio.as(cofounder))).json()) as { url: string }).url;
      const [mine, again] = [await checkout(s, studio.as(s.user)), await checkout(s, studio.as(s.user))].map(r => r.json() as Promise<{ url: string }>);
      expect((await mine!).url).not.toBe(left);
      expect((await again!).url).toBe((await mine!).url);
      expect(s.stripe.state.sessions.get(left.split('/').at(-1)!)!.status).toBe('expired');
      const { customer } = await pay(s, await checkout(s, studio.as(s.user)));
      expect(await data.db.select().from(stripeCustomers)).toMatchObject([{ workspaceId: studio.id, userId: s.user.id, stripeCustomerId: customer }]);
      expect(s.stripe.state.customers.get(customer)!.email).toBe('jude@example.com');
      expect(s.stripe.state.customers.size).toBe(1);
      // Everyone in it sees the plan; its card is its buyer's alone; nobody's own workspace has any of it.
      for (const person of [s.user, cofounder, member]) expect((await state(s, studio.as(person))).plan.id).toBe('aero');
      expect((await portal(s, studio.as(s.user))).status).toBe(200);
      expect(await answer(await portal(s, studio.as(cofounder)))).toEqual([403, 'not_cardholder']);
      expect(await answer(await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' }, studio.as(cofounder)))).toEqual([403, 'not_cardholder']);
      expect(await answer(await checkout(s, studio.as(cofounder)))).toEqual([409, 'has_plan']);
      expect((await billing(s)).plan).toBeNull();
      expect(await answer(await portal(s, s.user.headers))).toEqual([409, 'no_billing_account']);
    });
  } finally { await s.stop(); }
}));

test('members spend the workspace they name, each under their own name, and only while they are in it', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const member = await seedSession(data, s.env, 'member@example.com'), studio = await team(data, [[s.user, 'owner'], [member, 'member']]);
      await pay(s, await checkout(s, studio.as(s.user)));
      // The member's own workspace has no credits, and a request that names none is about that one.
      expect(await answer(await chat(s, member.headers))).toEqual([402, 'credits_exhausted']);
      for (const person of [member, s.user]) { const r = await chat(s, studio.as(person)); expect(r.status).toBe(200); await r.text(); }
      const spends = await data.db.select().from(creditLedger).where(eq(creditLedger.kind, 'spend'));
      expect(spends.map(row => [row.workspaceId, row.userId, row.usage])).toEqual([[studio.id, member.id, 'inference'], [studio.id, s.user.id, 'inference']]);
      expect((await state(s, studio.as(member))).credits).toEqual((await state(s, studio.as(s.user))).credits);
      // Two people on the pool's last credits: what is held and spent never passes it.
      const [{ costNanoUsd, periodStart, periodEnd }] = spends as [typeof spends[0]];
      await data.db.insert(creditLedger).values({ workspaceId: studio.id, userId: s.user.id, kind: 'spend', usage: 'inference', idempotencyKey: 'most', credits: 0, costNanoUsd: 2000 * CREDIT_NANO_USD - 2 * costNanoUsd - 1_000_000, periodStart, periodEnd });
      const both = await Promise.all([member, s.user, member, s.user].map(async person => { const r = await chat(s, studio.as(person), '[slow] hi'); await r.text(); return r.status; }));
      expect(both).toContain(402);
      expect((await data.db.select().from(creditLedger).where(eq(creditLedger.workspaceId, studio.id))).reduce((sum, row) => sum + (row.kind === 'grant' ? row.credits * CREDIT_NANO_USD : -(row.kind === 'hold' ? row.holdNanoUsd : row.costNanoUsd)), 0)).toBeGreaterThanOrEqual(0);
      await data.db.delete(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, studio.id), eq(workspaceMembers.userId, member.id)));
      expect(await answer(await chat(s, studio.as(member)))).toEqual([404, 'not_found']);
      expect((await s.request('/v2/billing', {}, studio.as(member))).status).toBe(404);
    } finally { await s.stop(); }
  });
}));

test('an owner hands a team over and deletes their account: its plan, credits and history stay, and their card is gone', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const next = await seedSession(data, s.env, 'next@example.com'), studio = await team(data, [[s.user, 'owner'], [next, 'member']]);
      const own = await pay(s, await checkout(s, s.user.headers, 'aerolite'));
      const { subscription, customer } = await pay(s, await checkout(s, studio.as(s.user)));
      await (await chat(s, studio.as(s.user))).text();
      const member = { method: 'PATCH', json: { role: 'member' } };
      const rows = async () => (await data.db.select().from(creditLedger).where(eq(creditLedger.workspaceId, studio.id))).map(({ userId: _, ...row }) => row);
      const [was, ledger] = [await state(s, studio.as(next)), await rows()];
      await data.db.update(workspaceMembers).set({ role: 'owner' }).where(eq(workspaceMembers.userId, next.id));
      expect(cards(s, customer)).toBe(1);
      // Stepping down takes the card off at once, and the hourly sweep would have.
      expect((await s.request(`/v2/workspaces/${studio.id}/members/${s.user.id}`, member, next.headers)).status).toBe(204);
      expect([cards(s, customer), s.stripe.state.customers.get(customer)!.email]).toEqual([0, 'next@example.com']);
      expect(await answer(await portal(s, studio.as(s.user)))).toEqual([403, 'owners_only']);
      expect((await portal(s, studio.as(next))).status).toBe(200);
      expect((await data.db.select().from(stripeCustomers).where(eq(stripeCustomers.workspaceId, studio.id)))[0]!.userId).toBe(next.id);
      expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
      expect([await state(s, studio.as(next)), await rows()]).toEqual([was, ledger]);
      expect((await data.db.select().from(creditLedger)).map(row => row.userId)).toEqual(ledger.map(() => null));
      expect([own.subscription, subscription].map(id => s.stripe.state.subscriptions.get(id)!.status)).toEqual(['canceled', 'active']);
      await later();
      await s.stripe.renew(subscription);
      expect((await state(s, studio.as(next))).credits).toEqual({ included: 2000, used: 0, remaining: 2000 });
    } finally { await s.stop(); }
  });
}));

test('a card comes off however its person stops being an owner; closing an account waits for Stripe to take it off', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const next = await seedSession(data, s.env, 'next@example.com'), studio = await team(data, [[s.user, 'owner'], [next, 'owner']]);
      const { subscription, customer } = await pay(s, await checkout(s, studio.as(s.user)));
      // Still an owner: the sweep leaves it alone.
      await releaseCards(data, s.env);
      expect(cards(s, customer)).toBe(1);
      s.stripe.failRequests(/payment_methods/);
      expect(await answer(await s.request('/v1/me', { method: 'DELETE' }))).toEqual([503, 'billing_unavailable']);
      expect((await s.request('/v1/me')).status).toBe(200);
      s.stripe.failRequests(null);
      expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
      expect([cards(s, customer), s.stripe.state.subscriptions.get(subscription)!.status]).toEqual([0, 'active']);
      expect((await portal(s, studio.as(next))).status).toBe(200);
      // The next one is taken out behind every route's back, with Stripe down; the sweep finds it once Stripe is back.
      s.stripe.state.paymentMethods.set('pm_next', { id: 'pm_next', object: 'payment_method', customer });
      await data.db.delete(workspaceMembers).where(eq(workspaceMembers.workspaceId, studio.id));
      s.stripe.failRequests(/payment_methods/);
      await releaseCards(data, s.env);
      expect(cards(s, customer)).toBe(1);
      s.stripe.failRequests(null);
      await releaseCards(data, s.env);
      expect(cards(s, customer)).toBe(0);
      expect((await data.db.select().from(stripeCustomers))[0]!.userId).toBeNull();
    } finally { await s.stop(); }
  });
}));
