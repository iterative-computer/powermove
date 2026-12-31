/* Renders in the cloud with several at the same moment: presses, drivers, a machine and its person, our sweep. Like
   races.test.ts these need a real Postgres (TEST_DATABASE_URL), here with a connection for each who asks. */
import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { drizzle } from 'drizzle-orm/node-postgres';
import { Pool } from 'pg';
import { cloudAttempts, cloudFiles, cloudRenders, creditLedger, uploads } from '../src/db/schema';
import { tables, type Data, type Db } from '../src/db/client';
import { said, studio as made, type Studio } from './cloud-fixture';
import { clocked, setClock, withData } from './db';
import { film, machine } from './machines';
import { bytesOf } from './sync-fixture';

const url = process.env.TEST_DATABASE_URL, ROUNDS = 12;
const race = (name: string, body: (s: Studio, db: Db) => Promise<void>) => test.skipIf(!url)(name, () => withData(async (data) => {
  const pool = new Pool({ connectionString: clocked(url!), max: 16 }), wide = drizzle(pool, { schema: tables });
  const many: Data = { ...data, db: wide as unknown as Db, authDb: () => wide as unknown as Db, tx: (work) => wide.transaction((tx) => work(tx as unknown as Db)) };
  try { await body(await made(many), many.db); } finally { await setClock(data); await pool.end(); }
}), 60_000);
const all = <T>(count: number, one: (n: number) => Promise<T>) => Promise.all(Array.from({ length: count }, (_, n) => one(n)));
const codes = (answers: { status: number; body: any }[]) => answers.map((answer) => said(answer)).sort();
/** What each render left in the ledger: one line for its hold or its spend, and at most one that pays it back. */
const lines = async (db: Db, id: string) => (await db.select().from(creditLedger).where(sql`${creditLedger.idempotencyKey} like ${`%render:${id}`}`)).map(({ kind }) => kind).sort();
const credit = (s: Studio, db: Db, credits: number) => db.update(creditLedger).set({ credits }).where(eq(creditLedger.workspaceId, s.workspace));

race('one press sent from two tabs is one render, and money for one is held once', async (s, db) => {
  await credit(s, db, 15);
  for (let round = 0; round < ROUNDS; round++) {
    const id = crypto.randomUUID(), same = await all(3, () => s.press(s.member, { id }));
    expect(same.map(({ status, body }) => [status, body.id])).toEqual(Array(3).fill([200, id]));
    expect(await lines(db, id)).toEqual(['hold']);
    await s.member.ask('POST', s.at(id, '/cancel'));
    // Two people, and credits for one.
    const both = await Promise.all([s.press(s.member), s.press(s.owner)]);
    expect(codes(both)).toEqual([[200, undefined], [402, 'credits_exhausted']]);
    expect(await s.credits()).toMatchObject({ used: 0, held: 11, extraHeld: 0 });
    await Promise.all([s.member, s.owner].map((who, n) => who.ask('POST', s.at(both[n]!.id, '/cancel'))));
    expect(await s.credits()).toMatchObject({ used: 0, held: 0 });
  }
});

race('nobody is let past their limit by asking twice at once', async (s, db) => {
  s.priced(({ limits }) => { limits.person = 2; });
  for (let round = 0; round < ROUNDS; round++) {
    const pressed = await all(4, () => s.press(s.member));
    expect(codes(pressed)).toEqual([[200, undefined], [200, undefined], [409, 'limit_reached'], [409, 'limit_reached']]);
    await Promise.all(pressed.filter(({ status }) => status === 200).map(({ id }) => s.member.ask('POST', s.at(id, '/cancel'))));
  }
  expect(await db.$count(creditLedger, eq(creditLedger.kind, 'hold'))).toBe(0);
});

race('drivers at the same moment order one machine for each, and none past a limit', async (s, db) => {
  s.priced(({ limits }) => { limits.person = 20; limits.machines = 5; limits.workspace = 3; });
  for (let round = 0; round < ROUNDS; round++) {
    const ids = [...await all(3, () => s.waiting(s.member)), ...await all(2, () => s.waiting(s.owner))];
    s.door.lost = round % 2 ? 'after' : null;
    await all(4, () => s.go()); await all(4, () => s.go());
    s.door.lost = null; await s.go();
    const orders = await db.select().from(cloudAttempts).where(sql`${cloudAttempts.goneAt} is null`);
    expect(orders).toHaveLength(3);
    expect(orders.map(({ machineId }) => machineId).sort()).toEqual(s.door.here.sort());
    expect(new Set([...s.door.machines.values()].map(({ ask }) => ask.key)).size).toBe(s.door.machines.size);
    await all(ids.length, (n) => (n < 3 ? s.member : s.owner).ask('POST', s.at(ids[n]!, '/cancel')));
    await all(3, () => s.go()); await s.go(); await s.go();
    expect(s.door.here).toEqual([]);
  }
});

