/* Rendering in the cloud: who asks and who sees it, the price and the signed press, the files, and the money. */
import { afterEach, expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import { cloudFiles, cloudRenders, creditLedger, projectMedia, storageAccounts, storagePayments, stripeCustomers, workspaceMembers, workspaces } from '../src/db/schema';
import { billingState, repayExtra, sweepHolds } from '../src/billing/ledger';
import { said, studio, ENGINE, MOST } from './cloud-fixture';
import { setClock, withData } from './db';
import { film } from './machines';
import { CREDIT_NANO_USD } from './pricing';
import { bytesOf, commitOf, extensionId, lock, mediaForm, pushed, settings, source, lineOf } from './sync-fixture';

afterEach(async () => withData((data) => setClock(data)));
const hash = (text: string) => sha256Hex(bytesOf(text));

test('only who asked for a render sees it, and owners that there was one', () => withData(async (data) => {
  const s = await studio(data), { owner, member, guest, stranger } = s, id = await s.waiting(member);
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ id, state: 'waiting', maximum: MOST, cost: null, ahead: 0, comp: 'main' });
  for (const other of [owner, guest, stranger]) for (const [method, more, body] of [['GET', ''], ['GET', '/video'], ['POST', '/cancel'], ['POST', '/broken'], ['POST', '/ready', { manifest: await hash('x'), files: 1 }], ['POST', '/files', { files: [{ sha256: await hash('x'), size: 1, kind: 'media' }] }], ['POST', '/uploads', { sha: await hash('footage') }]] as const)
    expect(said(await other.ask(method, s.at(id, more), body))).toEqual([404, 'not_found']);
  expect((await owner.ask('GET', `/v2/cloud-renders?workspaceId=${s.workspace}`)).body.items).toEqual([]);
  const { items } = (await owner.ask('GET', `/v2/cloud-renders/overview?workspaceId=${s.workspace}`)).body;
  expect(items).toEqual([{ id, by: { id: member.id, name: expect.any(String), avatar: expect.anything() }, state: 'waiting', askedAt: expect.any(String), endedAt: null, width: 1920, height: 1080, frames: 24, bytes: null, cost: null, paidBack: false }]);
  expect(said(await member.ask('GET', `/v2/cloud-renders/overview?workspaceId=${s.workspace}`))).toEqual([403, 'owners_only']);
  // Taken out of the workspace, they have none of it, and it ends.
  await data.db.delete(workspaceMembers).where(eq(workspaceMembers.userId, member.id));
  expect(said(await member.ask('GET', s.at(id)))).toEqual([404, 'not_found']);
  await s.go();
  expect(await s.row(id)).toMatchObject({ state: 'failed', failure: { reason: 'no_access' }, costNano: 0 });
  expect(await s.credits()).toEqual({ used: 0, held: 0, extraUsed: 0, extraHeld: 0 });
}));

test('the press is a person’s, for this render, this much, these files and this workspace', () => withData(async (data) => {
  const s = await studio(data), { member } = s, drive = await hash('kept');
  // Whoever holds the sign-in alone gets no further than the price.
  const { asked } = await s.press(s.owner);
  expect((await member.bare('POST', '/v2/cloud-renders/price', s.asking())).body).toEqual({ maximum: MOST, seconds: 102, room: expect.any(Number) });
  expect(said(await member.bare('POST', '/v2/cloud-renders', { ...asked, id: crypto.randomUUID() }))).toEqual([403, 'person_required']);
  // A yes to anything else is none to this.
  for (const yes of [{ id: crypto.randomUUID() }, { maximum: MOST - 1 }, { offCloud: [drive] }, { workspaceId: s.film }]) expect(said(await s.press(member, {}, yes))).toEqual([403, 'person_required']);
  expect(said(await s.press(member, { offCloud: [drive] }, { offCloud: [] }))).toEqual([403, 'person_required']);
  expect(await s.credits()).toMatchObject({ held: MOST });
  // More than was shown, or less than it costs now, is asked anew.
  for (const maximum of [MOST - 1, MOST + 1]) expect((await s.press(member, { maximum })).body.error).toMatchObject({ code: 'price_changed', price: { maximum: MOST } });
  // Pressed again, it is the same one, and needs no yes. With somebody else's id there is none.
  const first = await s.press(member), again = await member.bare('POST', '/v2/cloud-renders', first.asked);
  expect([again.status, again.body.id]).toEqual([200, first.id]);
  expect(said(await s.owner.bare('POST', '/v2/cloud-renders', first.asked))).toEqual([404, 'not_found']);
  expect(await s.credits()).toMatchObject({ held: 2 * MOST });
}));

