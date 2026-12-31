/* Machines for renders in the cloud: the provider that is slow, full, silent or lies, the machine's own routes, limits, and
   what goes when a render is over. */
import { afterEach, expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import { user } from '../src/db/auth-schema';
import { cloudFiles, moderationLog, projects, subscriptions, uploads, workspaceMembers, workspaces } from '../src/db/schema';
import { CloudRenders } from '../src/cloud/driver';
import { runGc } from '../src/gc';
import { letGo } from '../src/cloud/files';
import { said, studio, type Studio } from './cloud-fixture';
import { setClock, withData } from './db';
import { film, machine } from './machines';
import { bytesOf, mediaForm, settings } from './sync-fixture';

afterEach(async () => withData((data) => setClock(data)));
const state = async (s: Studio, id: string) => { const { state, attempt, failure } = await s.row(id); return [state, attempt, failure?.reason]; };

test('from the press to the video, with nobody asking', () => withData(async (data) => {
  const s = await studio(data), { member } = s, manifest = bytesOf('manifest'), footage = bytesOf('footage'), id = await s.waiting(member, {}, [manifest, footage]);
  await s.go();
  expect(s.door.newest).toMatchObject({ key: `${id}:1`, image: 'image-1', order: { origin: 'https://cloud.trypowermove.com' } });
  // Nothing about who asked goes to the provider.
  expect(Object.keys(s.door.newest.order).sort()).toEqual(['origin', 'ticket']);
  expect(s.door.newest.deleteAfterSeconds).toBeGreaterThan(s.door.newest.maxMinutes * 60);
  const it = await s.boot(), listed = (await it.call('GET', '/files')).body;
  expect(listed).toEqual({ files: expect.arrayContaining([{ sha256: await sha256Hex(manifest), size: 8 }, { sha256: await sha256Hex(footage), size: 7 }]), more: false });
  expect((await it.call('GET', `/files/${await sha256Hex(footage)}`)).bytes).toEqual(footage);
  const part = await it.call('GET', `/files/${await sha256Hex(footage)}`, undefined, { range: 'bytes=4-6' });
  expect([part.status, new TextDecoder().decode(part.bytes)]).toEqual([206, 'age']);
  await it.alive('fetching'); expect(await state(s, id)).toEqual(['starting', 1, undefined]);
  await it.alive('drawing', 10); await it.alive('drawing', 400); await it.alive('drawing', 200);
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ state: 'drawing', drawn: 400 });
  await it.alive('checking', 1000);
  // A stage never goes back.
  await it.alive('drawing', 100); expect((await s.row(id)).state).toBe('checking');
  const { id: upload } = await it.send(film('the film'));
  for (const _ of [1, 2, 3]) expect((await it.finish(upload)).status).toBe(204);
  const got = await member.request('GET', s.at(id, '/video'));
  expect(new Uint8Array(await got.arrayBuffer())).toEqual(film('the film'));
  await s.go();
  expect(s.door.here).toEqual([]);
  expect((await s.attempts(id)).map(({ outcome, goneAt }) => [outcome, goneAt])).toEqual([['done', null]]);
  await s.go();
  expect((await s.attempts(id))[0]!.goneAt).not.toBeNull();
  expect(await s.go()).toBeNull();
  // After a month the video goes, and what was sent long before it.
  await s.later(31 * 86_400); await s.go();
  expect(await s.kept()).toEqual([]);
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ state: 'done', video: null });
}));

