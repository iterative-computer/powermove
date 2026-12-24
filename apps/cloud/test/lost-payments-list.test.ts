/* What scripts/lost-payments.ts says of money that was kept before any of it was undone. It reads a real Postgres
   (TEST_DATABASE_URL, migrated). */
import { expect, test } from 'bun:test';
import { resolve } from 'node:path';
import { sql } from 'drizzle-orm';
import { runGc } from '../src/gc';
import { buyPack, priceId, stack, subscribe } from './billing-helpers';
import { withData } from './db';

const url = process.env.TEST_DATABASE_URL, later = () => new Promise(resolve => setTimeout(resolve, 1100));

test.skipIf(!url)('it has a second plan called ended, extra usage nobody was given, and what is still to be undone', async () => withData(async (shared) => {
  const data = { ...shared, end: async () => {} }, s = await stack(data);
  const list = async () => {
    const run = Bun.spawn(['bun', resolve(import.meta.dir, '../scripts/lost-payments.ts')], { env: { ...process.env, DATABASE_URL: url, STRIPE_SECRET_KEY: s.env.STRIPE_SECRET_KEY, STRIPE_API_BASE: s.stripe.url, STRIPE_PRICE_AEROLITE: s.env.STRIPE_PRICE_AEROLITE }, stdout: 'pipe', stderr: 'pipe' });
    const said = await new Response(run.stdout).text();
    return { code: await run.exited, lines: said.trim().split('\n').slice(0, -1).map(line => { const parts = line.split('  '); return `${parts[0]} ${parts.at(-1)}`; }).sort() };
  };
  try {
    const { subscriptionId } = await subscribe(s), customer = [...s.stripe.state.subscriptions.values()][0]!.customer as string;
    await buyPack(s);
    expect(await list()).toEqual({ code: 0, lines: [] });

    // None of this arrives. The first plan ends for the second one, and its money is kept.
    const secret = s.env.STRIPE_WEBHOOK_SECRET;
    s.env.STRIPE_WEBHOOK_SECRET = 'whsec_other';
    const lost = (await buyPack(s)).paymentIntent;
    await later();
    const { id } = await (await fetch(`${s.stripe.url}/v1/checkout/sessions`, {
      method: 'POST', headers: { authorization: `Bearer ${s.env.STRIPE_SECRET_KEY}`, 'content-type': 'application/x-www-form-urlencoded' },
      body: new URLSearchParams({ mode: 'subscription', customer, 'line_items[0][price]': priceId(s.stripe, 'powermove_aerolite_monthly'), 'line_items[0][quantity]': '1', success_url: 'https://x/s', cancel_url: 'https://x/c' }),
    })).json() as { id: string };
    await s.stripe.pay(id);
    await later();
    await s.stripe.end(subscriptionId);
    s.env.STRIPE_WEBHOOK_SECRET = secret;
    await data.db.execute(sql`update subscriptions set status = 'canceled'`);
    const second = [...s.stripe.state.subscriptions.values()][1]!.id as string;
    expect(await list()).toEqual({ code: 1, lines: [
      `${subscriptionId} ended, and was paid beside another of the same customer`, `${second} still charges, and our records do not have it`, `${lost} extra usage that was paid for and never given`,
    ].sort() });

    // Its account closes, the payment arrives at last, and Stripe refuses the refund at first.
    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    expect((await list()).lines).toContain(`${lost} extra usage paid for as its account closed`);
    s.stripe.failRequests(/POST \/v1\/refunds/);
    await s.stripe.redeliver(s.stripe.state.events.filter(event => event.type === 'checkout.session.completed' && event.data.object.payment_intent === lost).at(-1)!.id);
    expect((await list()).lines).toContain(`${lost} written down to be undone, and Stripe has not done all of it yet`);
    s.stripe.failRequests(null);
    await runGc(data, s.env);
    expect((await list()).lines.filter(line => line.startsWith(lost))).toEqual([]);
  } finally { await s.stop(); }
}));