race('a video that is in, a cancel and the driver: one of them ends the render, and it is paid once', async (s, db) => {
  s.priced(({ limits }) => { limits.workspaceDayNano = 1e12; limits.dayNano = 1e12; });
  let used = 0; const ends = new Set<string>();
  for (let round = 0; round < ROUNDS * 2; round++) {
    const id = await s.waiting(s.member); await s.go();
    const it = await s.boot(); await it.alive('drawing'); await s.later(20); await it.alive('checking', 1000);
    const { id: upload } = await it.send(film()), before = round % 3;
    const cancel = () => s.member.ask('POST', s.at(id, '/cancel')), finish = () => it.finish(upload);
    await Promise.all(before ? [finish(), finish(), cancel(), s.go(), cancel()] : [cancel(), s.go(), finish(), cancel(), finish()]);
    const row = await s.row(id); ends.add(row.state);
    // Drawn for twenty seconds either way: two credits.
    expect([['done', 'cancelled'].includes(row.state), row.videoId !== null, await lines(db, id)]).toEqual([true, row.state === 'done', ['spend']]);
    expect(await s.credits()).toMatchObject({ used: used += 2, held: 0 });
    await s.go(); await s.go(); await s.go();
    expect(await db.$count(cloudFiles, sql`${cloudFiles.renderId} = ${id}::uuid`)).toBe(row.state === 'done' ? 1 : 0);
  }
  console.log('ended as', [...ends].join(' and '));
});

race('a video that comes in while its render is cancelled leaves nothing behind', async (s, db) => {
  s.priced(({ limits }) => { limits.workspaceDayNano = 1e12; limits.dayNano = 1e12; });
  for (let round = 0; round < ROUNDS; round++) {
    const id = await s.waiting(s.member); await s.go();
    const it = await s.boot(); await it.alive('checking', 1000);
    const [one, two] = await Promise.all([it.send(film(`film ${round}`)), it.send(film(`film ${round}`)), Bun.sleep(round * 4).then(() => s.member.ask('POST', s.at(id, '/cancel'))), s.go()]);
    await s.go(); await s.go(); await s.go();
    // In, or refused; never a failure of ours.
    for (const { status } of [one, two]) expect([200, 401, 404, 409, 410]).toContain(status);
    expect([(await s.row(id)).state, await db.$count(uploads), await db.$count(cloudFiles, sql`${cloudFiles.attempt} is not null`)]).toEqual(['cancelled', 0, 0]);
  }
  const keys = new Set((await s.kept()).map(({ key }) => key));
  expect((await s.env.MEDIA.list({ prefix: 'cloud/' })).objects.map(({ key }) => key).filter((key) => !keys.has(key))).toEqual([]);
});

race('videos of one attempt that come at once: one is whole, and nothing is left of the others', async (s, db) => {
  s.priced(({ limits }) => { limits.workspaceDayNano = 1e12; limits.dayNano = 1e12; });
  for (let round = 0; round < ROUNDS; round++) {
    const id = await s.waiting(s.member); await s.go();
    const it = await s.boot(); await it.alive('checking', 1000);
    const sent = await all(4, (n) => it.send(film(`film ${round} ${n}`)));
    for (const { status } of sent) expect([200, 404, 409]).toContain(status);
    // All may have been in each other's way; the machine tries again.
    if (!sent.some(({ status }) => status === 200)) sent.push(await it.send(film(`film ${round}`)));
    const [whole, ...more] = await db.select().from(cloudFiles).where(sql`${cloudFiles.renderId} = ${id}::uuid and ${cloudFiles.attempt} is not null`);
    expect([more, sent.filter(({ status }) => status === 200).map((one) => one.id), await db.$count(uploads)]).toEqual([[], [whole!.id], 0]);
    expect((await it.finish(whole!.id)).status).toBe(204);
    await s.go(); await s.go();
  }
  expect((await s.env.MEDIA.list({ prefix: 'cloud/' })).objects.map(({ key }) => key).sort()).toEqual((await s.kept()).map(({ key }) => key).sort());
});

