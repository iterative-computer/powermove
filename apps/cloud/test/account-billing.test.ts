import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { withData } from './db';
import { stack, subscribe, type Stack } from './billing-helpers';
import { user } from '../src/db/auth-schema';
import { stripeCustomers, subscriptions, workspaces } from '../src/db/schema';

/* GAPS #2 and #3: deleting an account ends its Aerolite in Stripe first, and a failed payment answers its own code. */

const remove = (s: Stack) => s.request('/v1/me', { method: 'DELETE' });
const accountRows = (s: Stack, data: Parameters<Parameters<typeof withData>[0]>[0]) => data.db.select({ id: user.id }).from(user).where(eq(user.id, s.user.id));
const cancels = (s: Stack) => s.stripe.calls.filter(call => call.startsWith('DELETE /v1/subscriptions/'));
const chat = (s: Stack) => s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', stream: true, messages: [{ role: 'user', content: 'hi' }] } });

for (const [name, setup] of [
  ['an active plan', async (_s: Stack, _id: string) => {}],
  ['a past_due plan', async (s: Stack, id: string) => { await new Promise(resolve => setTimeout(resolve, 1100)); await s.stripe.failRenewal(id); }],
  ['a plan set to cancel at period end', async (s: Stack, id: string) => { await s.stripe.setCancelAtPeriodEnd(id, true); }],
] as const) {
  test(`deleting an account with ${name} cancels it in Stripe now, without a refund, then deletes the account`, async () =>
    withData(async (data) => {
      const s = await stack(data);
      try {
        const { subscriptionId } = await subscribe(s);
        await setup(s, subscriptionId);
        const r = await remove(s);
        expect(r.status).toBe(204);
        const sub = s.stripe.state.subscriptions.get(subscriptionId)!;
        expect(sub.status).toBe('canceled');
        expect(cancels(s)).toEqual([`DELETE /v1/subscriptions/${subscriptionId}`]);
        expect(s.stripe.calls.some(call => call.startsWith('POST /v1/refunds'))).toBe(false);
        expect(await accountRows(s, data)).toEqual([]);
        expect(await data.db.select().from(subscriptions)).toEqual([]);
      } finally { await s.stop(); }
    }));
}

test("deleting a workspace ends its plan in Stripe first, and a Stripe failure keeps the workspace", () => withData(async (data) => {
  const s = await stack(data);
  try {
    const { subscriptionId } = await subscribe(s);
    const team = await (await s.request('/v2/workspaces', { json: { name: 'Studio' } })).json() as { id: string };
    for (const table of [stripeCustomers, subscriptions]) await data.db.update(table).set({ workspaceId: team.id });
    const deleted = async () => (await data.db.select().from(workspaces).where(eq(workspaces.id, team.id)))[0]!.deletedAt !== null;
    s.stripe.failRequests(/^DELETE \/v1\/subscriptions/);
    expect([(await s.request(`/v2/workspaces/${team.id}`, { method: 'DELETE' })).status, await deleted()]).toEqual([503, false]);
    s.stripe.failRequests(null);
    expect([(await s.request(`/v2/workspaces/${team.id}`, { method: 'DELETE' })).status, await deleted()]).toEqual([204, true]);
    expect(s.stripe.state.subscriptions.get(subscriptionId)!.status).toBe('canceled');
  } finally { await s.stop(); }
}));

test('deleting an account that never subscribed makes no Stripe call; one with only an open Checkout expires it', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      expect((await remove(s)).status).toBe(204);
      expect(s.stripe.calls).toEqual([]);
      expect(await accountRows(s, data)).toEqual([]);
    } finally { await s.stop(); }
    const t = await stack(data, 'checkout@example.com');
    try {
      const r = await t.request('/v2/billing/checkout', { json: { plan: 'aerolite' } });
      const sessionId = ((await r.json()) as { url: string }).url.split('/').at(-1)!;
      expect((await remove(t)).status).toBe(204);
      expect(cancels(t)).toEqual([]);
      expect(t.stripe.state.sessions.get(sessionId)!.status).toBe('expired');
      expect(await accountRows(t, data)).toEqual([]);
    } finally { await t.stop(); }
  }));

test('a Stripe failure refuses the delete (503 billing_unavailable) and keeps the account; the retry cancels once and deletes', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      s.stripe.failRequests(/^(GET|DELETE) \/v1\/subscriptions/);
      const refused = await remove(s);
      expect(refused.status).toBe(503);
      expect(await refused.json() as unknown).toEqual({ error: { code: 'billing_unavailable' } });
      expect(s.stripe.state.subscriptions.get(subscriptionId)!.status).toBe('active');
      expect(await accountRows(s, data)).toHaveLength(1);
      // Stripe answers again, but the cancel itself fails: still refused, nothing deleted.
      s.stripe.failRequests(/^DELETE \/v1\/subscriptions/);
      expect((await remove(s)).status).toBe(503);
      expect(await accountRows(s, data)).toHaveLength(1);
      s.stripe.failRequests(null);
      expect((await remove(s)).status).toBe(204);
      expect(s.stripe.state.subscriptions.get(subscriptionId)!.status).toBe('canceled');
      expect(await accountRows(s, data)).toEqual([]);
    } finally { await s.stop(); }
  }));

test('an ended subscription is skipped, so a repeated delete never cancels twice', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      await s.stripe.end(subscriptionId);
      expect((await remove(s)).status).toBe(204);
      expect(cancels(s)).toEqual([]);
      expect(await accountRows(s, data)).toEqual([]);
    } finally { await s.stop(); }
  }));

test('a failed payment answers 402 payment_failed (not credits_exhausted), set directly and by a failed renewal in Stripe', async () =>
  withData(async (data) => {
    const s = await stack(data);
    try {
      const { subscriptionId } = await subscribe(s);
      const first = await chat(s);
      expect(first.status).toBe(200);
      await first.text();
      for (const status of ['past_due', 'unpaid'] as const) {
        await data.db.update(subscriptions).set({ status }).where(eq(subscriptions.id, subscriptionId));
        const r = await chat(s);
        expect([status, r.status, await r.json() as unknown]).toEqual([status, 402, { error: { code: 'payment_failed' } }]);
      }
      // No plan at all is still credits_exhausted (what older apps already read).
      await data.db.update(subscriptions).set({ status: 'canceled' }).where(eq(subscriptions.id, subscriptionId));
      const none = await chat(s);
      expect([none.status, await none.json() as unknown]).toEqual([402, { error: { code: 'credits_exhausted' } }]);
      await new Promise(resolve => setTimeout(resolve, 1100));
      await data.db.update(subscriptions).set({ status: 'active' }).where(eq(subscriptions.id, subscriptionId));
      await s.stripe.failRenewal(subscriptionId);
      const failed = await chat(s);
      expect([failed.status, await failed.json() as unknown]).toEqual([402, { error: { code: 'payment_failed' } }]);
    } finally { await s.stop(); }
  }));
