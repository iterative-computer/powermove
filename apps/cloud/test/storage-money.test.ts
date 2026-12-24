/* What a lapse can cost, and what it may never do: months of the real scheduled run, with the fake Stripe's own record of
   who paid to check against. `STORAGE_SEED` and `STORAGE_RUNS` try other orders. */
import { expect, spyOn, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import type { Data } from '../src/db/client';
import { rowsOf } from '../src/db/list';
import { answer, checkout, pay } from './billing-helpers';
import { GB, on, type Studio } from './storage-fixture';

const quiet = (run: () => Promise<void>) => async () => {
  const spies = (['warn', 'error'] as const).map((what) => spyOn(console, what).mockImplementation(() => {}));
  try { await run(); } finally { for (const spy of spies) spy.mockRestore(); }
};
const removing = (t: Studio) => { (t.s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '1'; };

/** Dollars a GB costs us for 30 days from March 2027, and what is left of a month of Aero after its fees and all of its
    credits. What storage brings in is after fees too. */
const GB_MONTH = 0.0185, AERO_LEAVES = 8.97, afterFees = (cents: number) => cents / 100 * 0.971 - 0.3;
/** What everything a workspace keeps has cost so far. */
function meter(data: Data) {
  let cost = 0, at = Date.now();
  return { cost: () => cost, tick: async () => {
    const [row] = rowsOf<{ size: string }>(await data.db.execute(sql`select coalesce((select sum(size) from media_blobs), 0) + coalesce((select sum(size) from uploads), 0) as size`));
    cost += Number(row!.size) / GB * GB_MONTH * (Date.now() - at) / (30 * 86_400_000); at = Date.now();
  } };
}

test('someone who pays once, uses everything and leaves costs about a dollar at most', quiet(on(async (t, data) => {
  removing(t);
  const paid = meter(data), files = [await t.footage(125), await t.footage(125)];
  await t.s.stripe.setCancelAtPeriodEnd(t.subscription, true);
  await t.pass(31, { step: 0.25, each: paid.tick });
  await t.s.stripe.end(t.subscription);
  // Taking files out, putting them back and sending more, over and over, neither frees room nor wins time.
  let n = 0;
  await t.pass(40, { step: 0.25, each: async () => {
    await paid.tick();
    if (n++ % 4) return;
    for (const path of ['remove', 'restore']) await t.s.request(`/v2/workspaces/${t.id}/storage/${path}`, { json: { media: files } });
    expect((await t.upload(1)).status).toBe(402);
  } });
  expect(await Promise.all(files.map(t.fate))).toEqual(['gone', 'gone']);
  const lost = paid.cost() - AERO_LEAVES;
  console.log(`paid once: $${lost.toFixed(2)} lost`);
  expect(lost).toBeLessThan(1.1);
})), 60_000);

test('coming back each time just before it goes, one month paid in two, costs under 50 cents more a time', quiet(on(async (t, data) => {
  removing(t);
  const paid = meter(data), file = await t.footage(250);
  let { subscription } = t, months = 1;
  for (; ; months++) {
    await t.pass(31, { step: 0.5, each: paid.tick });
    await t.s.stripe.end(subscription);
    if (months === 3) break;
    // Back on the last day.
    await t.pass(29.5, { step: 0.5, each: paid.tick });
    ({ subscription } = await pay(t.s, await checkout(t.s, t.as(t.s.user))));
    await t.pass(0.5, { step: 0.5, each: paid.tick });
    expect(await t.fate(file)).toBe('stored');
  }
  await t.pass(40, { step: 0.5, each: paid.tick });
  expect(await t.fate(file)).toBe('gone');
  const lost = paid.cost() - AERO_LEAVES * months;
  console.log(`one month in two, ${months} times: $${lost.toFixed(2)} lost`);
  expect(lost).toBeLessThan(1.1 + 0.5 * (months - 1));
})), 60_000);

test('extra storage is paid for until it goes, so leaving with a terabyte of it costs no more', quiet(on(async (t, data) => {
  removing(t);
  await t.limit(750, 2250);
  const paid = meter(data);
  expect((await t.upload(1000)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const file = await t.footage(250), more = await t.footage(750);
  await t.pass(30, { step: 0.5, each: paid.tick });
  await t.s.stripe.end(t.subscription);
  await t.pass(50, { step: 0.5, each: paid.tick });
  expect([await t.fate(file), await t.fate(more)]).toEqual(['gone', 'gone']);
  const lost = paid.cost() - AERO_LEAVES - (await t.payments()).reduce((sum, { cents, state }) => sum + (state === 'paid' ? afterFees(cents) : 0), 0);
  console.log(`a terabyte, paid once: $${lost.toFixed(2)} lost`);
  expect(lost).toBeLessThan(1.1);
})), 60_000);

test('delete and restore in a loop frees nothing', quiet(on(async (t, data) => {
  const files = [await t.footage(125), await t.footage(125)], ask = (path: string) => t.s.request(`/v2/workspaces/${t.id}/storage/${path}`, { json: { media: files } }).then((r) => r.status);
  for (let i = 0; i < 5; i++) {
    expect(await ask('remove')).toBe(200);
    expect((await t.storage()).used).toBe(250 * GB);
    expect(await answer(await t.upload(1))).toEqual([413, 'storage_full']);
    await t.pass(3);
    expect(await ask('restore')).toBe(200);
    expect(await answer(await t.upload(1))).toEqual([413, 'storage_full']);
  }
  expect(await Promise.all(files.map(t.fate))).toEqual(['stored', 'stored']);
})), 60_000);

/** The same numbers for the same seed. */
function dice(seed: number) {
  const next = () => { seed = seed + 0x6d2b79f5 | 0; let x = Math.imul(seed ^ seed >>> 15, 1 | seed); x = x + Math.imul(x ^ x >>> 7, 61 | x) ^ x; return ((x ^ x >>> 14) >>> 0) / 4294967296; };
  return { chance: (p: number) => next() < p, below: (n: number) => Math.floor(next() * n) };
}

/** A hundred days in which webhooks are lost, late, repeated and out of order, runs are missed, and Stripe is down at times. */
async function chaos(seed: number, loyal: boolean) {
  const { chance, below } = dice(seed);
  let through = false, ready = false, deaf = false;
  // Every other time, nothing Stripe sends arrives for two months.
  const quietFrom = seed % 2 ? 5 + below(15) : Infinity;
  await quiet(on(async (t, data) => {
    removing(t);
    const { stripe } = t.s, files = [] as string[];
    await t.limit(100);
    ready = true;
    expect((await t.upload(70)).status).toBe(200);
    for (const payment of await t.payments()) if (payment.state !== 'paid') throw new Error('not paid');
    await data.db.execute(sql`delete from uploads`);
    for (const gb of [150, 100, 40, 30]) files.push(await t.footage(gb));
    let sub = t.subscription, unhappy: string | null = null;
    /** Whether Stripe has their money for today. */
    const paid = () => {
      const now = stripe.state.subscriptions.get(sub)!, invoice = stripe.state.invoices.get(now.latest_invoice)!;
      return now.status === 'active' && invoice.status === 'paid' && unhappy !== invoice.id;
    };
    /** Some of what Stripe sent comes again, or at last. */
    const post = async (all = false) => {
      const events = [...stripe.state.events]; through = true;
      for (let i = all ? events.length : below(4); i > 0; i--) await stripe.redeliver((all ? events[i - 1] : events[below(events.length)])!.id);
      through = false;
    };
    for (let day = 0; day < 100; day++) {
      deaf = day >= quietFrom && day < quietFrom + 70;
      const before = await Promise.all(files.map(t.fate)), was = paid();
      stripe.failRequests(null);
      await t.pass(1, { cron: false });
      const now = stripe.state.subscriptions.get(sub)!, over = now.items.data[0].current_period_end * 1000 <= Date.now();
      if (over && now.status !== 'canceled') await (now.cancel_at_period_end ? stripe.end(sub) : loyal || chance(0.6) ? stripe.renew(sub) : stripe.failRenewal(sub));
      if (!loyal && chance(0.04) && paid()) { unhappy = now.latest_invoice; await (chance(0.5) ? stripe.refund(unhappy!) : stripe.dispute(unhappy!)); }
      if (!loyal && chance(0.03) && now.status === 'active') await stripe.setCancelAtPeriodEnd(sub, true);
      if (!loyal && !paid() && chance(0.08)) {
        // They pay again, once Stripe has nothing of theirs that still runs.
        if (stripe.state.subscriptions.get(sub)!.status !== 'canceled') await stripe.end(sub);
        await post(true); through = true;
        const answer = await checkout(t.s, t.as(t.s.user));
        through = false;
        if (answer.status === 200) sub = (await pay(t.s, answer)).subscription;
      }
      await post();
      if (chance(0.03)) stripe.failRequests(/subscriptions|invoices/);
      for (let runs = [0, 1, 1, 1, 2][below(5)]!; runs > 0; runs--) await t.pass(0.01);
      const after = await Promise.all(files.map(t.fate));
      // Money at Stripe for all of the day: nothing got worse.
      if (was && paid()) files.forEach((_, i) => { if (after[i] !== before[i] && after[i] !== 'stored') throw new Error(`seed ${seed}, day ${day}: ${before[i]} became ${after[i]} while paid for`); });
    }
    stripe.failRequests(null); deaf = false;
    await post(true); await t.pass(1);
    if (loyal) expect(await Promise.all(files.map(t.fate))).toEqual(files.map(() => 'stored'));
    else if (paid()) for (const file of files) expect(await t.fate(file)).not.toBe('removed');
  }, { post: async (send) => { if (deaf || !through && ready && chance(0.4)) return 500; const status = await send(); if (ready && chance(0.2)) await send(); return status; } }))();
}
const first = Number(process.env.STORAGE_SEED ?? 1), runs = Number(process.env.STORAGE_RUNS ?? 2);
for (let seed = first; seed < first + runs; seed++) {
  test(`nobody who pays loses a file, whatever arrives when: seed ${seed}`, async () => { await chaos(seed, true); }, 120_000);
  test(`nor someone who comes and goes, while they pay: seed ${seed}`, async () => { await chaos(seed, false); }, 120_000);
}
