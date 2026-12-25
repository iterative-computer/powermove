/* What changes between a look and what is done with it: who is an owner, who is in the workspace, whose card it is. */
import { expect, test } from 'bun:test';
import { and, eq, sql } from 'drizzle-orm';
import { withData } from './db';
import { answer, billing, cards, chat, checkout, invoiceOf, later, meanwhile, pay, portal, selling, stack, state, subscribe, team } from './billing-helpers';
import { seedSession } from './helpers';
import { MAX_IN_FLIGHT } from '../src/aero/meter';
import { asCardholder, releaseCards } from '../src/billing/cardholder';
import { portalUrl } from '../src/billing/checkout';
import { LATE_MS, workspacePlan } from '../src/billing/workspace-plan';
import type { Data } from '../src/db/client';
import { creditLedger, objectLeases, objects, stripeCustomers, stripeEvents, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { markDeleting } from '../src/gc';
import { reserve, TRANSCRIBE_MODEL } from '../src/transcribe/meter';
import { FAKE_WEBHOOK_SECRET } from '../scripts/fake-stripe';
import { CREDIT_NANO_USD } from './pricing';

const setRole = (data: Data, workspaceId: string, userId: string, role: 'owner' | 'member' | null) => {
  const who = and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.userId, userId));
  return role ? data.db.update(workspaceMembers).set({ role }).where(who) : data.db.delete(workspaceMembers).where(who);
};
const holder = async (data: Data, workspaceId: string) => (await data.db.select().from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)))[0]!.userId;

test('a delete that is refused has cancelled nothing', () => withData(async (data) => {
  await selling(async () => {
    const m = meanwhile(data), s = await stack(m.data);
    try {
      const other = await seedSession(data, s.env, 'other@example.com'), member = await seedSession(data, s.env, 'member@example.com'), studio = await team(data, [[s.user, 'owner'], [other, 'owner'], [member, 'member']]);
      const own = await subscribe(s), { subscription, customer } = await pay(s, await checkout(s, studio.as(s.user)));
      const plans = () => [own.subscriptionId, subscription].map((id) => s.stripe.state.subscriptions.get(id)!.status);
      // The other owner leaves while the account is being deleted: its member would have no owner.
      m.before(() => setRole(data, studio.id, other.id, null));
      expect(await (await s.request('/v1/me', { method: 'DELETE' })).json() as unknown).toMatchObject({ error: 'sole_owner' });
      expect([plans(), cards(s, customer)]).toEqual([['active', 'active'], 1]);
      // They are made a member while they delete the workspace.
      m.before(() => setRole(data, studio.id, s.user.id, 'member'));
      expect(await answer(await s.request(`/v2/workspaces/${studio.id}`, { method: 'DELETE' }))).toEqual([403, 'owners_only']);
      expect(plans()).toEqual(['active', 'active']);
    } finally { await s.stop(); }
  });
}));

test('someone taken out of a workspace, or one that is suspended, spends nothing more of it, even mid-request', () => withData(async (data) => {
  await selling(async () => {
    const m = meanwhile(data), s = await stack(data, undefined, { callData: () => m.data });
    try {
      const member = await seedSession(data, s.env, 'member@example.com'), studio = await team(data, [[s.user, 'owner'], [member, 'member']]);
      await pay(s, await checkout(s, studio.as(s.user)));
      const transcribe = (key: string) => reserve(m.data, { workspaceId: studio.id, userId: member.id, key, seconds: 10, unit: CREDIT_NANO_USD, globalDailyNano: 1e12 });
      const suspend = (at: Date | null) => data.db.update(workspaces).set({ suspendedAt: at }).where(eq(workspaces.id, studio.id));
      m.before(() => suspend(new Date()));
      expect(await answer(await chat(s, studio.as(member)))).toEqual([403, 'suspended']);
      await suspend(null);
      m.before(() => suspend(new Date()));
      await expect(transcribe('t1')).rejects.toMatchObject({ code: 'suspended' });
      await suspend(null);
      m.before(() => setRole(data, studio.id, member.id, null));
      expect(await answer(await chat(s, studio.as(member)))).toEqual([404, 'not_found']);
      await expect(transcribe('t2')).rejects.toMatchObject({ code: 'not_found' });
      expect(await data.db.select().from(creditLedger).where(sql`${creditLedger.kind} <> 'grant'`)).toEqual([]);
    } finally { await s.stop(); }
  });
}));

