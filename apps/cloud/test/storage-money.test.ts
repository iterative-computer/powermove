/* What a lapse can cost, and what it may never do: months of the real scheduled run, with the fake Stripe's own record of
   who paid to check against. `STORAGE_SEED` and `STORAGE_RUNS` try other orders. */
import { expect, spyOn, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { monthlyCents } from '../src/billing/storage';
import type { Data } from '../src/db/client';
import { rowsOf } from '../src/db/list';
import { answer, checkout, pay, signer } from './billing-helpers';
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
  await t.limit(750);
  const paid = meter(data);
  expect((await t.upload(1000)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const file = await t.footage(250), more = await t.footage(750);
  await t.pass(30, { step: 0.5, each: paid.tick });
  await t.s.stripe.end(t.subscription);
  await t.pass(50, { step: 0.5, each: paid.tick });
  expect([await t.fate(file), await t.fate(more)]).toEqual(['gone', 'gone']);
  // It goes once, and isn't put back for being told again.
  expect(rowsOf(await data.db.execute(sql`select 1 from workspace_activity where action = 'footage_back'`))).toEqual([]);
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

/** Files of 10 GB: what the plan holds, and what is past it. */
const PLAN = 25, EXTRA = 10;
/** A hundred days in which webhooks are lost (some for good), late, repeated and out of order, runs are missed, and Stripe
    is down at times. Beside it runs a count of its own of what Stripe has been paid, which the files are held against. */
async function chaos(seed: number, loyal: boolean) {
  const { chance, below } = dice(seed);
  let through = false, ready = false, deaf = false;
  // Every other time, nothing Stripe sends arrives for two months.
  const quietFrom = seed % 2 ? 5 + below(15) : Infinity;
  await quiet(on(async (t, data) => {
    removing(t);
    const { stripe } = t.s, never = new Set<string>(), price = t.s.env.STRIPE_PRICE_STORAGE;
    await t.limit(100);
    ready = true;
    expect((await t.upload(350)).status).toBe(200);
    expect((await t.payments()).map(({ state }) => state)).toEqual(['paid']);
    await data.db.execute(sql`delete from uploads`);
    for (let i = 0; i < PLAN + EXTRA; i++) await t.footage(10);
    const count = async () => {
      const rows = rowsOf<{ removed: boolean }>(await data.db.execute(sql`select w.removed_at is not null as removed from workspace_media w where w.workspace_id = ${t.id}::uuid`));
      return { stored: rows.filter(({ removed }) => !removed).length, kept: rows.length };
    };
    // Some come back within days, and some hardly ever.
    const returning = chance(0.5) ? 0.08 : 0.01;
    let sub = t.subscription, holder = t.s.user, agreed = 100;
    const back = new Set<string>(), asked = new Map<string, number>();
    const invoices = () => [...stripe.state.invoices.values()], ofStorage = () => invoices().filter((invoice) => invoice.metadata?.storage_payment && invoice.status === 'paid');
    const now = () => stripe.state.subscriptions.get(sub)!, latest = () => stripe.state.invoices.get(now().latest_invoice)!;
    /** Whether Stripe has their money for the plan today. */
    const paid = () => now().status === 'active' && latest().status === 'paid' && !back.has(latest().id) && !asked.has(latest().id);
    // Days since it last had it; and the cents they still have for what is past the plan.
    let without = 0, disputed = false, cents = 0, used = 0, planGone = false;
    const seen = new Set<string>();
    const tally = (stored: number) => {
      for (const invoice of ofStorage()) {
        if (!seen.has(invoice.id)) {
          seen.add(invoice.id);
          // Only who agreed to it pays, and for no more than that comes to in 45 days.
          if (ready && invoice.subtotal > Math.ceil(Math.max(agreed, (stored - PLAN) * 10) * 3.75 / 500) * 500) throw new Error(`seed ${seed}: ${invoice.subtotal} cents for ${agreed} GB`);
        }
      }
      if (!paid()) { without++; disputed ||= asked.has(latest().id); }
      used += Math.max(0, stored * 10 - (planGone && !paid() ? 0 : 250)) * 2.5 / 30;
      cents = ofStorage().reduce((sum, { id, subtotal }) => sum + (back.has(id) || asked.has(id) ? 0 : subtotal), 0) - used;
    };
    /** How many files are paid for, or not unpaid for long enough yet. */
    const covered = () => (paid() || without < (disputed ? 7 : 30) ? PLAN : 0) + (cents > 60 ? EXTRA : 0);
    /** Some of what Stripe sent comes again, or at last. */
    const post = async (all = false) => {
      for (const { id } of stripe.state.events) if (!stripe.deliveries.some((sent) => sent.id === id && sent.status === 200) && !never.has(id) && chance(0.1)) never.add(id);
      const events = stripe.state.events.filter(({ id }) => !never.has(id)); through = true;
      for (let i = all ? events.length : below(4); i > 0 && events.length; i--) { const of = all ? i - 1 : chance(0.5) ? below(events.length) : Math.max(0, events.length - 1 - below(8)); await stripe.redeliver(events[of]!.id); }
      through = false;
    };
    /** What someone does in the app, whose answers aren't lost on the way. */
    const act = async <T>(what: () => Promise<T>) => { stripe.failRequests(null); through = true; try { return await what(); } finally { through = false; } };
    const agree = async (gb: number) => { const sign = await signer(t.s, data, holder); return t.s.request('/v2/billing/storage', { json: { limitBytes: gb * GB } }, { ...t.as(holder), ...await sign('raise_storage_limit', { workspaceId: t.id, bytes: String(gb * GB), cents: String(monthlyCents(gb * GB)) }) }); };
    tally(PLAN + EXTRA);
    for (let day = 0; day < 100; day++) {
      deaf = day >= quietFrom && day < quietFrom + 70;
      const before = await count(), could = covered();
      stripe.failRequests(null);
      await t.pass(1, { cron: false });
      const renews = now().items.data[0].current_period_end * 1000 <= Date.now() && now().status !== 'canceled';
      if (renews) await (now().cancel_at_period_end ? stripe.end(sub) : loyal || chance(0.6) ? stripe.renew(sub) : stripe.failRenewal(sub));
      // The bank asks a payment back, at times before we hear it was made, and decides days later; or we give it back.
      const open = [latest(), ...ofStorage()].filter((invoice) => invoice?.status === 'paid' && !back.has(invoice.id) && !asked.has(invoice.id));
      if (chance(renews ? 0.4 : 0.06) && open.length) { const { id } = open[renews ? 0 : below(open.length)]!; asked.set(id, day + 1 + below(loyal ? 5 : 20)); if (id !== latest().id) agreed = 0; await stripe.dispute(id); }
      else if (!loyal && chance(0.03) && open.length) { const { id } = open[below(open.length)]!; back.add(id); if (id !== latest().id) agreed = 0; await stripe.refund(id); }
      for (const [id, until] of asked) if (until <= day) { const won = loyal || chance(0.6); asked.delete(id); if (!won) back.add(id); await stripe.closeDispute(id, won ? 'won' : 'lost'); }
      if (!loyal && chance(0.03) && now().status === 'active') await stripe.setCancelAtPeriodEnd(sub, true);
      if (!loyal && chance(0.04)) stripe.setCard(t.customer, chance(0.5) ? 'pays' : 'declines');
      if (!loyal && chance(0.03)) t.s.env.STRIPE_PRICE_STORAGE = t.s.env.STRIPE_PRICE_STORAGE ? undefined : price;
      if (!loyal && !paid() && !asked.has(latest().id) && chance(returning)) {
        // They pay again, once Stripe has nothing of theirs that still runs.
        if (now().status !== 'canceled') await stripe.end(sub);
        await post(true);
        const answer = await act(() => checkout(t.s, t.as(holder)));
        if (answer.status === 200) { sub = (await act(() => pay(t.s, answer))).subscription; stripe.setCard(t.customer, 'pays'); }
      }
      if (chance(0.03)) {
        // Another owner's card pays from now on: the one before stops being an owner, and leaves something half paid at times.
        const next = holder === t.s.user ? t.other : t.s.user, role = (who: string, is: string) => data.db.execute(sql`update workspace_members set role = ${is} where workspace_id = ${t.id}::uuid and user_id = ${who}`);
        await role(next.id, 'owner'); await role(holder.id, 'member');
        if ((await act(() => t.s.request('/v2/billing/portal', { method: 'POST' }, t.as(next)))).status === 200) {
          holder = next; agreed = 0;
          const card = { id: `pm_${day}`, object: 'payment_method', type: 'card', customer: t.customer };
          stripe.state.paymentMethods.set(card.id, card); now().default_payment_method = card.id;
        } else { await role(holder.id, 'owner'); }
      }
      if (agreed === 0 && chance(0.7) || !loyal && chance(0.03)) { const gb = loyal ? 100 : 100 + below(3) * 50; if ((await act(() => agree(gb))).status === 200) agreed = gb; }
      await post();
      const down = chance(0.03), runs = [0, 1, 1, 1, 2][below(5)]!;
      if (down) stripe.failRequests(/subscriptions|invoices|disputes/);
      tally(before.stored);
      for (let i = 0; i < runs; i++) await t.pass(0.01, { step: 0.01 });
      // By then at least we know they pay.
      if (paid() && runs && !down) { without = 0; disputed = false; planGone = false; }
      const after = await count(), least = Math.min(could, covered());
      if (!paid() && without >= (disputed ? 7 : 30) && after.kept <= EXTRA) planGone = true;
      for (const what of ['stored', 'kept'] as const) if (after[what] < Math.min(before[what], least)) throw new Error(`seed ${seed}, day ${day}: ${after[what]} of ${before[what]} files ${what}, and ${least} paid for (plan ${without} days without, ${Math.round(cents)} cents)`);
    }
    deaf = false;
    if (loyal) {
      // One month more, whose payment the bank asks back at once, and leaves with us.
      stripe.failRequests(null);
      for (const [id] of asked) { asked.delete(id); await stripe.closeDispute(id, 'won'); }
      while (now().items.data[0].current_period_end * 1000 > Date.now()) await t.pass(1);
      await stripe.renew(sub);
      const { id } = latest();
      await stripe.dispute(id); await t.pass(2, { each: post });
      await stripe.closeDispute(id, 'won'); await t.pass(3, { each: post });
    }
    await post(true); stripe.failRequests(null); t.s.env.STRIPE_PRICE_STORAGE = price;
    const whole = paid() && now().items.data[0].current_period_start * 1000 < Date.now() - 4 * 86_400_000;
    await t.pass(2);
    if (!paid() || !whole) return;
    // Whatever was never heard of: they have what they pay for.
    const last = await count(), credits = (await (await t.s.request('/v2/billing', {}, t.as(holder))).json() as any).credits;
    expect({ seed, credits: credits.included, stored: last.stored }).toEqual({ seed, credits: 2000, stored: loyal ? PLAN + EXTRA : cents > 60 ? last.kept : expect.any(Number) as never });
  }, { post: async (send) => { if (deaf || !through && ready && chance(0.4)) return 500; const status = await send(); if (ready && chance(0.2)) await send(); return status; } }))();
}
const first = Number(process.env.STORAGE_SEED ?? 1), runs = Number(process.env.STORAGE_RUNS ?? 2);
for (let seed = first; seed < first + runs; seed++) {
  test(`nobody who pays loses a file, whatever arrives when: seed ${seed}`, async () => { await chaos(seed, true); }, 120_000);
  test(`nor someone who comes and goes, while they pay: seed ${seed}`, async () => { await chaos(seed, false); }, 120_000);
}
