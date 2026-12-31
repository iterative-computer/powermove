import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { rowsOf } from '../src/db/list';
import { cloudFiles, creditLedger, storageAccounts, workspaces } from '../src/db/schema';
import { EXTRA_STORAGE } from '../src/billing/plans';
import { monthlyCents, monthNano, storageBalance } from '../src/billing/storage';
import prices from '../../../packages/registry/test/fixtures/storage-prices.json';
import { runGc } from '../src/gc';
import type { Data } from '../src/db/client';
import { answer, cards, pay, portal, signer, state, unheard, type Person, type Stack } from './billing-helpers';
import { GB, on } from './storage-fixture';

/** Another person's yes to so many GB. */
const signedLimit = async (data: Data, s: Stack, who: Person, workspaceId: string, as: (who: Person) => Record<string, string>, gb: number) => {
  const sign = await signer(s, data, who), bytes = String(gb * GB), cents = String(monthlyCents(gb * GB));
  expect((await s.request('/v2/billing/storage', { json: { limitBytes: gb * GB } }, { ...as(who), ...await sign('raise_storage_limit', { workspaceId, bytes, cents }) })).status).toBe(200);
};

test('half a cent never drifts: a month is exact to the nano, and a limit is signed for in the same cents as in the app', () => {
  expect(prices.centsPerGb).toBe(EXTRA_STORAGE.centsPerGb);
  expect(prices.prices.map(([gb]) => [gb!, monthlyCents(gb! * GB)])).toEqual(prices.prices as [number, number][]);
  // 25 nano-USD for 1000 bytes: only a part of one is rounded up.
  const exact = (bytes: number) => Number((BigInt(bytes) * 25n + 999n) / 1000n);
  const wrong = [];
  for (let gb = 1; gb <= 10_000; gb++) for (const bytes of [gb * GB, gb * GB - 1, gb * GB + 1, gb * 987_654_321]) if (monthNano(bytes) !== exact(bytes)) wrong.push(bytes);
  expect(wrong).toEqual([]);
});

test('a month that comes to whole steps is charged those, and not one more: at once, and with the days ahead', on(async ({ upload, limit, payments, days, run }) => {
  await limit(1000); await upload(250);
  expect((await upload(800)).status).toBe(200);
  expect((await payments()).map(({ cents }) => cents)).toEqual([2000]);
  // All of it used up: 800 GB for 45 days is $30.
  await days(30); await run();
  expect((await payments()).map(({ cents }) => cents)).toEqual([2000, 3000]);
}));

test('nothing past the plan is stored, or paid for, until its cardholder says how much, and signs for it', on(async ({ s, other, upload, limit, storage, as, id, payments }) => {
  expect((await upload(250)).status).toBe(200);
  expect(await answer(await upload(1))).toEqual([413, 'storage_full']);
  expect(await storage()).toMatchObject({ limit: 250 * GB, extra: { limit: 0, most: 1000 * GB, stored: 0, balanceCents: 0, centsPerGb: 2.5, payment: null } });
  const plain = (bytes: unknown, who = s.user) => s.request('/v2/billing/storage', { json: { limitBytes: bytes } }, as(who)).then(answer);
  expect(await plain(100 * GB)).toEqual([403, 'person_required']);
  // Signed for another price than what is asked.
  expect(await answer(await limit(100, 249))).toEqual([403, 'person_required']);
  expect(await plain(0, other)).toEqual([403, 'not_cardholder']);
  expect(await plain(-1)).toEqual([400, 'bad_request']);
  expect(await answer(await limit(1001, 2503))).toEqual([409, 'limit_too_high']);
  // A workspace that isn't on Aero has none to sell.
  expect(await answer(await s.request('/v2/billing/storage', { json: { limitBytes: 0 } }))).toEqual([200, undefined]);
  expect(await (await limit(100)).json()).toMatchObject({ limit: 100 * GB, limitCents: 250 } as never);
  // Agreed, still nothing is charged until something is stored.
  expect((await payments()).length).toBe(0);
  expect((await upload(10)).status).toBe(200);
  expect((await payments()).map(({ state, cents, workspaceId }) => [state, cents, workspaceId])).toEqual([['paid', 500, id]]);
  expect(await storage()).toMatchObject({ used: 260 * GB, extra: { stored: 10 * GB, storedCents: 25, balanceCents: 500, payment: null } });
  expect((await storage(other)).extra.payment).toBeNull();
  // Less takes no signature.
  expect(await plain(5 * GB)).toEqual([200, undefined]);
  expect(await answer(await upload(1))).toEqual([413, 'storage_full']);
}));