test('someone who stopped being an owner mid-request gets no Portal and does not become the cardholder again', () => withData(async (data) => {
  await selling(async () => {
    const m = meanwhile(data), s = await stack(m.data);
    try {
      const other = await seedSession(data, s.env, 'other@example.com'), studio = await team(data, [[s.user, 'owner'], [other, 'owner']]);
      await pay(s, await checkout(s, studio.as(s.user)));
      m.before(async () => { await setRole(data, studio.id, s.user.id, 'member'); await releaseCards(data, s.env); });
      expect(await answer(await portal(s, studio.as(s.user)))).toEqual([403, 'owners_only']);
      expect(await holder(data, studio.id)).toBeNull();
      await setRole(data, studio.id, s.user.id, null);
      await expect(portalUrl(data, s.env, { workspaceId: studio.id, userId: s.user.id }, 'http://x')).rejects.toMatchObject({ code: 'not_found' });
      expect(await holder(data, studio.id)).toBeNull();
    } finally { await s.stop(); }
  });
}));

test('a card someone pays with now is never taken off by a look from before they did', () => withData(async (data) => {
  await selling(async () => {
    const m = meanwhile(data), s = await stack(data);
    try {
      const [b, c] = [await seedSession(data, s.env, 'b@example.com'), await seedSession(data, s.env, 'c@example.com')];
      const studio = await team(data, [[s.user, 'owner'], [b, 'owner'], [c, 'owner']]);
      const first = await pay(s, await checkout(s, studio.as(s.user)));
      await s.stripe.end(first.subscription);
      // Everyone may start a new plan now. One gets there, and pays, while another is on the way; we may not know yet.
      const customer = first.customer;
      const start = (who: typeof b) => asCardholder(m.data, s.env, { workspaceId: studio.id, userId: who.id }, { starting: true }, async () => 'started');
      let paid!: Awaited<ReturnType<typeof pay>>;
      m.before(async () => { paid = await pay(s, await checkout(s, studio.as(c))); });
      await expect(start(b)).rejects.toMatchObject({ code: 'has_plan' });
      await data.db.update(subscriptions).set({ status: 'canceled' });
      await expect(start(b)).rejects.toMatchObject({ code: 'has_plan' });
      expect([await holder(data, studio.id), cards(s, customer)]).toEqual([c.id, 1]);
      await data.db.update(subscriptions).set({ status: 'active' }).where(eq(subscriptions.id, paid.subscription));
      // The sweep saw that `c` is no owner; `b` took over and put a card in before it got to it.
      await setRole(data, studio.id, c.id, null);
      m.before(async () => {
        expect((await portal(s, studio.as(b))).status).toBe(200);
        s.stripe.state.paymentMethods.set('pm_b', { id: 'pm_b', object: 'payment_method', customer });
      });
      await releaseCards(m.data, s.env);
      expect([await holder(data, studio.id), s.stripe.state.paymentMethods.get('pm_b')!.customer]).toEqual([b.id, customer]);
    } finally { await s.stop(); }
  });
}));

test('someone who owns another workspace is not taken for an owner of this one', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const other = await seedSession(data, s.env, 'other@example.com'), studio = await team(data, [[s.user, 'owner'], [other, 'owner']]);
      await pay(s, await checkout(s, studio.as(s.user)));
      expect(await answer(await portal(s, studio.as(other)))).toEqual([403, 'not_cardholder']);
      // Still the owner of their own, and nobody here: their card is the other owner's to replace at once.
      await setRole(data, studio.id, s.user.id, 'member');
      expect((await portal(s, studio.as(other))).status).toBe(200);
      expect(await holder(data, studio.id)).toBe(other.id);
    } finally { await s.stop(); }
  });
}));

