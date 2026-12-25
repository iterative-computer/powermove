/* What is past the plan, and what becomes of it, is a matter of the plan a workspace has now: each plan after each other,
   with money left for storage and without, and each way a plan can stop. */
import { expect, spyOn, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import type { Data } from '../src/db/client';
import { storageAccounts, storageLapses, storageRemovals, workspaceMembers } from '../src/db/schema';
import { storageBalance } from '../src/billing/storage';
import { runGc } from '../src/gc';
import { checkout, invoiceOf, pay } from './billing-helpers';
import { GB, on, type Studio } from './storage-fixture';

type On = 'aero' | 'aerolite' | null;
const HOLDS = { aero: 250, aerolite: 10 }, holds = (plan: On) => plan ? HOLDS[plan] : 0;
const quiet = (run: () => Promise<void>) => async () => {
  const spies = (['warn', 'error'] as const).map((what) => spyOn(console, what).mockImplementation(() => {}));
  try { await run(); } finally { for (const spy of spies) spy.mockRestore(); }
};

/** One person's workspace with 300 GB in it, 50 of them past Aero, and the way from one plan to another. */
async function scene(t: Studio, data: Data, money: boolean) {
  (t.s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '1';
  await data.db.delete(workspaceMembers).where(eq(workspaceMembers.userId, t.other.id));
  if (money) { await t.limit(100); expect((await t.upload(300)).status).toBe(200); await data.db.execute(sql`delete from uploads`); }
  const small = await t.footage(8), middle = await t.footage(42), large = await t.footage(250);
  let sub = t.subscription, plan: On = 'aero';
  const live = () => t.s.stripe.state.subscriptions.get(sub)!, balance = () => storageBalance(data.db, t.id);
  const go = async (to: On) => {
    if (to === plan) return;
    if (!to) await t.s.stripe.end(sub);
    else if (plan) await t.s.stripe.switchPlan(sub, `powermove_${to}_monthly`);
    else sub = (await pay(t.s, await checkout(t.s, t.as(t.s.user), to))).subscription;
    plan = to;
  };
  /** Files that left, their hold and all. */
  const drop = async (...files: string[]) => { for (const sha of files) for (const table of ['project_media', 'workspace_media']) await data.db.execute(sql`delete from ${sql.raw(table)} where sha256 = ${sha}`); };
  /** Days of it, each held against the plan: nothing it holds is charged for, or about to go. */
  const pass = (days: number) => t.pass(days, { each: async () => {
    if (plan && live().items.data[0].current_period_end * 1000 <= Date.now()) await t.s.stripe.renew(sub);
    const { used, extra } = await t.storage(), past = Math.max(0, used - holds(plan) * GB);
    expect(extra.stored).toBeLessThanOrEqual(past);
    if (past) return;
    const before = await balance();
    await runGc(data, t.s.env); await t.s.stripe.settled();
    expect([await balance(), extra.paidUntil, (await t.storage()).ending]).toEqual([before, null, null]);
  } });
  return { small, middle, large, go, drop, pass, balance, live, sub: () => sub };
}

for (const money of [true, false]) for (const from of ['aero', 'aerolite', null] as On[]) for (const to of ['aero', 'aerolite', null] as On[]) {
  test(`${from ?? 'no plan'}, then ${to ?? 'none'}, ${money ? 'with' : 'without'} money left for storage`, quiet(on(async (t, data) => {
    const s = await scene(t, data, money);
    await s.go(from); await s.pass(1); await s.go(to); await s.pass(1);
    await s.drop(s.large);
    await s.pass(38);
    // 50 GB are left: what the plan holds stays for good, and the rest as long as there is money for it.
    expect([await t.fate(s.small), await t.fate(s.middle)]).toEqual([to || money ? 'stored' : 'gone', to === 'aero' || money ? 'stored' : 'gone']);
    // Without the middle one all of it fits the smallest plan.
    await s.drop(s.middle); await s.pass(3);
    if (to) expect([await t.fate(s.small), (await t.storage()).ending]).toEqual(['stored', null]);
  })), 30_000);
}

for (const plan of ['aero', 'aerolite'] as const) for (const how of ['ending', 'past due', 'disputed'] as const) {
  test(`${plan} that is ${how}: what it held has its days, and stays when it is paid for again`, quiet(on(async (t, data) => {
    const s = await scene(t, data, true), had = async () => (await t.storage()).extra.stored / GB;
    await s.go(plan); await s.pass(1); await s.drop(s.large, s.middle); await s.pass(1);
    const invoice = invoiceOf(t.s, s.sub()), before = await s.balance();
    if (how === 'ending') { await t.s.stripe.setCancelAtPeriodEnd(s.sub(), true); await t.pass(3); expect([await had(), (await t.storage()).ending]).toEqual([0, null]); await s.go(null); }
    else if (how === 'past due') await t.s.stripe.failRenewal(s.sub());
    else await t.s.stripe.dispute(invoice);
    await t.pass(5);
    expect((await t.storage()).ending.why).toBe('plan');
    expect([await t.fate(s.small), await had(), await s.balance()]).toEqual(['stored', 0, before]);
    if (how === 'ending') await s.go(plan);
    else if (how === 'past due') await t.s.stripe.renew(s.sub());
    else await t.s.stripe.closeDispute(invoice, 'won');
    await s.pass(12);
    expect([await t.fate(s.small), await s.balance(), (await t.storage()).ending]).toEqual(['stored', before, null]);
  })), 30_000);
}

test('an end written down for what the plan holds is taken back by the next run, with what had left', quiet(on(async (t, data) => {
  const s = await scene(t, data, true), long = (days: number) => new Date(Date.now() - days * 86_400_000);
  await s.go('aerolite'); await s.drop(s.large, s.middle);
  await data.db.update(storageAccounts).set({ pastBytes: 50 * GB });
  await data.db.insert(storageLapses).values({ workspaceId: t.id, part: 'extra', since: long(40), dueAt: long(1), limitBytes: 0, disputed: false, told: 3, firstToldAt: long(20), toldAt: long(2), seenAt: long(0) });
  await data.db.insert(storageRemovals).values({ workspaceId: t.id, sha256: s.small, size: 8 * GB, plannedAt: long(2) });
  await runGc(data, t.s.env);
  expect([await t.fate(s.small), (await t.storage()).ending, await data.db.select().from(storageRemovals)]).toEqual(['stored', null, []]);
  // And once it was out.
  await data.db.insert(storageRemovals).values({ workspaceId: t.id, sha256: s.small, size: 8 * GB, plannedAt: long(3), doneAt: long(1) });
  await data.db.execute(sql`update workspace_media set removed_at = now() - interval '29 days' where sha256 = ${s.small}`);
  await data.db.execute(sql`update project_media set state = 'removed' where sha256 = ${s.small}`);
  await s.pass(4);
  expect([await t.fate(s.small), await data.db.select().from(storageRemovals)]).toEqual(['stored', []]);
})), 30_000);

test('money that would last longer than any date has a date all the same', quiet(on(async (t, data) => {
  const s = await scene(t, data, true);
  await s.drop(s.small, s.middle); await t.footage(1 / GB);
  await t.run();
  const { extra } = await t.storage();
  expect([extra.stored, extra.paidUntil]).toEqual([1, expect.stringMatching(/^\d{4}-/)]);
  await s.go(null); await t.pass(3);
  expect((await t.storage()).ending).not.toBeNull();
  expect((await data.db.select().from(storageLapses)).map(({ part }) => part).sort()).toEqual(['extra', 'plan']);
})), 30_000);