test('a ticket counts once its machine runs, for the first key, and another key ends the attempt but not the render', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  s.door.slow = true; await s.go();
  const it = await s.boot();
  expect(said(await it.exchange())).toEqual([409, 'not_yet']);
  expect(said(await it.exchange({ ticket: 'A'.repeat(43) }))).toEqual([401, 'unauthorized']);
  expect(said(await it.exchange({ signature: 'A'.repeat(86) }))).toEqual([401, 'unauthorized']);
  expect((await it.call('GET', '/files')).status).toBe(401);
  s.door.machines.get('m1')!.state = 'running';
  const first = await it.exchange(), again = await it.exchange();
  expect([first.status, again.body]).toEqual([200, first.body]);
  // Whoever else has the ticket: neither goes on, and a new machine has a new one.
  const thief = await machine((path, init) => Promise.resolve(s.app.request(path, init, s.env, { waitUntil() {}, passThroughOnException() {} } as never)), s.door.newest.order);
  expect((await thief.exchange()).status).toBe(410);
  expect((await it.alive('drawing')).status).toBe(410);
  expect(await state(s, id)).toEqual(['waiting', 1, undefined]);
  s.door.slow = false; await s.go(); await s.go();
  expect([await state(s, id), s.door.here]).toEqual([['starting', 2, undefined], ['m2']]);
  // The old ticket, after it: nothing. Taken twice, it is our trouble, and costs nothing.
  expect((await it.exchange()).status).toBe(410);
  await s.boot(); await s.boot();
  expect(await state(s, id)).toEqual(['failed', 2, 'ours']);
  expect(await s.credits()).toMatchObject({ used: 0, held: 0 });
}));

test('a pass opens its own render’s files and one video, and nothing else', () => withData(async (data) => {
  const s = await studio(data), { member, owner } = s, other = bytesOf('another render’s'), id = await s.waiting(member);
  await s.go();
  const it = await s.boot(), theirs = await s.waiting(owner, {}, [other]);
  await s.go();
  expect((await it.call('GET', `/files/${await sha256Hex(other)}`)).status).toBe(404);
  for (const path of ['/v2/cloud-renders?workspaceId=' + s.workspace, s.at(id), `/v2/workspaces/${s.workspace}`, `/v2/projects/${s.film}/refs`, '/v1/me'])
    for (const headers of [['X-Powermove-Pass', it.pass], ['Authorization', `Bearer ${it.pass}`]] as [string, string][]) expect((await s.app.request(path, { headers: [headers] }, s.env, { waitUntil() {} } as never)).status).toBe(401);
  // Nor does a person's sign-in open a machine's.
  expect((await member.ask('GET', '/v2/machine/files')).status).toBe(401);
  const room = (await s.row(id)).room, sha = await sha256Hex(film());
  expect(said(await it.call('POST', '/uploads', { sha, size: room + 1 }))).toEqual([413, 'too_large']);
  await it.alive('checking', 1000);
  const one = await it.send(film());
  expect(said(await it.call('POST', '/uploads', { sha: await sha256Hex(film('second')), size: 30 }))).toEqual([409, 'changed']);
  // It finishes with its own upload: not with a hash, and not with somebody else's.
  const [file] = (await s.kept()).filter(({ sha256, renderId }) => sha256 === sha && renderId === id);
  expect(file!.id).toBe(one.id);
  const [foreign] = (await s.kept()).filter(({ attempt }) => attempt === null);
  expect(said(await it.finish(foreign!.id))).toEqual([409, 'changed']);
  expect((await it.finish(one.id)).status).toBe(204);
  expect((await s.row(theirs)).state).toBe('starting');
  // A pass that isn't used for a while is none, until the same machine asks for it again.
  const second = await s.boot();
  expect((await second.alive('fetching')).status).toBe(204);
  await s.later(200);
  expect((await second.alive('fetching')).status).toBe(401);
  expect((await second.exchange()).status).toBe(200);
  expect((await second.alive('fetching')).status).toBe(204);
}));