test('the balance always covers 30 days: days are charged once however the runs come, and it is topped up before it is short', on(async ({ s, id, upload, limit, days, run, payments, storage }, data) => {
  await limit(1000, 2500);
  await upload(250); await upload(480);
  // 480 GB for a month is $12: three steps.
  expect((await payments()).map(({ cents }) => cents)).toEqual([1500]);
  const balance = async () => Math.round(await storageBalance(data.db, id) / 1e7);
  await days(5); await run();
  // $2 went. $13 still covers a month.
  expect([await balance(), (await payments()).length]).toEqual([1300, 1]);
  await run(); await run();
  expect([await balance(), (await payments()).length]).toEqual([1300, 1]);
  // Runs that never came are made up for: ten days more are $4, so it tops up to 45 days.
  await days(10); await run();
  expect(await balance()).toBe(900 + 1000);
  expect((await data.db.select({ kind: creditLedger.usage, nano: creditLedger.costNanoUsd }).from(creditLedger).where(eq(creditLedger.pool, 'storage'))).map(({ kind, nano }) => [kind, Math.round(nano / 1e7)])).toEqual([['storage', 600]]);
  expect((await state(s, { ...s.user.headers, 'X-Powermove-Workspace': id })).credits).toEqual({ included: 2000, used: 0, remaining: 2000 });
  const { extra } = await storage();
  expect((new Date(extra.paidUntil).getTime() - Date.now()) / 86_400_000).toBeCloseTo(47.5, 1);
  // Webhooks again change nothing.
  for (const event of s.stripe.state.events) await s.stripe.redeliver(event.id);
  expect(await balance()).toBe(1900);
}));

test('what is there for renders in the cloud takes room, and is never paid for as storage', on(async ({ s, id, upload, limit, days, run, payments, storage }, data) => {
  await limit(1000); await upload(250); await upload(10);
  const film = async (gb: number) => { await data.db.insert(cloudFiles).values({ workspaceId: id, by: s.user.id, sha256: 'c'.repeat(64), size: gb * GB, key: 'cloud/film', leasedUntil: new Date(Date.now() + 90 * 86_400_000) }); };
  await film(600);
  // Ten gigabytes past the plan cost a quarter a month, with the render's files as without.
  await days(30); await run(); await days(30); await run();
  expect((await payments()).map(({ cents }) => cents)).toEqual([500]);
  expect(await storage()).toMatchObject({ used: 860 * GB, extra: { stored: 10 * GB, storedCents: 25, balanceCents: 450 } });
  // Footage beside them is paid for by what it is, and there is only room for so much.
  expect((await upload(90)).status).toBe(200);
  expect((await payments()).map(({ cents }) => cents)).toEqual([500]);
  expect(await answer(await upload(400))).toEqual([413, 'storage_full']);
}));

test('many uploads at once are paid for once each byte, by few charges, and never past the limit', on(async ({ upload, limit, payments, storage, days, run }, data) => {
  await upload(250); await limit(300);
  const all = await Promise.all(Array.from({ length: 12 }, () => upload(30)));
  expect(all.map((r) => r.status).filter((status) => status === 200).length).toBe(10);
  expect((await storage()).used).toBe(550 * GB);
  const made = await payments();
  expect(made.reduce((sum, { cents }) => sum + cents, 0)).toBe(1000);
  expect(made.every(({ state }) => state === 'paid')).toBe(true);
  // At the limit, each month costs what is stored, whatever the steps.
  for (let i = 0; i < 24; i++) { await days(5); await run(); }
  const spent = rowsOf<{ nano: string }>(await data.db.execute(sql`select sum(cost_nano_usd) as nano from credit_ledger where pool = 'storage'`))[0]!;
  expect(Math.round(Number(spent.nano) / 1e7)).toBe(4 * 750);
  const paid = (await payments()).reduce((sum, { cents }) => sum + cents, 0);
  expect(paid).toBeGreaterThanOrEqual(3000 + 750); expect(paid).toBeLessThanOrEqual(3000 + 1125 + 500);
}));