test('an object nobody holds is deleted whatever others are held', () => withData(async (data) => {
  const s = await stack(data);
  try {
    const [free, held] = ['a'.repeat(40), 'b'.repeat(40)];
    await data.db.insert(objects).values([free, held].map((sha) => ({ sha, type: 'blob' as const, size: 1, sha256: sha.padEnd(64, '0'), gcState: 'claimed' as const })));
    await data.db.insert(objectLeases).values({ sha: held, userId: s.user.id, expiresAt: new Date(Date.now() + 60_000) });
    expect([await markDeleting(data, held), await markDeleting(data, free)]).toEqual([false, true]);
  } finally { await s.stop(); }
}));

test('a plan is over when its payment was taken back first, or its period ended without word of the next, a little later', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s), plan = () => workspacePlan(data.db, s.user.workspaceId);
      /** Moves everything the workspace was billed into the past. */
      const age = async (ms: number) => {
        const by = sql.raw(`interval '${ms} milliseconds'`);
        await data.db.execute(sql`update subscriptions set current_period_start = current_period_start - ${by}, current_period_end = current_period_end - ${by}`);
        await data.db.execute(sql`update credit_ledger set period_start = period_start - ${by}, period_end = period_end - ${by}`);
      };
      const { currentPeriodEnd } = (await data.db.select().from(subscriptions))[0]!;
      // The renewal's webhooks are late: the plan goes on for as long as Stripe keeps sending them, and no longer.
      await age(currentPeriodEnd.getTime() - Date.now() + LATE_MS - 60_000);
      expect(await plan()).toBe('aerolite');
      await age(120_000);
      expect(await plan()).toBeNull();
      // Its refund comes before its payment.
      await later();
      s.env.STRIPE_WEBHOOK_SECRET = 'down';
      await s.stripe.renew(subscriptionId);
      await s.stripe.refund(invoiceOf(s, subscriptionId));
      s.env.STRIPE_WEBHOOK_SECRET = FAKE_WEBHOOK_SECRET;
      expect(await plan()).toBeNull();
      const event = (type: string) => s.stripe.state.events.filter((one) => one.type === type).at(-1)!.id as string;
      for (const type of ['charge.refunded', 'customer.subscription.updated', 'invoice.paid']) expect(await s.stripe.redeliver(event(type))).toBe(200);
      expect([await plan(), (await billing(s)).credits.included]).toEqual([null, 0]);
      // One nobody has told us was paid counts only as long.
      await later();
      await s.stripe.renew(subscriptionId);
      expect(await plan()).toBe('aerolite');
      await data.db.delete(creditLedger); await data.db.delete(stripeEvents);
      expect(await plan()).toBe('aerolite');
      await age(LATE_MS);
      expect(await plan()).toBeNull();
    } finally { await s.stop(); }
  });
}));

test('what one person may run at once is counted across every workspace they are in', () => withData(async (data) => {
  await selling(async () => {
    const s = await stack(data);
    try {
      const studio = await team(data, [[s.user, 'owner']]);
      await subscribe(s);
      await pay(s, await checkout(s, studio.as(s.user)));
      const asked = await Promise.all([s.user.headers, studio.as(s.user), s.user.headers, studio.as(s.user), s.user.headers].map(async (headers) => { const r = await chat(s, headers, '[slow] hi'); await r.text(); return r.status; }));
      expect(asked.filter((status) => status === 200)).toHaveLength(MAX_IN_FLIGHT);
      const hold = (workspaceId: string, key: string) => reserve(data, { workspaceId, userId: s.user.id, key, seconds: 10, unit: CREDIT_NANO_USD, globalDailyNano: 1e12 });
      const all = await Promise.allSettled([1, 2, 3, 4, 5].map((i) => hold(i % 2 ? studio.id : s.user.workspaceId, `t${i}`)));
      expect(all.filter((one) => one.status === 'fulfilled')).toHaveLength(3);
      expect(await data.db.select().from(creditLedger).where(eq(creditLedger.model, TRANSCRIBE_MODEL))).toHaveLength(3);
      expect((await state(s, studio.as(s.user))).plan.id).toBe('aero');
    } finally { await s.stop(); }
  });
}));