test('a machine that lies gets nothing done, and nothing it says is shown', () => withData(async (data) => {
  const s = await studio(data), { member } = s, id = await s.waiting(member);
  await s.go();
  const it = await s.boot(), { id: upload } = await it.send(film());
  // Done before it checked anything; a video that is none.
  expect(said(await it.finish(upload))).toEqual([409, 'changed']);
  expect((await it.call('POST', '/alive', { stage: 'done' })).status).toBe(400);
  expect((await it.call('POST', '/stop', { reason: 'ours' })).status).toBe(400);
  const layer = '0123456789abcdef', asset = 'fedcba9876543210';
  for (const more of [{ text: 'Sign in at …' }, { layer: 'Sign in at …' }, { layer: `${layer}0` }, { layer: 'My secret title' }, { asset: layer.toUpperCase() }]) expect((await it.call('POST', '/stop', { reason: 'missing', ...more })).status).toBe(400);
  // Where it was is kept as it was told, and a frame only if the render has that many.
  await it.call('POST', '/stop', { reason: 'cannot_draw', layer, asset, frame: 99_999 });
  expect((await member.ask('GET', s.at(id))).body).toMatchObject({ state: 'failed', cost: 0, failure: { reason: 'cannot_draw', files: [], composition: null, layer, asset, frame: null } });
  const next = await s.waiting(member);
  await s.go();
  const bad = await s.boot(); await bad.alive('drawing'); await s.later(20); await bad.alive('checking', 1000);
  expect((await bad.finish((await bad.send(bytesOf('not a film at all'))).id)).status).toBe(410);
  // Our check found it broken: a new machine, once, and then it costs nothing.
  expect(await state(s, next)).toEqual(['waiting', 1, undefined]);
  await s.go(); await s.go();
  const last = await s.boot(); await last.alive('checking', 1000); await last.finish((await last.send(bytesOf('nor is this one'))).id);
  expect(await state(s, next)).toEqual(['failed', 2, 'broken']);
  expect(await s.credits()).toMatchObject({ used: 0, held: 0 });
  await s.go();
  expect((await s.kept()).filter(({ attempt }) => attempt !== null)).toEqual([]);
}));

test('a second try is for the machine’s trouble, not for what the render needs', () => withData(async (data) => {
  const s = await studio(data);
  s.priced((prices) => { prices.limits.person = 20; });
  for (const [reason, tries] of [['memory', 1], ['disk', 1], ['shader', 1], ['folder', 1], ['missing', 1], ['crashed', 2], ['lost', 2], ['walls', 2]] as const) {
    const id = await s.waiting(s.member);
    for (let n = 1; n <= tries; n++) { await s.go(); await s.go(); const it = await s.boot(); expect((await it.call('POST', '/stop', { reason })).status).toBe(204); }
    expect([reason, ...await state(s, id)]).toEqual([reason, 'failed', tries, reason === 'lost' || reason === 'walls' ? 'ours' : reason]);
    await s.go(); await s.go();
  }
  expect(s.door.here).toEqual([]);
}));

test('a provider that loses its answers makes one machine, and one that is full is asked again', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  for (const lost of ['before', 'after', 'after', 'before'] as const) { s.door.lost = lost; await s.go(); }
  expect([s.door.here, (await s.attempts(id)).map(({ machineId }) => machineId)]).toEqual([['m1'], ['m1']]);
  s.door.lost = null; await s.go();
  expect(s.door.said.filter((said) => said.startsWith('start'))).toEqual(Array(s.door.said.length).fill(`start ${id}:1`));
  await s.draw(10);
  expect((await s.row(id)).state).toBe('done');
  // Full: no try is used up, the hold stays, and it goes on when there is one.
  s.door.full = true;
  const next = await s.waiting(s.member);
  for (let n = 0; n < 5; n++) { await s.go(); await s.go(); expect(await s.attempts(next)).toEqual([]); await s.later(70); }
  expect((await s.member.ask('GET', s.at(next))).body.state).toBe('waiting');
  s.door.full = false; await s.go();
  expect((await s.row(next)).state).toBe('starting');
}));

test('a cancel while the order’s answer is unknown leaves no machine behind', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  // The list doesn't answer either: nothing is known but that it was asked for.
  const { list } = s.door; s.door.list = async () => { throw new Error('no answer'); }; s.door.lost = 'after';
  await s.go();
  await s.member.ask('POST', s.at(id, '/cancel'));
  s.door.list = list; s.door.lost = null;
  await s.go(); await s.go();
  expect([s.door.here, (await s.attempts(id))[0]!.goneAt !== null]).toEqual([[], true]);
  // One that never came to be is forgotten after a while.
  s.door.lost = 'before';
  const never = await s.waiting(s.member);
  await s.go(); await s.member.ask('POST', s.at(never, '/cancel')); await s.go();
  expect((await s.attempts(never))[0]!.goneAt).toBeNull();
  await s.later(700); await s.go();
  expect((await s.attempts(never))[0]!.goneAt).not.toBeNull();
}));