test('a guest’s upload is never charged for; a clip can be swapped at the limit, and that frees nothing', on(async ({ guest, upload, limit, payments, storage, hold }, data) => {
  await limit(100);
  await hold(240);
  expect((await upload(10, guest)).status).toBe(200);
  expect(await answer(await upload(1, guest))).toEqual([413, 'storage_full']);
  expect((await payments()).length).toBe(0);
  await hold(100);
  // At the limit. A clip of 40 GB is taken out, and another of 40 GB comes: both are kept, and paid for.
  expect(await answer(await upload(1))).toEqual([413, 'storage_full']);
  await data.db.execute(sql`update workspace_media set size = 60e9 where size = 100e9`); await hold(40, true);
  expect((await upload(40)).status).toBe(200);
  expect((await storage())).toMatchObject({ used: 390 * GB, held: 40 * GB, extra: { stored: 140 * GB } });
  expect(await answer(await upload(1))).toEqual([413, 'storage_full']);
  // Around and around: no more than the limit twice.
  await hold(60, true);
  await data.db.execute(sql`update workspace_media set removed_at = now() where size = 60e9`);
  expect(await answer(await upload(60))).toEqual([413, 'storage_full']);
}));

test('a card that needs its bank, or is declined, lets nothing more in and removes nothing; paid by hand, it goes on', on(async ({ s, other, customer, upload, limit, storage, payments, days, run }) => {
  await limit(300); await upload(250);
  for (const [card, trouble] of [['asks', 'bank'], ['declines', 'card']] as const) {
    s.stripe.setCard(customer, card);
    expect(await answer(await upload(10))).toEqual([402, 'payment_needed']);
    // Asked once, not at every file.
    const made = (await payments()).length;
    expect(await answer(await upload(10))).toEqual([402, 'payment_needed']);
    expect((await payments()).length).toBe(made);
    const { extra } = await storage();
    expect(extra.payment).toEqual({ trouble, cents: 500, url: expect.stringContaining('/invoice/') });
    // Another owner sees that it failed, not the cardholder's page.
    expect((await storage(other)).extra.payment).toEqual({ trouble, cents: 500, url: null });
    if (card === 'asks') {
      await s.stripe.payInvoice(extra.payment.url.split('/').at(-1));
      expect((await upload(100)).status).toBe(200);
      await days(60);
    }
  }
  // Renewing fails: what is there stays, and the card is tried again once a day.
  const tries = () => s.stripe.calls.filter((call) => call.endsWith('/pay')).length, before = tries();
  await run(); await run();
  expect(tries()).toBe(before);
  await days(1); await run();
  expect(tries()).toBe(before + 1);
  expect((await storage()).used).toBe(350 * GB);
  s.stripe.setCard(customer, 'pays');
  await days(1); await run(); await run();
  expect((await storage()).extra).toMatchObject({ payment: null, stored: 100 * GB });
  expect((await payments()).map(({ state }) => state)).toEqual(['paid', 'paid']);
}));