test('members ask, on Aero, and a shared project’s render is its workspace’s', () => withData(async (data) => {
  const s = await studio(data), { owner, member, guest, stranger } = s, own = (await data.db.select().from(workspaces).where(eq(workspaces.defaultOf, member.id)))[0]!.id;
  const price = (who: typeof owner, more = {}) => who.ask('POST', '/v2/cloud-renders/price', s.asking(more));
  expect((await price(member, { projectId: s.film })).status).toBe(200);
  expect(said(await price(stranger))).toEqual([404, 'not_found']);
  expect(said(await price(guest))).toEqual([404, 'not_found']);
  expect(said(await price(guest, { projectId: s.film }))).toEqual([403, 'members_only']);
  expect(said(await price(stranger, { projectId: s.film }))).toEqual([404, 'not_found']);
  expect(said(await price(member, { workspaceId: own }))).toEqual([402, 'plan_required']);
  await s.paid(own, 100, 'own');
  expect((await price(member, { workspaceId: own })).status).toBe(200);
  expect(said(await price(member, { workspaceId: own, projectId: s.film }))).toEqual([409, 'other_workspace']);
}));

test('Cloud is off without settings, for all, or for a build', () => withData(async (data) => {
  const s = await studio(data), price = async (more = {}) => (await s.member.ask('POST', '/v2/cloud-renders/price', s.asking(more))).body.error;
  expect(await price({ engine: '1.0.0+old' })).toEqual({ code: 'cloud_unavailable', reason: 'version' });
  expect(await price({ engine: '9.9.9' })).toEqual({ code: 'cloud_unavailable', reason: 'version' });
  const id = await s.waiting(s.member);
  s.priced((prices) => { prices.on = false; });
  expect(await price()).toEqual({ code: 'cloud_unavailable', reason: 'off' });
  await s.go();
  expect([(await s.row(id)).state, s.door.said]).toEqual(['waiting', []]);
  s.priced((prices) => { prices.on = true; prices.engines[ENGINE] = null; });
  await s.go();
  expect((await s.member.ask('GET', s.at(id))).body).toMatchObject({ state: 'failed', cost: 0, failure: { reason: 'version_off' } });
  for (const broken of [undefined, '{', '{"on":true}']) { s.env.CLOUD_RENDER = broken; expect(await price()).toEqual({ code: 'cloud_unavailable', reason: 'off' }); }
  // What is there can still be seen.
  expect((await s.member.ask('GET', s.at(id))).status).toBe(200);
}));

test('what must be sent tells nobody what others sent', () => withData(async (data) => {
  const s = await studio(data), { owner, member } = s, footage = bytesOf('footage'), manifest = bytesOf('manifest');
  await s.waiting(owner, {}, [manifest, footage]);
  const mine = await s.press(member), files = await s.naming([manifest, footage]);
  // The owner's are there, and the member is told to send both.
  expect(((await member.ask('POST', s.at(mine.id, '/files'), { files })).body.missing as string[]).sort()).toEqual(files.map(({ sha256 }) => sha256).sort());
  expect((await member.ask('POST', s.at(mine.id, '/ready'), { manifest: files[0]!.sha256, files: 2 })).body.error).toEqual({ code: 'files_missing', files: expect.arrayContaining([files[1]!.sha256]) });
  // Bytes that aren't what they are called, or that nobody named, aren't taken.
  const form = new FormData(); form.append(files[1]!.sha256, new Blob([bytesOf('fo0tage')]), 'file'); form.append(await hash('else'), new Blob([bytesOf('else')]), 'file');
  expect((await member.ask('POST', s.at(mine.id, '/media'), form)).body).toEqual({ stored: [], rejected: expect.arrayContaining([{ sha256: files[1]!.sha256, code: 'hash_mismatch' }]) });
  expect((await s.send(member, mine.id, [manifest, footage])).body.state).toBe('waiting');
  // Their next one sends only what changed; each kept their own.
  const next = await s.press(member), more = await s.naming([bytesOf('manifest 2'), footage]);
  expect((await member.ask('POST', s.at(next.id, '/files'), { files: more })).body.missing).toEqual([more[0]!.sha256]);
  expect((await s.kept()).filter(({ sha256 }) => sha256 === files[1]!.sha256)).toHaveLength(2);
  // What a file is called may not lie about its length either: then it isn't that file.
  expect((await member.ask('POST', s.at(next.id, '/files'), { files: [{ ...more[1]!, size: 8 }], again: true })).body.missing).toEqual([more[1]!.sha256]);
}));