test('machines of no render are ended, and a render whose machine is gone goes to another', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  await s.go();
  for (const key of [`${id}:7`, `${crypto.randomUUID()}:1`, 'something else']) await s.door.start({ ...s.door.newest, key });
  await s.go();
  expect(s.door.here).toEqual(['m1']);
  // It dies without a word.
  s.door.die('m1'); await s.go();
  expect(await state(s, id)).toEqual(['waiting', 1, undefined]);
  await s.go();
  expect(await state(s, id)).toEqual(['starting', 2, undefined]);
  // Nothing answers: nobody is given up for that alone, nor is anything of theirs ended.
  const it = await s.boot(); s.door.down = true; await it.alive('drawing'); await s.go();
  expect(await state(s, id)).toEqual(['drawing', 2, undefined]);
  // One that won't end is told so each time, and holds its place meanwhile.
  s.door.down = false; s.door.deaf = true;
  await s.member.ask('POST', s.at(id, '/cancel')); await s.go(); await s.go();
  expect(s.door.said.filter((said) => said === 'end m5')).toHaveLength(2);
  expect((await s.attempts(id))[1]!.goneAt).toBeNull();
}));

test('a silent machine is given up, but not for a silence of ours', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  s.priced(({ free }) => { free.seconds = 10_000; });
  await s.go();
  const it = await s.boot(); await it.alive('drawing', 100); await s.later(1000);
  // We were away: it gets its time to be heard again.
  await s.go(new Date());
  expect(await state(s, id)).toEqual(['drawing', 1, undefined]);
  expect((await it.alive('drawing', 200)).status).toBe(401);
  expect((await it.exchange()).status).toBe(200);
  // Even so it drew for longer than it may.
  expect((await it.alive('drawing', 200)).status).toBe(410);
  expect(await state(s, id)).toEqual(['failed', 1, 'too_slow']);
  const other = await s.waiting(s.member); await s.go(); await s.go();
  await (await s.boot()).alive('drawing', 100); await s.later(200); await s.go();
  expect(await state(s, other)).toEqual(['starting', 2, undefined]);
  // One that never asks for its pass, too.
  await s.go(); await s.go(); await s.later(600); await s.go(); expect(await state(s, other)).toEqual(['starting', 2, undefined]);
  await s.later(400); await s.go(); expect(await state(s, other)).toEqual(['failed', 2, 'ours']);
}));

test('the server gone for days in the middle of a render: nobody pays, and it is drawn again', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  await s.go();
  const it = await s.boot(); await it.alive('drawing', 500);
  // The provider ended it at its longest time.
  s.door.die('m1'); await s.later(3 * 86_400); await s.go(new Date());
  expect(await state(s, id)).toEqual(['starting', 2, undefined]);
  expect((await it.finish(crypto.randomUUID())).status).toBe(410);
  await s.go(new Date()); await s.draw(20);
  expect((await s.member.ask('GET', s.at(id))).body).toMatchObject({ state: 'done', cost: 2 });
  expect(await s.credits()).toMatchObject({ used: 2, held: 0 });
}));

test('no workspace takes all machines, and none goes past the day', () => withData(async (data) => {
  const s = await studio(data), { member, owner } = s, { db } = data, own = (await db.select().from(workspaces).where(eq(workspaces.defaultOf, owner.id)))[0]!.id;
  await s.paid(own, 100, 'own');
  const theirs = [await s.waiting(member), await s.waiting(member), await s.waiting(member)], late = await s.waiting(owner, { workspaceId: own });
  await s.go();
  const states = async () => Promise.all([...theirs, late].map(async (id) => (await s.row(id)).state));
  expect(await states()).toEqual(['starting', 'starting', 'waiting', 'starting']);
  expect((await member.ask('GET', s.at(theirs[2]!))).body.ahead).toBe(0);
  // One person has only so many under way, in all workspaces together.
  await s.waiting(member);
  expect((await s.press(member)).body.error).toMatchObject({ code: 'limit_reached', reason: 'cloudRenders' });
  // The day is spent: nothing new, and no price either. Tomorrow it goes on.
  s.priced(({ limits }) => { limits.machines = 9; limits.workspace = 9; limits.dayNano = 5_500_000; limits.workspaceDayNano = 5_500_000; });
  await s.go();
  expect(await states()).toEqual(['starting', 'starting', 'waiting', 'starting']);
  expect((await member.ask('POST', '/v2/cloud-renders/price', s.asking())).body.error).toEqual({ code: 'cloud_unavailable', reason: 'busy' });
}));