test('refunded or disputed, the balance loses it once, uploads stop, and the card is left alone until its holder agrees again', on(async ({ s, id, upload, limit, storage, payments, days, run }, data) => {
  /** To the nearest five: the moments between are charged for too. */
  const cents = async () => Math.round(await storageBalance(data.db, id) / 5e7) * 5, blocked = async () => (await answer(await upload(1)))[1];
  s.stripe.state.tax = 10;
  await limit(200); await upload(250); await upload(100);
  const [first] = await payments();
  expect([first!.cents, first!.totalCents, await cents()]).toEqual([500, 550, 500]);
  // Half back, tax and all.
  await s.stripe.refund(first!.invoiceId!, 275);
  expect([await cents(), (await storage()).extra.limit, await blocked()]).toEqual([250, 0, 'storage_full']);
  for (const event of s.stripe.state.events) await s.stripe.redeliver(event.id);
  expect(await cents()).toBe(250);
  await days(3); await run();
  expect([await cents(), (await payments()).length]).toEqual([225, 1]);
  await s.stripe.refund(first!.invoiceId!);
  // What was used can't be taken back out: it ends at nothing, never below.
  expect([await cents(), (await storage()).used]).toEqual([0, 350 * GB]);
  await limit(200); await upload(1);
  const second = (await payments()).at(-1)!;
  expect(await cents()).toBe(second.cents);
  await s.stripe.dispute(second.invoiceId!);
  expect([await cents(), await blocked(), (await storage()).extra.disputed]).toEqual([0, 'payment_needed', true]);
  expect(await answer(await limit(200))).toEqual([409, 'payment_disputed']);
  // The bank decides for us: the money is there again. Word of its start, late, changes nothing.
  await s.stripe.closeDispute(second.invoiceId!, 'won');
  expect([await cents(), (await storage()).extra.disputed]).toEqual([second.cents, false]);
  await data.db.execute(sql`delete from stripe_events where type = 'charge.dispute.created'`);
  await s.stripe.redeliver(s.stripe.state.events.find(({ type }) => type === 'charge.dispute.created')!.id);
  expect([await cents(), (await storage()).extra.disputed]).toEqual([second.cents, false]);
}));

test('a payment that stops halfway is taken up again, and charged once', on(async ({ s, upload, limit, payments, days }) => {
  await limit(1000, 2500); await upload(250);
  for (const step of [/POST \/v1\/invoiceitems/, /finalize/, /\/pay$/]) {
    const before = (await payments()).length;
    s.stripe.failRequests(step);
    expect((await upload(100)).status).toBe(500);
    s.stripe.failRequests(null);
    expect((await payments()).length).toBe(before + 1);
    await days(1 / 24);
    expect((await upload(50)).status).toBe(200);
    expect((await payments()).length).toBe(before + 1);
    const last = (await payments()).at(-1)!, invoice = s.stripe.state.invoices.get(last.invoiceId!)!;
    expect([last.state, invoice.amount_paid, invoice.lines.data.length]).toEqual(['paid', last.cents, 1]);
    // Used up, for the next to need one.
    await days(400);
  }
}));

test('the card goes with its holder: nothing more is charged to it, and what is paid still counts', on(async ({ s, id, other, customer, upload, limit, payments, days, run, as }, data) => {
  await limit(100); await upload(250); await upload(100);
  s.stripe.setCard(customer, 'declines');
  await days(31); await run();
  expect((await payments()).at(-1)!.state).toBe('open');
  await data.db.execute(sql`update workspace_members set role = 'member' where user_id = ${s.user.id} and workspace_id = ${id}::uuid`);
  await runGc(data, s.env); await s.stripe.settled();
  const made = await payments();
  expect([made.length, made.at(-1)!.state, s.stripe.state.invoices.get(made.at(-1)!.invoiceId!)!.status]).toEqual([2, 'void', 'void']);
  await days(20); await run();
  expect((await payments()).length).toBe(2);
  const [account] = await data.db.select().from(storageAccounts);
  expect([account!.limitBy, (await s.request('/v2/billing/portal', { method: 'POST' }, as(other))).status]).toEqual([s.user.id, 200]);
  // The next cardholder agreed to nothing yet.
  expect(await answer(await upload(1, other))).toEqual([413, 'storage_full']);
}));