test('a file of the render’s own project needn’t be sent, and stops it when it is taken away', () => withData(async (data) => {
  const s = await studio(data), { owner, member } = s, footage = bytesOf('footage of the film'), sha = await sha256Hex(footage);
  await owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([footage]));
  const file = await s.naming([footage]);
  const missing = async (who: typeof owner, more = {}) => { const { id } = await s.press(who, more); return (await who.ask('POST', s.at(id, '/files'), { files: file })).body.missing; };
  // Sent, but not in any version yet: it is nobody's to take.
  expect(await missing(member, { projectId: s.film })).toEqual([sha]);
  expect((await pushed(owner, s.film, null, await commitOf({ 'project.json': '{}', 'assets/a.json': JSON.stringify({ id: 'a', name: 'a', files: [{ sha256: sha }] }) }))).status).toBe(200);
  await data.db.update(projectMedia).set({ leasedUntil: null }).where(eq(projectMedia.sha256, sha));
  await data.db.execute(sql`update workspace_media set leased_until = null`);
  expect(await missing(member, { projectId: s.film })).toEqual([]);
  expect(await missing(member)).toEqual([sha]);
  expect(await missing(member, { projectId: s.other })).toEqual([sha]);
  await data.db.update(cloudRenders).set({ expiresAt: new Date(0) });
  await s.go();
  const id = await s.waiting(member, { projectId: s.film }, [bytesOf('manifest'), footage]);
  await data.db.update(projectMedia).set({ state: 'removed' }).where(eq(projectMedia.sha256, sha));
  await s.go();
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ state: 'failed', cost: 0, failure: { reason: 'files_gone', files: [sha] } });
}));

test('a file kept off the cloud goes up only with a yes to it, for one render, whatever the app says of it', () => withData(async (data) => {
  const s = await studio(data), { member, owner } = s, secret = bytesOf('kept on a drive'), sha = await sha256Hex(secret), files = await s.naming([secret]), { db } = data;
  await db.insert(projectMedia).values({ projectId: s.film, sha256: sha, size: secret.length, state: 'drive', by: owner.id, role: 'owner' });
  // Through its project, through none, through another one, and called something the app made.
  for (const more of [{ projectId: s.film }, {}, { projectId: s.other }]) for (const kind of ['media', 'made']) {
    const { id } = await s.press(member, more);
    expect((await member.ask('POST', s.at(id, '/files'), { files: files.map((file) => ({ ...file, kind })) })).body.error).toEqual({ code: 'off_cloud', files: [sha] });
    expect((await member.ask('POST', s.at(id, '/cancel'))).body.state).toBe('cancelled');
  }
  // With the yes it is this render's alone.
  const yes = await s.press(member, { offCloud: [sha] });
  expect((await s.send(member, yes.id, [secret])).body.state).toBe('waiting');
  expect(await s.kept()).toEqual([expect.objectContaining({ renderId: yes.id, sha256: sha })]);
  const other = await s.press(member, { offCloud: [sha] });
  expect((await member.ask('POST', s.at(other.id, '/files'), { files })).body.missing).toEqual([sha]);
  // It goes as soon as that ends.
  await member.ask('POST', s.at(yes.id, '/cancel')); await s.go();
  expect(await s.kept()).toEqual([]);
  // One that somebody took off the cloud after it was sent is asked for before it is used again.
  const loose = bytesOf('sent before'), id = await s.waiting(member, {}, [loose]);
  await member.ask('POST', s.at(id, '/cancel'));
  await db.insert(projectMedia).values({ projectId: s.film, sha256: await sha256Hex(loose), size: loose.length, state: 'drive', by: owner.id, role: 'owner' });
  const after = await s.press(member);
  expect(said(await s.send(member, after.id, [loose]))).toEqual([403, 'off_cloud']);
  // What was off the cloud when it was named stays known until all is ready.
  const late = bytesOf('named first'), racing = await s.press(owner), named = await s.naming([late]);
  await owner.ask('POST', s.at(racing.id, '/files'), { files: named }); await owner.ask('POST', s.at(racing.id, '/media'), await mediaForm([late]));
  await db.insert(projectMedia).values({ projectId: s.other, sha256: named[0]!.sha256, size: late.length, state: 'drive', by: owner.id, role: 'owner' });
  expect(said(await owner.ask('POST', s.at(racing.id, '/ready'), { manifest: named[0]!.sha256, files: 1 }))).toEqual([403, 'off_cloud']);
}));