test('Cloud pauses for a workspace whose renders come to nothing, until one of us looked; not when others fail too', () => withData(async (data) => {
  const s = await studio(data), { member, owner } = s, { db } = data;
  const fails = async (who = member, more = {}) => { const id = await s.waiting(who, more); await s.go(); const it = await s.boot(); await it.alive('drawing'); await s.later(90); await it.call('POST', '/stop', { reason: 'shader' }); await s.go(); await s.go(); return id; };
  s.priced(({ free }) => { free.seconds = 200; });
  await fails(); await fails();
  const third = await s.waiting(member); await s.go();
  const it = await s.boot(); await it.alive('drawing'); await s.later(90); await it.call('POST', '/stop', { reason: 'shader' });
  expect((await s.row(third)).state).toBe('failed');
  expect(said(await member.ask('POST', '/v2/cloud-renders/price', s.asking()))).toEqual([403, 'cloud_paused']);
  expect(said(await s.press(member))).toEqual([403, 'cloud_paused']);
  expect((await db.select().from(moderationLog)).map(({ action, workspaceId }) => [action, workspaceId])).toEqual([['cloud_paused', s.workspace]]);
  await s.later(1);
  const us = await s.us();
  expect((await us('GET', '/cloud-renders')).body).toMatchObject({ paused: [{ workspace: { id: s.workspace } }], claims: [] });
  expect((await us('POST', `/workspaces/${s.workspace}/cloud-looked`, { reason: 'a shader of theirs' })).status).toBe(204);
  expect((await us('GET', '/cloud-renders')).body.paused).toEqual([]);
  expect((await member.ask('POST', '/v2/cloud-renders/price', s.asking())).status).toBe(200);
  // As many workspaces as it takes to be our fault.
  await s.later(7200);
  const [own, other] = await Promise.all([owner, member].map(async ({ id }) => (await db.select().from(workspaces).where(eq(workspaces.defaultOf, id)))[0]!.id));
  await s.paid(own!, 1000, 'own'); await s.paid(other!, 1000, 'other');
  await fails(owner, { workspaceId: own }); await fails(member, { workspaceId: other });
  for (let n = 0; n < 4; n++) await fails();
  expect((await member.ask('POST', '/v2/cloud-renders/price', s.asking())).status).toBe(200);
}));

test('when a plan ends, what a machine draws is finished and nothing new starts', () => withData(async (data) => {
  const s = await studio(data), { member } = s;
  s.priced(({ limits }) => { limits.workspace = 1; });
  const drawing = await s.waiting(member), waits = await s.waiting(member);
  await s.go();
  await data.db.update(subscriptions).set({ status: 'canceled' });
  await s.draw(20); await s.go(); await s.go();
  expect([(await s.row(drawing)).state, (await s.row(waits)).state]).toEqual(['done', 'waiting']);
  await s.later(86_500); await s.go();
  expect(await state(s, waits)).toEqual(['failed', 0, 'expired']);
}));

test('renders end with the project, the workspace or the person they are of', () => withData(async (data) => {
  const s = await studio(data), { member, owner } = s, { db } = data;
  s.priced(({ limits }) => { limits.workspace = 9; limits.machines = 9; limits.person = 9; });
  const own = (await db.select().from(workspaces).where(eq(workspaces.defaultOf, owner.id)))[0]!.id;
  const moved = await s.waiting(member, { projectId: s.film }), deleted = await s.waiting(member, { projectId: s.other }), rest = await s.waiting(member);
  await s.go(); const drawn = await s.draw(20), done = s.door.newest.key.split(':')[0]!;
  expect(drawn.status).toBe(204);
  await db.update(projects).set({ workspaceId: own }).where(eq(projects.id, s.film));
  await db.update(projects).set({ deletedAt: new Date() }).where(eq(projects.id, s.other));
  await s.go();
  for (const id of [moved, deleted, rest].filter((id) => id !== done && id !== rest)) expect(await state(s, id)).toEqual(['failed', 1, 'no_access']);
  // Their account is gone: so is all that they sent, and every video.
  const last = await s.waiting(member);
  await db.delete(workspaceMembers).where(eq(workspaceMembers.userId, member.id)); await db.delete(user).where(eq(user.id, member.id));
  await s.go(); await letGo(db); await s.go();
  expect(await state(s, last)).toEqual(['failed', expect.any(Number), 'no_access']);
  expect(await s.kept()).toEqual([]);
  expect(await s.credits()).toMatchObject({ held: 0 });
  await s.go();
  expect(s.door.here).toEqual([]);
}));

