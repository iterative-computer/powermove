import { expect, spyOn, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { user } from '../src/db/auth-schema';
import { notices, projectMedia, projects, storageLapses, storageRemovals, workspaceActivity } from '../src/db/schema';
import { runGc } from '../src/gc';
import { runLapses } from '../src/lapse';
import { sha256Hex } from '@powermove/registry/git';
import { giveMedia } from '../src/media/store';
import { sweepStorage } from '../src/sweep';
import { answer, checkout, elsewhere, invoiceOf, later, pay, state, unheard } from './billing-helpers';
import { withData } from './db';
import { loopsOf } from './loops';
import { GB, on, type Studio } from './storage-fixture';
import { bytesOf, commitOf, mediaForm, pushed, studio as sync, type Files } from './sync-fixture';

const fates = (t: Studio, files: string[]) => Promise.all(files.map(t.fate));
/** Stripe renews the plan each month, for `pass`. */
const renews = (t: Studio) => async () => { if (t.s.stripe.state.subscriptions.get(t.subscription)!.items.data[0].current_period_end * 1000 <= Date.now()) await t.s.stripe.renew(t.subscription); };
const removing = (t: Studio) => { (t.s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '1'; };
/** Ends the plan as Stripe does, and says so. */
const leave = (t: Studio) => t.s.stripe.end(t.subscription);
const ending = async (t: Studio) => { const { ending } = await t.storage(); return ending && [ending.why, Math.round((Date.parse(ending.at) - Date.now()) / 86_400_000)]; };

test('nothing is taken, and nobody is told so, unless taking is switched on: it only logs what it would take', on(async (t, data) => {
  const file = await t.footage(100), warned = spyOn(console, 'warn').mockImplementation(() => {});
  try {
    await leave(t); await t.pass(120);
    expect(await t.fate(file)).toBe('stored');
    expect(t.mails()).toEqual([]);
    expect(await ending(t)).toBeNull();
    expect(warned.mock.calls.filter(([what]) => what === 'storage: would be removed').map(([, what]) => what)).toEqual([{ workspace: t.id, files: 1, bytes: 100 * GB, due: [expect.stringMatching(/^plan /)] }]);
    // Switched on that late, its people still get their reminders first, and all the time those give them.
    removing(t); await t.pass(7);
    expect(await t.fate(file)).toBe('stored');
    expect(t.mails().length).toBeGreaterThanOrEqual(2);
    await t.pass(3);
    expect(await t.fate(file)).toBe('removed');
    // Switched off again, what isn't gone yet comes back.
    (t.s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '0';
    await runGc(data, t.s.env);
    expect(await t.fate(file)).toBe('stored');
  } finally { warned.mockRestore(); }
}));

test('a plan that ends: 30 days, three reminders to everyone in the project, then the footage goes and the edit stays', on(async (t, data) => {
  removing(t);
  const file = await t.footage(200);
  await data.db.execute(sql`insert into objects (sha, type, size, sha256) values (${'a'.repeat(40)}, 'blob', 1000, ${'a'.repeat(64)})`);
  await data.db.execute(sql`insert into workspace_objects (workspace_id, sha, size, added_by, by_guest) values (${t.id}::uuid, ${'a'.repeat(40)}, 1000, ${t.s.user.id}, false)`);
  await leave(t); await runGc(data, t.s.env);
  expect(await ending(t)).toEqual(['plan', 30]);
  expect(await answer(await t.upload(1))).toEqual([402, 'plan_required']);
  await t.pass(29);
  // Until then anyone in the project can still have it.
  expect(await t.fate(file)).toBe('stored');
  const told = (await data.db.select().from(notices)).filter(({ kind }) => kind === 'footage_ending');
  for (const who of [t.s.user, t.other, t.guest]) expect(told.filter(({ userId }) => userId === who.id).length).toBe(3);
  // How much there is isn't a guest's to know.
  expect(JSON.stringify(told.filter(({ userId }) => userId === t.guest.id))).not.toContain('bytes');
  expect(t.mails().filter(({ to }) => to === 'jude@example.com').length).toBe(3);
  expect(t.mails().filter(({ to }) => to === 'guest@example.com').length).toBe(1);
  expect(t.mails().find(({ to }) => to === 'guest@example.com')!.text).not.toContain('GB');
  await t.pass(1);
  expect(await t.fate(file)).toBe('removed');
  expect((await data.db.select().from(workspaceActivity)).map(({ action }) => action)).toContain('footage_removed');
  await t.pass(4);
  expect(await t.fate(file)).toBe('gone');
  // The edit is still there, and nobody hears of it again.
  expect((await data.db.execute(sql`select 1 from workspace_objects where workspace_id = ${t.id}::uuid and dropped_at is null`) as unknown as { rows: unknown[] }).rows.length).toBe(1);
  const mails = t.mails().length;
  await t.pass(30);
  expect(t.mails().length).toBe(mails);
  expect(await data.db.select().from(storageLapses)).toEqual([]);
}));

test('paying in time undoes it all, before or just after the footage went, and the next time starts over', on(async (t, data) => {
  removing(t);
  const files = [await t.footage(100), await t.footage(50)];
  await leave(t); await t.pass(20);
  const again = await pay(t.s, await checkout(t.s, t.as(t.s.user)));
  // Said as soon as it is paid, not with the next run.
  expect(await ending(t)).toBeNull();
  await runGc(data, t.s.env);
  expect([await ending(t), ...await fates(t, files)]).toEqual([null, 'stored', 'stored']);
  await t.s.stripe.end(again.subscription); await runGc(data, t.s.env);
  await t.pass(29);
  expect(await fates(t, files)).toEqual(['stored', 'stored']);
  await t.pass(1);
  expect(await fates(t, files)).toEqual(['removed', 'removed']);
  // Can't be put back by hand without paying, but the payment itself does it.
  expect(await (await t.s.request(`/v2/workspaces/${t.id}/storage/restore`, { json: { media: files } })).json()).toEqual({ restored: [] } as never);
  await t.pass(1);
  await pay(t.s, await checkout(t.s, t.as(t.s.user)));
  expect(await fates(t, files)).toEqual(['stored', 'stored']);
  await t.pass(20);
  expect(await fates(t, files)).toEqual(['stored', 'stored']);
  expect(await data.db.select().from(storageRemovals)).toEqual([]);
}));

test('a smaller plan: only what no longer fits goes, held files first, then the projects changed longest ago', on(async (t, data) => {
  removing(t);
  const [older] = await data.db.insert(projects).values({ documentId: 'older', name: 'Older', workspaceId: t.id, createdBy: t.s.user.id, updatedAt: new Date(Date.now() - 86_400_000) }).returning();
  const newest = await t.footage(6), old = await t.footage(30, older!.id), held = await t.footage(20);
  await t.s.stripe.switchPlan(t.subscription, 'powermove_aerolite_monthly');
  const each = renews(t);
  await t.pass(20, { each });
  await data.db.execute(sql`update workspace_media set removed_at = now() where sha256 = ${held}`);
  await data.db.execute(sql`update project_media set state = 'removed' where sha256 = ${held}`);
  await t.pass(9, { each });
  // It's still theirs until then, whatever the plan.
  expect(await fates(t, [newest, old, held])).toEqual(['stored', 'stored', 'removed']);
  await t.pass(5, { each });
  expect(await fates(t, [newest, old, held])).toEqual(['stored', 'gone', 'gone']);
  await t.pass(60, { each });
  expect(await t.fate(newest)).toBe('stored');
}));

test('a disputed plan has 7 days, and winning it back in time keeps everything; a refund has 30', on(async (t, data) => {
  removing(t);
  const file = await t.footage(10), invoice = invoiceOf(t.s, t.subscription);
  await t.s.stripe.dispute(invoice); await runGc(data, t.s.env);
  expect(await ending(t)).toEqual(['plan', 7]);
  await t.pass(6);
  expect(await t.fate(file)).toBe('stored');
  await t.pass(1);
  expect(await t.fate(file)).toBe('removed');
  await t.s.stripe.closeDispute(invoice, 'won'); await t.pass(1);
  expect([await t.fate(file), await ending(t)]).toEqual(['stored', null]);
  await t.s.stripe.refund(invoice); await runGc(data, t.s.env);
  expect(await ending(t)).toEqual(['plan', 30]);
}));

test('a second subscription that is undone, or disputed, ends nothing; a dispute of the plan beside it is still one', on(async (t, data) => {
  removing(t);
  const file = await t.footage(10);
  await later();
  const session = await elsewhere(t.s, t.customer);
  await t.s.stripe.pay(session);
  const subscription = t.s.stripe.state.sessions.get(session)!.subscription as string;
  expect(t.s.stripe.state.subscriptions.get(subscription)!.status).toBe('canceled');
  await t.s.stripe.dispute(invoiceOf(t.s, subscription)); await runGc(data, t.s.env);
  expect([await t.fate(file), await ending(t)]).toEqual(['stored', null]);
  await t.s.stripe.dispute(invoiceOf(t.s, t.subscription)); await runGc(data, t.s.env);
  expect(await ending(t)).toEqual(['plan', 7]);
}));

test('storage past the plan lasts as long as what was paid for it; the plan keeps the rest', on(async (t, data) => {
  removing(t);
  await t.limit(100);
  const kept = await t.footage(240); await t.pass(0.01);
  await data.db.execute(sql`update projects set updated_at = now() + interval '1 day'`);
  const [older] = await data.db.insert(projects).values({ documentId: 'older', name: 'Older', workspaceId: t.id, createdBy: t.s.user.id, updatedAt: new Date(0) }).returning();
  expect((await t.upload(60)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const past = await t.footage(60, older!.id);
  // $5 for 50 GB is 120 days. The card declines from now on.
  t.s.stripe.setCard(t.customer, 'declines');
  const each = renews(t);
  await t.pass(110, { each });
  expect(await fates(t, [kept, past])).toEqual(['stored', 'stored']);
  expect(await ending(t)).toEqual(['extra', 10]);
  expect(await answer(await t.upload(1))).toEqual([402, 'payment_needed']);
  // Any other word from Stripe leaves the day as it was, and what is written down to go to the scheduled run.
  const before = await data.db.select().from(storageLapses);
  await t.s.stripe.renew(t.subscription);
  expect(await data.db.select().from(storageLapses)).toEqual(before);
  await t.pass(16, { each });
  expect(await fates(t, [kept, past])).toEqual(['stored', 'gone']);
}));

test('extra storage paid for by hand is said to go on at once', on(async (t) => {
  removing(t);
  await t.limit(100); await t.footage(240); await t.pass(0.01);
  expect((await t.upload(60)).status).toBe(200);
  await t.footage(60);
  t.s.stripe.setCard(t.customer, 'declines');
  await t.pass(110, { each: renews(t) });
  expect((await ending(t))?.[0]).toBe('extra');
  await t.s.stripe.payInvoice((await t.payments()).at(-1)!.invoiceId!);
  expect(await ending(t)).toBeNull();
}));

test('whatever is unclear keeps it: Stripe says it is paid, or nothing; mail fails; runs stopped for days', on(async (t, data) => {
  removing(t);
  const error = spyOn(console, 'error').mockImplementation(() => {});
  try {
    const file = await t.footage(100), late = () => t.pass(1);
    await leave(t);
    // Nobody could be told.
    loopsOf(t.s.env).down = true;
    await t.pass(45);
    expect(await t.fate(file)).toBe('stored');
    loopsOf(t.s.env).down = false;
    // Taken by Loops all the same, for an address it no longer sends to; then it doesn't say whether it does.
    const loops = loopsOf(t.s.env), addresses = (await data.db.select({ email: user.email }).from(user)).map(({ email }) => email);
    for (const email of addresses) loops.blocked.add(email);
    await t.pass(12);
    expect(await t.fate(file)).toBe('stored');
    loops.blocked.clear(); loops.aboutBlocks = 500;
    await t.pass(12);
    expect(await t.fate(file)).toBe('stored');
    loops.aboutBlocks = null;
    // Told, but Stripe doesn't answer.
    t.s.stripe.failRequests(/./); await t.pass(4);
    expect(await t.fate(file)).toBe('stored');
    // No run for days: whoever is over starts again.
    t.s.stripe.failRequests(null); await t.pass(3, { cron: false }); await t.pass(29);
    expect(await t.fate(file)).toBe('stored');
    // It went, and Stripe is down when its bytes would go.
    await t.pass(2);
    expect(await t.fate(file)).toBe('removed');
    t.s.stripe.failRequests(/./); await t.pass(4);
    expect(await t.fate(file)).toBe('removed');
    // Someone paid meanwhile, and we never heard: asking says so.
    await data.db.execute(sql`create function deaf() returns trigger language plpgsql as 'begin return null; end'`);
    await data.db.execute(sql`create trigger deaf before insert or update on subscriptions for each row execute function deaf()`);
    t.s.stripe.failRequests(null);
    await pay(t.s, await checkout(t.s, t.as(t.s.user)));
    await late();
    expect(await t.fate(file)).toBe('stored');
    await t.pass(10);
    expect(await t.fate(file)).toBe('stored');
    expect(error.mock.calls.some(([what]) => what === 'storage: Stripe says it is paid for')).toBe(true);
  } finally { error.mockRestore(); await data.db.execute(sql`drop function if exists deaf cascade`); }
}));

test('a file that went and is sent again is the workspace\'s own; the sweep alone never deletes what a lapse took', on(async (t, data) => {
  removing(t);
  const file = await t.footage(100);
  await leave(t); await t.pass(31);
  expect(await t.fate(file)).toBe('removed');
  await t.pass(5, { cron: false });
  await sweepStorage(data, t.s.env.MEDIA);
  expect(await t.fate(file)).toBe('removed');
  await pay(t.s, await checkout(t.s, t.as(t.s.user)));
  await data.db.update(storageRemovals).set({ doneAt: new Date() }).where(eq(storageRemovals.sha256, file));
  expect(await t.fate(file)).toBe('stored');
  await t.pass(3);
  expect(await t.fate(file)).toBe('stored');
}));

test('a file that went comes back with the payment though it was sent again and left, or is still waiting for a push', on(async (t, data) => {
  removing(t);
  const [next] = await data.db.insert(projects).values({ documentId: 'next', name: 'Next', workspaceId: t.id, createdBy: t.s.user.id }).returning();
  const files = [await t.footage(100), await t.footage(50)], send = (file: string) => giveMedia(data.db, { projectId: next!.id, workspaceId: t.id, as: 'owner' }, t.s.user.id, [file]);
  await leave(t); await t.pass(31);
  expect(await fates(t, files)).toEqual(['removed', 'removed']);
  await send(files[0]!); await t.pass(1.1, { step: 1.1 }); await send(files[1]!);
  await pay(t.s, await checkout(t.s, t.as(t.s.user)));
  await t.pass(3);
  expect(await fates(t, files)).toEqual(['stored', 'stored']);
  expect(await data.db.select().from(storageRemovals)).toEqual([]);
}));

test('what only old versions use goes before what the newest does, whichever changed last', () => withData(async (data) => {
  const s = await sync(data), old = bytesOf('old'), now = bytesOf('now'), [was, is] = [await sha256Hex(old), await sha256Hex(now)];
  const asset = (sha256: string): Files => ({ 'assets/a.json': JSON.stringify({ kind: 'asset', id: 'a', media: { sha256, length: 3 }, value: { name: 'a.mov' } }) });
  const one = await commitOf(asset(was)), two = await commitOf(asset(is), [one.commit]);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([old, now]));
  expect((await pushed(s.owner, s.film, null, one)).status).toBe(200);
  expect((await pushed(s.owner, s.film, one.commit, two)).status).toBe(200);
  // 6 GB each, and a plan that holds 10.
  await data.db.execute(sql`update workspace_media set size = 6000000000`);
  await data.db.execute(sql`update subscriptions set plan = 'aerolite', current_period_end = now() + interval '1 year'`);
  (s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '1';
  const run = () => runLapses(data, s.env), age = () => data.db.execute(sql`update storage_lapses set since = since - interval '40 days', due_at = now() - interval '1 day', told = 3, first_told_at = now() - interval '20 days', told_at = now() - interval '2 days'`);
  await run(); await age(); await run();
  await data.db.execute(sql`update storage_removals set planned_at = now() - interval '2 days'`);
  await run();
  const state = Object.fromEntries((await data.db.select({ sha: projectMedia.sha256, state: projectMedia.state }).from(projectMedia)).map(({ sha, state }) => [sha, state]));
  expect(state).toEqual({ [was]: 'removed', [is]: 'stored' });
  // Once there is room, the edit goes on without it.
  await data.db.execute(sql`update workspace_media set size = 1`);
  await data.db.execute(sql`update subscriptions set plan = 'aero'`);
  const three = await commitOf({ ...asset(is), b: '1' }, [two.commit]);
  expect(await pushed(s.owner, s.film, two.commit, three)).toMatchObject({ status: 200 });
}));

test('a finished project lets its footage go and keeps its edit, until an owner puts it back', on(async (t, data) => {
  const [next] = await data.db.insert(projects).values({ documentId: 'next', name: 'Next', workspaceId: t.id, createdBy: t.s.user.id }).returning();
  const own = await t.footage(100), shared = await t.footage(50), finish = (who = t.s.user) => t.s.request(`/v2/projects/${t.film}/finish`, { method: 'POST' }, who.headers);
  await data.db.execute(sql`insert into project_media (project_id, sha256, size, state, by, role) values (${next!.id}::uuid, ${shared}, ${50 * GB}, 'stored', ${t.s.user.id}, 'owner')`);
  expect(await answer(await finish(t.guest))).toEqual([403, 'owners_only']);
  expect(await (await finish()).json()).toMatchObject({ removed: [own], bytes: 100 * GB } as never);
  expect([await t.fate(own), await t.fate(shared)]).toEqual(['removed', 'stored']);
  expect((await data.db.select().from(notices)).map(({ kind, userId }) => [kind, userId]).sort()).toEqual([['project_finished', t.other.id], ['project_finished', t.guest.id]].sort());
  // It takes up room for as long as it is held.
  expect(await t.storage()).toMatchObject({ used: 150 * GB, ending: null });
  expect(await (await t.s.request(`/v2/workspaces/${t.id}/storage/restore`, { json: { media: [own] } })).json()).toEqual({ restored: [own] } as never);
  expect(await t.fate(own)).toBe('stored');
  await finish(); await t.pass(32);
  expect([await t.fate(own), await t.fate(shared), (await t.storage()).used]).toEqual(['gone', 'stored', 50 * GB]);
}));

test('edits and extensions have an end too, far past what any come to', () => withData(async (data) => {
  const s = await sync(data);
  for (let i = 1; i < 4; i++) {
    await data.db.execute(sql`insert into objects (sha, type, size, sha256) values (${String(i).repeat(40)}, 'blob', 1700000000, ${String(i).repeat(64)})`);
    await data.db.execute(sql`insert into workspace_objects (workspace_id, sha, size, added_by, by_guest) values (${s.workspace}::uuid, ${String(i).repeat(40)}, 1700000000, ${s.owner.id}, false)`);
  }
  const { objects } = await commitOf({ a: '1' });
  expect(await s.owner.send(s.film, objects)).toMatchObject({ status: 413, body: { error: { code: 'storage_full', limit: 5e9 } } });
}));

test('what is still prepaid outlives the plan: only the plan\'s part goes with it, and the rest once nothing is left of its money', on(async (t, data) => {
  removing(t);
  await t.limit(100);
  expect((await t.upload(300)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const [older] = await data.db.insert(projects).values({ documentId: 'older', name: 'Older', workspaceId: t.id, createdBy: t.s.user.id, updatedAt: new Date(0) }).returning();
  const planned = [await t.footage(150, older!.id), await t.footage(100, older!.id)], extra = await t.footage(50);
  // $5 for 50 GB is 120 days.
  await leave(t); await t.pass(36);
  expect([...await fates(t, planned), await t.fate(extra)]).toEqual(['gone', 'gone', 'stored']);
  expect((await ending(t))?.[0]).toBe('extra');
  await t.pass(80);
  expect(await t.fate(extra)).toBe('stored');
  await t.pass(14);
  expect(await t.fate(extra)).toBe('gone');
}), 20_000);

test('money left for storage pays for footage the plan held, once the plan\'s days are up', on(async (t, data) => {
  removing(t);
  await t.limit(100);
  expect((await t.upload(300)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const file = await t.footage(100);
  // $5 for 100 GB is sixty days, and the plan's own days cost none of it.
  await t.run(); await leave(t); await t.pass(60);
  expect(await t.fate(file)).toBe('stored');
  expect((await ending(t))?.[0]).toBe('extra');
  await t.pass(26);
  expect(await t.fate(file)).toBe('stored');
  await t.pass(10);
  expect(await t.fate(file)).toBe('gone');
}), 20_000);

test('a dispute we won keeps everything, though word of it was lost', on(async (t, data) => {
  removing(t);
  await t.limit(100);
  expect((await t.upload(300)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const files = [await t.footage(250), await t.footage(50)], plan = invoiceOf(t.s, t.subscription), [storage] = await t.payments();
  await t.s.stripe.dispute(plan); await t.s.stripe.dispute(storage!.invoiceId!);
  await t.pass(3);
  expect(await ending(t)).not.toBeNull();
  // Lost before anything went, and again once it had.
  await unheard(t.s, async () => { await t.s.stripe.closeDispute(plan, 'won'); await t.s.stripe.closeDispute(storage!.invoiceId!, 'won'); }); await t.pass(12);
  expect(await fates(t, files)).toEqual(['stored', 'stored']);
  // What it brought lasts for as long as it did. After a dispute the cardholder agrees again before more is charged.
  expect(await ending(t)).toEqual(['extra', 109]);
  await t.s.stripe.dispute(plan); await t.pass(8);
  expect(await t.fate(files[0]!)).toBe('removed');
  await unheard(t.s, () => t.s.stripe.closeDispute(plan, 'won')); await t.pass(1);
  expect([await t.fate(files[0]!), (await ending(t))?.[0]]).toEqual(['stored', 'extra']);
}), 20_000);

test('renewals we never heard of are found at Stripe: no reminders, the month\'s credits, and a later end has all of its days', on(async (t) => {
  removing(t);
  const file = await t.footage(100), each = renews(t);
  await unheard(t.s, () => t.pass(70, { each }));
  expect([await ending(t), t.mails().length, await t.fate(file)]).toEqual([null, 0, 'stored']);
  expect(await state(t.s, t.as(t.s.user))).toMatchObject({ status: 'active', credits: { included: 2000, remaining: 2000 } });
  await leave(t); await t.pass(30);
  expect([await t.fate(file), await ending(t)]).toEqual(['stored', ['plan', 1]]);
}), 20_000);

test('extra storage that isn\'t sold any more isn\'t charged for, and ends when what was paid is used up', on(async (t, data) => {
  removing(t);
  await t.limit(100);
  expect((await t.upload(300)).status).toBe(200);
  await data.db.execute(sql`delete from uploads`);
  const [older] = await data.db.insert(projects).values({ documentId: 'older', name: 'Older', workspaceId: t.id, createdBy: t.s.user.id, updatedAt: new Date(0) }).returning();
  const kept = await t.footage(250), past = await t.footage(50, older!.id), each = renews(t);
  // A payment that failed is under way as the price goes.
  t.s.stripe.setCard(t.customer, 'declines'); await t.pass(95, { each });
  expect((await t.payments()).map(({ state }) => state)).toEqual(['paid', 'open']);
  t.s.stripe.setCard(t.customer, 'pays'); t.s.env.STRIPE_PRICE_STORAGE = undefined;
  await t.pass(40, { each });
  expect((await t.payments()).map(({ state }) => state)).toEqual(['paid', 'void']);
  expect(await fates(t, [kept, past])).toEqual(['stored', 'gone']);
}), 20_000);