test('a workspace that takes only proxies lets originals go only once an owner allowed it, and with a yes each time', () => withData(async (data) => {
  const s = await studio(data), { owner, member } = s, original = bytesOf('an original'), sha = await sha256Hex(original), files = await s.naming([original]), path = `/v2/workspaces/${s.workspace}`;
  await owner.ask('PATCH', path, { proxiesOnly: true });
  const first = await s.press(member);
  expect((await member.ask('POST', s.at(first.id, '/files'), { files })).body.error).toEqual({ code: 'off_cloud', files: [sha] });
  // What the app made is no original.
  expect((await member.ask('POST', s.at(first.id, '/files'), { files: await s.naming([bytesOf('manifest')], { kind: 'made' }) })).status).toBe(200);
  expect((await s.press(member, { offCloud: [sha] })).body.error).toEqual({ code: 'off_cloud', files: [sha] });
  // An agent on the owner's sign-in can't turn it on, nor a member.
  expect(said(await owner.bare('PATCH', path, { cloudOriginals: true }))).toEqual([403, 'person_required']);
  expect(said(await member.signed('allow_cloud_originals', { workspaceId: s.workspace }, 'PATCH', path, { cloudOriginals: true }))).toEqual([403, 'owners_only']);
  expect((await owner.signed('allow_cloud_originals', { workspaceId: s.workspace }, 'PATCH', path, { cloudOriginals: true })).body.cloudOriginals).toBe(true);
  expect((await member.ask('POST', s.at(first.id, '/files'), { files })).body.error.code).toBe('off_cloud');
  const yes = await s.press(member, { offCloud: [sha] });
  expect((await s.send(member, yes.id, [original])).body.state).toBe('waiting');
  expect((await s.kept())[0]!.renderId).toBe(yes.id);
  // Off again needs nobody's hand on the sensor.
  expect((await owner.bare('PATCH', path, { cloudOriginals: false })).body.cloudOriginals).toBe(false);
}));

test('a render costs what was drawn, once, and never more than was shown', () => withData(async (data) => {
  const s = await studio(data), { member } = s;
  const id = await s.waiting(member);
  expect(await s.credits()).toEqual({ used: 0, held: MOST, extraUsed: 0, extraHeld: 0 });
  await s.go();
  expect((await s.draw(42)).status).toBe(204);
  expect(await s.credits()).toEqual({ used: 4.2, held: 0, extraUsed: 0, extraHeld: 0 });
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ state: 'done', cost: 5, drawn: 1000, video: { size: film().length } });
  // The app's word for how heavy it is decides nothing: too little, and the render only ends too soon, for nothing.
  const light = await s.waiting(member, { weight: { frameMicros: 0 } });
  await s.go();
  const it = await s.boot(); await it.alive('drawing'); await s.later(60);
  expect((await it.alive('drawing', 500)).status).toBe(410);
  expect((await member.ask('GET', s.at(light))).body).toMatchObject({ state: 'failed', cost: 0, failure: { reason: 'too_slow' } });
  expect(await s.credits()).toMatchObject({ used: 4.2, held: 0 });
  // And the workspace's next is given longer.
  expect((await member.ask('POST', '/v2/cloud-renders/price', s.asking())).body.seconds).toBeGreaterThan(102);
}));

test('a hold lasts as long as its render, past the scheduled run and the end of a month, and is given back whole', () => withData(async (data) => {
  const s = await studio(data), { member } = s, id = await s.waiting(member);
  await s.later(20 * 3600);
  expect(await sweepHolds(data.db)).toBe(0);
  expect(await s.credits()).toMatchObject({ used: 0, held: MOST });
  // The server is gone for a week. The render waited too long: nothing is owed.
  await s.later(7 * 86_400); await s.go();
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ state: 'failed', cost: 0, failure: { reason: 'expired' } });
  expect(await s.credits()).toEqual({ used: 0, held: 0, extraUsed: 0, extraHeld: 0 });
  expect((await member.ask('GET', '/v2/notices')).body.items[0]).toMatchObject({ kind: 'cloud_render_failed', detail: { cloudRender: { id } } });
}));