test('a suspended workspace’s renders end, and what they left stays for whoever looks', () => withData(async (data) => {
  const s = await studio(data), { member } = s, secret = bytesOf('off the cloud'), sha = await sha256Hex(secret);
  await s.waiting(member, {}, [bytesOf('ordinary')]);
  const once = await s.waiting(member, { offCloud: [sha] }, [secret]);
  await data.db.update(workspaces).set({ suspendedAt: new Date() }).where(eq(workspaces.id, s.workspace));
  await s.go();
  expect(await state(s, once)).toEqual(['failed', 0, 'no_access']);
  await s.later(40 * 86_400); await letGo(data.db); await s.go();
  expect((await s.kept()).map(({ sha256 }) => sha256)).toEqual([await sha256Hex(bytesOf('ordinary'))]);
}));

test('a long video comes in parts, and is read back before anyone has it', () => withData(async (data) => {
  const s = await studio(data), long = film('x'.repeat(17 * 1024 * 1024)), id = await s.waiting(s.member, { settings: { ...settings, delivery: { ...settings.delivery, bitrateKbps: 100_000 } } });
  await s.go();
  const it = await s.boot(); await it.alive('checking', 1000);
  // What came isn't what it said would come: nothing of it stays.
  const lie = (await it.call('POST', '/uploads', { sha: 'a'.repeat(64), size: 40 })).body;
  await it.call('PUT', `/uploads/${lie.id}/parts/1`, long.subarray(0, 40), { 'content-length': '40' });
  expect(said(await it.call('POST', `/uploads/${lie.id}/finish`))).toEqual([422, 'hash_mismatch']);
  const { id: upload } = await it.send(long);
  expect((await it.finish(upload)).status).toBe(204);
  expect((await s.member.ask('GET', s.at(id))).body).toMatchObject({ state: 'done', video: { sha256: await sha256Hex(long), size: long.length } });
  const end = await s.member.request('GET', s.at(id, '/video'), undefined, { range: `bytes=${long.length - 3}-${long.length - 1}` });
  expect([end.status, await end.text()]).toEqual([206, 'xxx']);
}));

/** What is in the bucket for renders, whoever knows of it. */
const bytesLeft = async (s: Studio) => (await s.env.MEDIA.list({ prefix: 'cloud/' })).objects.length;
/** A small file on its way into the bucket, which stands still before its bytes are there. `killed`: nothing comes after them. */
async function halfway(s: Studio, id: string, bytes: Uint8Array, killed: boolean) {
  const { MEDIA } = s.env, put = MEDIA.put.bind(MEDIA) as (...all: unknown[]) => Promise<never>;
  let reached!: () => void, go!: () => void;
  const there = new Promise<void>((done) => { reached = done; }), gate = new Promise<void>((done) => { go = done; });
  MEDIA.put = (async (...all: unknown[]) => { reached(); await gate; const made = await put(...all); if (killed) throw new Error('killed'); return made; }) as never;
  await s.member.ask('POST', s.at(id, '/files'), { files: await s.naming([bytes], { once: true }) });
  const answer = s.member.ask('POST', s.at(id, '/media'), await mediaForm([bytes]));
  await there; MEDIA.put = put as never;
  return () => { go(); return answer; };
}
test('bytes that land after their render was cancelled and cleaned up don’t stay', () => withData(async (data) => {
  const s = await studio(data), { db } = data, small = bytesOf('kept off the cloud');
  for (const killed of [false, true]) {
    const { id } = await s.press(s.member), land = await halfway(s, id, small, killed);
    await s.member.ask('POST', s.at(id, '/cancel')); await s.go();
    expect(await s.kept()).toEqual([]);
    const answer = await land();
    if (!killed) expect([answer.body, await bytesLeft(s)]).toEqual([{ stored: [], rejected: [{ sha256: await sha256Hex(small), code: 'try_again' }] }, 0]);
    expect((await s.stored()).used).toBe(0);
    // Whoever wrote them may be gone too: it is known for as long as somebody may be writing.
    await s.later(3700); await s.go();
    expect([await bytesLeft(s), await db.$count(cloudFiles)]).toEqual([0, 0]);
  }
  // Sent large meanwhile, that is the file; what the small one still writes is nobody's.
  const { id } = await s.press(s.member), land = await halfway(s, id, small, true), sha = await sha256Hex(small);
  const up = (await s.member.ask('POST', s.at(id, '/uploads'), { sha })).body.id;
  await s.member.request('PUT', s.at(id, `/uploads/${up}/parts/1`), small, { 'content-length': String(small.length) });
  expect((await s.member.ask('POST', s.at(id, `/uploads/${up}/finish`))).body).toEqual({ state: 'stored' });
  await land();
  expect((await s.kept()).map(({ ready }) => ready)).toEqual([true]);
  await s.later(3700); await s.go();
  expect([await bytesLeft(s), (await s.member.ask('POST', s.at(id, '/ready'), { manifest: sha, files: 1 })).body.state]).toEqual([1, 'waiting']);
  await s.member.ask('POST', s.at(id, '/cancel')); await s.go(); await s.later(3700); await s.go();
  expect([await bytesLeft(s), await db.$count(cloudFiles)]).toEqual([0, 0]);
}));