race('two machines with one ticket: at most one has a pass, and never both go on', async (s) => {
  s.priced(({ limits }) => { limits.workspaceDayNano = 1e12; limits.dayNano = 1e12; });
  for (let round = 0; round < ROUNDS; round++) {
    const id = await s.waiting(s.member); await s.go();
    const { order } = s.door.newest, two = await all(2, () => machine((path, init) => Promise.resolve(s.app.request(path, init, s.env, { waitUntil() {}, passThroughOnException() {}, props: {} } as unknown as ExecutionContext)), order));
    const answers = await Promise.all(two.map((it) => it.exchange()));
    expect(answers.map(({ status }) => status).sort()).toEqual([200, 410]);
    expect((await Promise.all(two.map((it) => it.alive('drawing')))).map(({ status }) => status).every((status) => status === 410 || status === 401)).toBe(true);
    expect((await s.row(id)).state).toBe('waiting');
    await s.member.ask('POST', s.at(id, '/cancel')); await s.go(); await s.go();
  }
});

race('a render is paid back once, however often and by whomever it is asked', async (s, db) => {
  s.priced(({ limits, free }) => { limits.workspaceDayNano = 1e12; limits.dayNano = 1e12; free.paybacks = 2; });
  const done = async () => { const id = await s.waiting(s.member); await s.go(); await s.draw(50); await s.go(); await s.go(); return id; };
  const ids = [await done(), await done(), await done(), await done()];
  expect(await s.credits()).toMatchObject({ used: 20 });
  await Promise.all([...ids, ...ids].map((id) => s.member.ask('POST', s.at(id, '/broken'))));
  // Two on their word, and two that wait for us.
  expect((await db.select().from(cloudRenders)).map(({ broken }) => broken).sort()).toEqual(['looking', 'looking', 'paid_back', 'paid_back']);
  expect(await s.credits()).toMatchObject({ used: 10 });
  const claim = (await db.select().from(cloudRenders).where(eq(cloudRenders.broken, 'looking')))[0]!.id, us = await Promise.all([s.us(), s.us()]);
  const answers = await Promise.all([us[0]!('POST', `/cloud-renders/${claim}/claim`, { pay: true, reason: '' }), us[1]!('POST', `/cloud-renders/${claim}/claim`, { pay: false, reason: '' }), us[1]!('POST', `/cloud-renders/${claim}/claim`, { pay: true, reason: '' })]);
  const paid = (await s.row(claim)).broken === 'paid_back';
  expect(answers.map(({ status }) => status).sort()).toEqual(paid ? [204, 204, 400] : [204, 400, 400]);
  expect(await lines(db, claim)).toEqual(paid ? ['payback', 'spend'] : ['spend']);
  expect(await s.credits()).toMatchObject({ used: paid ? 5 : 10 });
});

race('a file on its way out is sent again or kept, but never thought to be there', async (s, db) => {
  s.priced(({ limits }) => { limits.person = 50; });
  let again = 0;
  for (let round = 0; round < ROUNDS * 2; round++) {
    const bytes = [bytesOf('manifest'), bytesOf('footage')], one = await s.press(s.member), two = await s.press(s.member);
    // Their lease is over at this moment, and we sweep.
    await db.update(cloudFiles).set({ leasedUntil: new Date(0) });
    const was = new Set((await s.kept()).map(({ id }) => id));
    const [first, second] = await Promise.all([s.send(s.member, one.id, bytes), s.send(s.member, two.id, bytes), s.go(), s.go()]);
    const kept = await s.kept();
    if (kept.some(({ id }) => !was.has(id))) again++;
    // Whoever is told that all is there can have it drawn from: each is in, once, with its bytes.
    for (const { status, body } of [first, second]) expect([status, body.state ?? body.error.code]).toEqual([200, 'waiting']);
    expect(kept.map(({ sha256 }) => sha256).sort()).toEqual((await s.naming(bytes)).map(({ sha256 }) => sha256).sort());
    for (const { key, size } of kept) expect((await s.env.MEDIA.head(key))?.size).toBe(size);
    await Promise.all([one, two].map(({ id }) => s.member.ask('POST', s.at(id, '/cancel'))));
  }
  console.log('sent again in', again, 'rounds');
});