test('a payment is only for who agreed to it, and for as much: the next cardholder never pays it, nor the same one after agreeing to less', on(async ({ s, id, other, customer, subscription, upload, limit, payments, days, as }, data) => {
  await limit(1000, 2500); await upload(250);
  const stops = async () => { s.stripe.failRequests(/POST \/v1\/invoiceitems/); expect((await upload(900)).status).toBe(500); s.stripe.failRequests(null); await days(1 / 24); };
  await stops();
  expect((await payments()).map(({ state, cents }) => [state, cents])).toEqual([['starting', 2500]]);
  expect((await limit(10, 25)).status).toBe(200);
  expect((await upload(1)).status).toBe(200);
  expect((await payments()).map(({ state, cents }) => [state, cents])).toEqual([['void', 2500], ['paid', 500]]);
  await limit(1000, 2500); await stops();
  await data.db.execute(sql`update workspace_members set role = 'member' where user_id = ${s.user.id} and workspace_id = ${id}::uuid`);
  expect((await s.request('/v2/billing/portal', { method: 'POST' }, as(other))).status).toBe(200);
  // Their own card, and their own yes to a little.
  const card = { id: 'pm_other', object: 'payment_method', type: 'card', customer };
  s.stripe.state.paymentMethods.set(card.id, card); s.stripe.state.subscriptions.get(subscription)!.default_payment_method = card.id;
  await signedLimit(data, s, other, id, as, 400);
  expect((await upload(300, other)).status).toBe(200);
  expect(cards(s, customer)).toBe(1);
  expect((await payments()).map(({ state, cents, userId }) => [state, cents, userId === other.id])).toEqual([['void', 2500, false], ['paid', 500, false], ['void', 2000, false], ['paid', 500, true]]);
  // Nothing of the ones that died can be paid at Stripe either.
  expect([...s.stripe.state.invoices.values()].filter((invoice) => invoice.metadata?.storage_payment && invoice.status === 'open')).toEqual([]);
}));

test('a refund we heard of before the payment itself takes back what it was, tax and all', on(async ({ s, id, customer, upload, limit, payments }, data) => {
  s.stripe.state.tax = 10; s.stripe.setCard(customer, 'declines');
  await limit(100); await upload(300);
  const [open] = await payments();
  await unheard(s, () => s.stripe.payInvoice(open!.invoiceId!));
  await s.stripe.refund(open!.invoiceId!, 275);
  await s.stripe.redeliver(s.stripe.state.events.find(({ type, data }) => type === 'invoice.paid' && data.object.id === open!.invoiceId)!.id);
  expect(Math.round(await storageBalance(data.db, id) / 1e7)).toBe(250);
}));

test('an old payment sent again gives nothing back once its workspace is deleted; one nobody had anything of is', on(async ({ s, id, customer, upload, limit, payments, days }, data) => {
  await limit(100); await upload(300);
  const [used] = await payments();
  await days(110); s.stripe.setCard(customer, 'declines'); await upload(1);
  const open = (await payments()).at(-1)!, refunded = (invoice: string) => s.stripe.state.charges.get(s.stripe.state.invoices.get(invoice)!.charge)!.amount_refunded, paid = (invoice: string) => s.stripe.state.events.find(({ type, data }) => type === 'invoice.paid' && data.object.id === invoice)!.id;
  await unheard(s, () => s.stripe.payInvoice(open.invoiceId!));
  await data.db.update(workspaces).set({ deletedAt: new Date() }).where(eq(workspaces.id, id));
  for (const invoice of [used!.invoiceId!, open.invoiceId!, open.invoiceId!]) expect(await s.stripe.redeliver(paid(invoice))).toBe(200);
  await s.stripe.settled();
  expect([refunded(used!.invoiceId!), refunded(open.invoiceId!)]).toEqual([0, open.cents]);
}));

test('what was taken out comes back only within what was agreed to', on(async (t, data) => {
  await t.limit(100);
  const held = await t.footage(100), restore = () => t.s.request(`/v2/workspaces/${t.id}/storage/restore`, { json: { media: [held] } });
  await t.footage(250);
  expect((await t.s.request(`/v2/workspaces/${t.id}/storage/remove`, { json: { media: [held] } })).status).toBe(200);
  expect((await t.upload(100)).status).toBe(200);
  expect(await answer(await restore())).toEqual([413, 'storage_full']);
  expect(await t.fate(held)).toBe('removed');
  await data.db.execute(sql`delete from uploads`);
  expect(await (await restore()).json()).toEqual({ restored: [held] } as never);
  // Without a plan nothing new is let in, but what is there can be put back for as long as it is.
  await t.s.request(`/v2/workspaces/${t.id}/storage/remove`, { json: { media: [held] } });
  await t.s.stripe.end(t.subscription);
  expect((await restore()).status).toBe(200);
}));