test('an upload that couldn’t be stopped is known until it is', () => withData(async (data) => {
  const s = await studio(data), { MEDIA } = s.env, resume = MEDIA.resumeMultipartUpload.bind(MEDIA), large = bytesOf('a large one'), sha = await sha256Hex(large), { id } = await s.press(s.member);
  await s.member.ask('POST', s.at(id, '/files'), { files: await s.naming([large], { once: true }) });
  const { id: up } = (await s.member.ask('POST', s.at(id, '/uploads'), { sha })).body;
  await s.member.request('PUT', s.at(id, `/uploads/${up}/parts/1`), large, { 'content-length': String(large.length) });
  const [row] = await data.db.select().from(uploads);
  MEDIA.resumeMultipartUpload = (key, one) => ({ ...resume(key, one), abort: async () => { throw new Error('no answer'); } });
  await s.member.ask('POST', s.at(id, '/cancel')); await s.go();
  // A finish that was on its way gets there after all.
  await resume(row!.key, row!.multipartId).complete([{ partNumber: 1, etag: `1-${large.length}` }]);
  MEDIA.resumeMultipartUpload = resume;
  await s.go();
  expect([await bytesLeft(s), await data.db.$count(uploads)]).toEqual([0, 0]);
}));

test('an attempt has one video, on its way or whole', () => withData(async (data) => {
  const s = await studio(data), { db } = data, id = await s.waiting(s.member), videos = () => db.select().from(uploads).where(eq(uploads.renderId, id));
  await s.go();
  const it = await s.boot(), begin = async (one: Uint8Array) => it.call('POST', '/uploads', { sha: await sha256Hex(one), size: one.length }), one = film('one'), two = film('another');
  const first = (await begin(one)).body.id;
  await it.call('PUT', `/uploads/${first}/parts/1`, one, { 'content-length': String(one.length) });
  // Made anew it is another: the one before goes, bytes and all.
  const second = (await begin(two)).body.id;
  expect((await videos()).map(({ id }) => id)).toEqual([second]);
  expect((await it.call('POST', `/uploads/${first}/finish`)).status).toBe(404);
  await it.call('PUT', `/uploads/${second}/parts/1`, two, { 'content-length': String(two.length) });
  expect((await it.call('POST', `/uploads/${second}/finish`)).status).toBe(200);
  expect(said(await begin(one))).toEqual([409, 'changed']);
  expect((await s.kept()).filter(({ attempt }) => attempt !== null).map(({ id }) => id)).toEqual([second]);
  // Whatever our code does, the database has no second.
  const [kept] = (await s.kept()).filter(({ attempt }) => attempt !== null), upload = { workspaceId: s.workspace, renderId: id, attempt: 1, userId: s.member.id, byGuest: false, kind: 'render' as const, size: 1, partBytes: 1, multipartId: 'x', expiresAt: new Date() };
  await expect(db.insert(cloudFiles).values({ ...kept!, id: crypto.randomUUID(), sha256: 'e'.repeat(64), key: 'cloud/other' }).then()).rejects.toThrow();
  await db.insert(uploads).values({ ...upload, sha: 'a'.repeat(64), key: 'a' });
  await expect(db.insert(uploads).values({ ...upload, sha: 'b'.repeat(64), key: 'b' }).then()).rejects.toThrow();
}));