test('nobody starts what the workspace can’t pay for, and extra usage pays when the plan is used up', () => withData(async (data) => {
  const s = await studio(data), { member } = s, { db } = data;
  await db.insert(creditLedger).values({ workspaceId: s.workspace, userId: s.owner.id, kind: 'spend', usage: 'inference', idempotencyKey: 'before', credits: 0, periodStart: s.period.start, periodEnd: s.period.end, costNanoUsd: 995 * CREDIT_NANO_USD });
  expect(said(await s.press(member))).toEqual([402, 'credits_exhausted']);
  expect(await db.$count(cloudRenders)).toBe(0);
  await db.insert(creditLedger).values({ workspaceId: s.workspace, userId: s.owner.id, kind: 'grant', pool: 'extra', idempotencyKey: 'pack', credits: 100 });
  const id = await s.waiting(member);
  expect(await s.credits()).toMatchObject({ held: 5, extraHeld: 6 });
  await s.go(); await s.draw(80);
  expect(await s.credits()).toEqual({ used: 1000, held: 0, extraUsed: 3, extraHeld: 0 });
  // Paid back, each part goes where it came from, and freed plan credits don't give extra usage back a second time.
  expect((await member.ask('POST', s.at(id, '/broken'))).body).toMatchObject({ broken: 'paid_back', video: null });
  expect(await s.credits()).toEqual({ used: 995, held: 0, extraUsed: 0, extraHeld: 0 });
  await data.tx((tx) => repayExtra(tx, s.workspace, s.period, CREDIT_NANO_USD));
  expect(await s.credits()).toEqual({ used: 995, held: 0, extraUsed: 0, extraHeld: 0 });
  expect((await billingState(db, s.env, s.workspace)).daily.every(({ credits }) => credits >= 0)).toBe(true);
}));

test('paying back is once, deletes the video, and after a few waits for one of us', () => withData(async (data) => {
  const s = await studio(data), { member } = s, done = async () => { const id = await s.waiting(member); await s.go(); await s.draw(50); await s.go(); await s.go(); return id; };
  const ids = [await done(), await done(), await done()];
  expect(await s.credits()).toMatchObject({ used: 15 });
  for (const id of ids.slice(0, 2)) for (const _ of [1, 2]) expect((await member.ask('POST', s.at(id, '/broken'))).body.broken).toBe('paid_back');
  expect(await s.credits()).toMatchObject({ used: 5 });
  expect((await member.ask('POST', s.at(ids[2]!, '/broken'))).body).toMatchObject({ broken: 'looking', video: { size: film().length } });
  expect(await s.credits()).toMatchObject({ used: 5 });
  expect(said(await member.ask('GET', s.at(ids[0]!, '/video')))).toEqual([404, 'not_found']);
  expect((await member.request('GET', s.at(ids[2]!, '/video'))).status).toBe(200);
  await s.go();
  expect(await data.db.$count(cloudFiles, sql`attempt is not null`)).toBe(1);
  // One of us says no to that one, and yes to the next; each once.
  const us = await s.us(), claim = (id: string, pay: boolean) => us('POST', `/cloud-renders/${id}/claim`, { pay, reason: '' });
  expect((await us('GET', '/cloud-renders')).body).toMatchObject({ paused: [], claims: [{ id: ids[2], cost: 5, workspace: { id: s.workspace }, by: { id: member.id } }] });
  expect((await claim(ids[2]!, false)).status).toBe(204);
  expect((await claim(ids[2]!, true)).status).toBe(400);
  expect((await member.ask('POST', s.at(ids[2]!, '/broken'))).body.broken).toBe('refused');
  const next = await done(); await member.ask('POST', s.at(next, '/broken'));
  expect(await s.credits()).toMatchObject({ used: 10 });
  for (const _ of [1, 2]) expect((await claim(next, true)).status).toBe(204);
  expect([await s.credits(), (await s.row(next)).broken]).toMatchObject([{ used: 5 }, 'paid_back']);
  expect((await us('GET', '/cloud-renders')).body.claims).toEqual([]);
  // One that never cost anything, or isn't done, has nothing to give back.
  const open = await s.waiting(member);
  expect(said(await member.ask('POST', s.at(open, '/broken')))).toEqual([409, 'changed']);
}));

