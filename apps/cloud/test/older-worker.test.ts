import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { withData } from './db';
import { priceId, stack, subscribe } from './billing-helpers';
import { creditLedger, stripeCustomers, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { FAKE_SECRET_KEY } from '../scripts/fake-stripe';

/* This Worker may be put back after the next one has served teams: it must leave them alone. */
test("a team's request is refused, and its plan neither cancelled nor refunded", () => withData(async (data) => {
  const s = await stack(data);
  try {
    const own = await subscribe(s);
    const [team] = await data.db.insert(workspaces).values({ name: 'Studio' }).returning();
    await data.db.insert(workspaceMembers).values({ workspaceId: team!.id, userId: s.user.id, role: 'owner' });
    const named = { ...s.user.headers, 'X-Powermove-Workspace': team!.id };
    const chat = (headers: Record<string, string>) => s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', stream: true, messages: [{ role: 'user', content: 'hi' }] } }, headers);
    const before = await data.db.select().from(creditLedger);
    for (const r of [await s.request('/v2/billing', {}, named), await s.request('/v2/billing/checkout', { json: { plan: 'aerolite' } }, named), await s.request('/v2/billing/portal', { method: 'POST' }, named), await s.request('/v2/billing/extra-usage/checkout', { method: 'POST' }, named), await chat(named),
      await s.request('/v2/transcribe', { method: 'POST', body: 'audio', headers: { 'content-type': 'audio/mp4', 'X-Audio-Seconds': '1' } }, named)]) expect(r.status).toBe(404);
    expect(await data.db.select().from(creditLedger)).toEqual(before);

    expect((await chat(s.user.headers)).status).toBe(200);

    // The team's plan, bought from the newer Worker and paid for by the same person.
    // One customer a workspace, as the newer Worker's database has it.
    await data.db.execute(sql`alter table stripe_customers drop constraint stripe_customers_pkey`);
    const post = async (path: string, body: Record<string, string>) => (await fetch(`${s.stripe.url}/v1/${path}`, { method: 'POST', headers: { authorization: `Bearer ${FAKE_SECRET_KEY}`, 'content-type': 'application/x-www-form-urlencoded' }, body: new URLSearchParams(body) })).json() as any;
    const customer = (await post('customers', { email: 'team@example.com' })).id as string;
    await data.db.insert(stripeCustomers).values({ workspaceId: team!.id, userId: s.user.id, stripeCustomerId: customer } as typeof stripeCustomers.$inferInsert);
    const { id } = await post('checkout/sessions', { mode: 'subscription', customer, 'line_items[0][price]': priceId(s.stripe, 'powermove_aerolite_monthly'), 'line_items[0][quantity]': '1', success_url: 'https://x/s', cancel_url: 'https://x/c' });
    await s.stripe.pay(id);
    const live = () => [...s.stripe.state.subscriptions.values()].map((sub: any) => sub.status);
    expect(live()).toEqual(['active', 'active']);
    const [mine] = await data.db.select().from(subscriptions);
    await data.db.insert(subscriptions).values({ ...mine!, id: s.stripe.state.sessions.get(id)!.subscription as string, workspaceId: team!.id, stripeCustomerId: customer }).onConflictDoNothing();
    await s.request('/v2/billing');
    await s.stripe.renew(own.subscriptionId);
    await (await import('../src/billing/webhook')).reconcileAll(data, s.env);
    expect(live()).toEqual(['active', 'active']);
    expect((await s.request('/v2/billing', {}, { ...s.user.headers, 'X-Powermove-Workspace': mine!.workspaceId! })).status).toBe(200);
  } finally { await s.stop(); }
}));