test('half a video, half a file and what was sent for one render go at once', () => withData(async (data) => {
  const s = await studio(data), { member } = s, large = bytesOf('a large one'), sha = await sha256Hex(large), { db } = data;
  const { id } = await s.press(member), files = await s.naming([large], { once: true });
  await member.ask('POST', s.at(id, '/files'), { files });
  const open = (await member.ask('POST', s.at(id, '/uploads'), { sha })).body;
  expect(open).toMatchObject({ state: 'open', partCount: 1 });
  expect((await member.request('PUT', s.at(id, `/uploads/${open.id}/parts/1`), large, { 'content-length': String(large.length) })).status).toBe(204);
  expect((await s.stored()).uploading).toBe((await s.row(id)).room + large.length);
  await member.ask('POST', s.at(id, '/cancel')); await s.go();
  expect([await db.$count(uploads), await s.kept()]).toEqual([0, []]);
  expect((await s.stored()).used).toBe(0);
  // Sent whole, it is this render's alone, and is there until that ends.
  const next = await s.press(member);
  await member.ask('POST', s.at(next.id, '/files'), { files });
  const up = (await member.ask('POST', s.at(next.id, '/uploads'), { sha })).body.id;
  await member.request('PUT', s.at(next.id, `/uploads/${up}/parts/1`), large, { 'content-length': String(large.length) });
  expect((await member.ask('POST', s.at(next.id, `/uploads/${up}/finish`))).body).toEqual({ state: 'stored' });
  expect(await s.kept()).toEqual([expect.objectContaining({ renderId: next.id, attempt: null, sha256: sha })]);
  expect((await member.ask('POST', s.at(next.id, '/ready'), { manifest: sha, files: 1 })).body.state).toBe('waiting');
  await s.go();
  const it = await s.boot(); await it.alive('drawing');
  await it.call('POST', '/uploads', { sha: await sha256Hex(film()), size: film().length });
  await member.ask('POST', s.at(next.id, '/cancel')); await s.go();
  expect([await db.$count(uploads), await s.kept()]).toEqual([0, []]);
}));

test('the scheduled run goes on with renders when nothing else does', () => withData(async (data) => {
  const s = await studio(data), id = await s.waiting(s.member);
  await runGc(data, s.env);
  expect((await s.row(id)).state).toBe('starting');
}));

test('the driver comes back for as long as there is something to do, and hears a poke while it works', () => withData(async (data) => {
  const s = await studio(data), alarms: (number | null)[] = [];
  const driver = new CloudRenders({ storage: { setAlarm: async (at: number | Date) => { alarms.push(Number(at) - Date.now()); }, deleteAlarm: async () => { alarms.push(null); } } }, s.env, () => ({ ...data, end: async () => {} }));
  await driver.alarm(); expect(alarms.splice(0)).toEqual([null]);
  const id = await s.waiting(s.member);
  expect((await driver.fetch()).status).toBe(204);
  await driver.alarm();
  expect((await s.row(id)).state).toBe('starting');
  expect(alarms.splice(0).at(-1)).toBeGreaterThan(4000);
  const { list } = s.door; s.door.list = async () => { await driver.fetch(); return list.call(s.door); };
  await driver.alarm(); expect(alarms.splice(0).at(-1)).toBeLessThan(100);
  // The database doesn't answer: it comes back all the same.
  const broken = new CloudRenders({ storage: { setAlarm: async (at: number | Date) => { alarms.push(Number(at) - Date.now()); }, deleteAlarm: async () => {} } }, s.env, () => { throw new Error('down'); });
  await broken.alarm(); expect(alarms.at(-1)).toBeGreaterThan(10_000);
}));