test('plan credits that a payback frees take back extra usage at once, while their period lasts', () => withData(async (data) => {
  const s = await studio(data), { db } = data, spend = (key: string, credits: number, extra = 0) => db.insert(creditLedger).values({ workspaceId: s.workspace, userId: s.owner.id, kind: 'spend', usage: 'inference', idempotencyKey: key, credits: 0, periodStart: s.period.start, periodEnd: s.period.end, costNanoUsd: credits * CREDIT_NANO_USD, extraNanoUsd: extra * CREDIT_NANO_USD });
  await db.insert(creditLedger).values({ workspaceId: s.workspace, userId: s.owner.id, kind: 'grant', pool: 'extra', idempotencyKey: 'pack', credits: 100 });
  await spend('before', 993);
  const id = await s.waiting(s.member); await s.go(); await s.draw(50);
  // The plan has two left, and somebody needs five.
  await spend('after', 5, 3);
  expect(await s.credits()).toMatchObject({ used: 1000, extraUsed: 3 });
  await s.member.ask('POST', s.at(id, '/broken'));
  expect(await s.credits()).toEqual({ used: 998, held: 0, extraUsed: 0, extraHeld: 0 });
}));

test('a cancel costs what was drawn until the machine was last heard of, and nothing before it draws', () => withData(async (data) => {
  const s = await studio(data), { member } = s, early = await s.waiting(member);
  await s.go(); await s.boot(); await s.later(60);
  for (const _ of [1, 2]) expect((await member.ask('POST', s.at(early, '/cancel'))).body).toMatchObject({ state: 'cancelled', cost: 0 });
  const id = await s.waiting(member);
  await s.go();
  const it = await s.boot(); await it.alive('drawing'); await s.later(30); await it.alive('drawing', 300); await s.later(100);
  expect((await member.ask('POST', s.at(id, '/cancel'))).body).toMatchObject({ state: 'cancelled', cost: 3 });
  expect(await s.credits()).toMatchObject({ used: 3, held: 0 });
  // The machine hears that it is over, and what it hands in counts for nothing.
  expect((await it.alive('checking', 1000)).status).toBe(410);
  expect((await it.send(film())).status).toBe(410);
  await s.go();
  expect(s.door.here).toEqual([]);
  expect(await s.credits()).toMatchObject({ used: 3, held: 0 });
}));

test('room for the video is kept from the start, and a render never buys any', () => withData(async (data) => {
  const s = await studio(data), { member } = s, { db } = data, room = (await member.ask('POST', '/v2/cloud-renders/price', s.asking())).body.room as number;
  const id = await s.waiting(member);
  const sent = (await s.kept()).reduce((sum, { size }) => sum + size, 0);
  expect(await s.stored()).toEqual({ used: room + sent, held: 0, uploading: room + sent });
  await s.go(); await s.draw(10);
  expect((await s.stored()).used).toBe(sent + film().length);
  expect((await member.ask('GET', s.at(id))).body.state).toBe('done');
  const { limit } = (await member.ask('GET', `/v2/workspaces/${s.workspace}/storage`)).body;
  await db.update(cloudFiles).set({ size: limit });
  expect(said(await s.press(member))[1]).toBe('storage_full');
  // Room that was agreed to is room; nothing is paid for a render to have it.
  await db.insert(stripeCustomers).values({ workspaceId: s.workspace, userId: s.owner.id, stripeCustomerId: 'cus' });
  await db.insert(storageAccounts).values({ workspaceId: s.workspace, limitBytes: 1e12, limitBy: s.owner.id });
  expect((await s.press(member)).status).toBe(200);
  expect(await db.$count(storagePayments)).toBe(0);
}));

test('an extension the workspace blocks stops a render that waits, and says so', () => withData(async (data) => {
  const s = await studio(data), { member, owner } = s, id = extensionId(1), { tree } = await lineOf(source('glow', 'v1')), extensions = [{ id, extensionId: 'glow', tree }];
  const render = await s.waiting(member, { extensions });
  expect((await owner.ask('PUT', `/v2/workspaces/${s.workspace}/blocked/${id}/${tree}`)).status).toBe(204);
  await s.go();
  expect((await member.ask('GET', s.at(render))).body).toMatchObject({ state: 'failed', cost: 0, failure: { reason: 'extension_blocked' } });
  expect((await s.press(member, { extensions })).body.error).toEqual({ code: 'extension_blocked', extensions: [id] });
}));
