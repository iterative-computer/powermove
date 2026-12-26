import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { createApp } from '../src/app';
import type { Data } from '../src/db/client';
import { session } from '../src/db/auth-schema';
import { personKeys, publishers } from '../src/db/schema';
import { changeAt, changed, telling, tellingAfter } from '../src/live';
import { PER_ACCOUNT, PER_SESSION } from '../src/live-object';
import { stack, subscribe } from './billing-helpers';
import { withData } from './db';
import { FakeLive, type Line } from './live';
import { signInAgain } from './helpers';
import { mac } from './people-helpers';
import { commitOf, pushed, settings, studio, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const project = (id: string) => ({ project: id }), workspace = (id: string) => ({ workspace: id }), you = { you: true };

async function scene(data: Data) {
  const s = await studio(data), live = new FakeLive();
  s.env.LIVE = live as unknown as DurableObjectNamespace;
  const open = async (who: Who): Promise<Line> => {
    const answer = await who.request('GET', '/v1/live', undefined, { Upgrade: 'websocket' });
    if (answer.status !== 101) throw new Error(`not open: ${answer.status}`);
    return live.of(who.id).at(-1)!;
  };
  /** What each of these heard since they were last asked, once everything is sent: projects, workspaces, then themselves. */
  const heard = async (...lines: Line[]) => { await s.done(); return lines.map((line) => line.heard().sort((a, b) => JSON.stringify(a) < JSON.stringify(b) ? -1 : 1)); };
  /** The same account on another Mac. */
  const again = async (who: Who) => {
    const { headers } = await signInAgain(data, s.env, who.id);
    return { ...who, request: (method: string, path: string, body?: unknown, more?: Record<string, string>) => who.request(method, path, body, { ...headers, ...more }) } as Who;
  };
  return { s, live, open, heard, again };
}

test('a push is heard by everyone in the project, and by nobody else', () => withData(async (data) => {
  const { s, live, open, heard } = await scene(data);
  const lines = await Promise.all([s.owner, s.member, s.guest, s.stranger].map(open));
  expect((await pushed(s.member, s.film, null, await commitOf({ 'a.txt': 'one' }))).status).toBe(200);
  // Once each: not for the objects on their way up.
  expect(await heard(...lines)).toEqual([[project(s.film)], [project(s.film)], [project(s.film)], []]);
  // Where the guest isn't.
  expect((await pushed(s.member, s.other, null, await commitOf({ 'a.txt': 'one' }))).status).toBe(200);
  expect(await heard(...lines)).toEqual([[project(s.other)], [project(s.other)], [], []]);
  // A push that is refused changed nothing, and neither does reading.
  live.requests = 0;
  expect((await pushed(s.member, s.other, null, await commitOf({ 'a.txt': 'two' }))).status).not.toBe(200);
  for (const path of [`/v2/projects/${s.film}/refs`, '/v2/notices', '/v2/workspaces']) expect((await s.owner.ask('GET', path)).status).toBe(200);
  expect(await heard(...lines)).toEqual([[], [], [], []]);
  expect(live.requests).toBe(0);
}));

test('whoever is removed hears that, and nothing from there afterwards', () => withData(async (data) => {
  const { s, open, heard } = await scene(data), [owner, member, guest] = await Promise.all([s.owner, s.member, s.guest].map(open)) as [Line, Line, Line];
  expect((await s.owner.ask('DELETE', `/v2/projects/${s.film}/guests/${s.guest.id}`)).status).toBe(204);
  expect(await heard(owner, member, guest)).toEqual([[project(s.film), workspace(s.workspace)], [project(s.film), workspace(s.workspace)], [you]]);
  expect((await s.owner.ask('DELETE', `/v2/workspaces/${s.workspace}/members/${s.member.id}`)).status).toBe(204);
  expect(await heard(owner, member)).toEqual([[workspace(s.workspace)], [you]]);
  expect((await pushed(s.owner, s.film, null, await commitOf({ 'a.txt': 'one' }))).status).toBe(200);
  expect((await s.owner.ask('PATCH', `/v2/workspaces/${s.workspace}`, { name: 'Elsewhere' })).status).toBe(200);
  expect(await heard(owner, member, guest)).toEqual([[project(s.film), workspace(s.workspace)], [], []]);
}));

test('a guest who leaves hears it on their other Macs, and the project goes on without them', () => withData(async (data) => {
  const { s, open, heard, again } = await scene(data), [owner, guest, other] = [await open(s.owner), await open(s.guest), await open(await again(s.guest))];
  await s.guest.ask('POST', `/v2/projects/${s.film}/leave`);
  expect(await heard(owner, guest, other)).toEqual([[project(s.film), workspace(s.workspace), you], [you], [you]]);
}));

test('signing out closes that Mac’s line and no other; signed out there is none to open', () => withData(async (data) => {
  const { s, open, heard, again } = await scene(data), second = await again(s.member), [first, other] = [await open(s.member), await open(second)];
  expect((await s.member.request('POST', '/v1/auth/sign-out')).status).toBe(200);
  expect(await heard(first, other)).toEqual([[], [you]]);
  expect([first.closed, other.closed]).toEqual([4401, null]);
  expect((await s.member.request('GET', '/v1/live', undefined, { Upgrade: 'websocket' })).status).toBe(401);
  // One whose sign-in ended with nobody saying so is closed at the next word, and isn't given it.
  await data.db.update(session).set({ expiresAt: new Date(Date.now() - 1000) }).where(eq(session.userId, s.member.id));
  await pushed(s.owner, s.film, null, await commitOf({ 'a.txt': 'one' }));
  await s.done();
  // Nobody is asked about an account with no sign-in at all, unless it is about the account.
  expect([other.heard(), other.closed]).toEqual([[], null]);
  const third = await open(await again(s.member));
  await pushed(s.owner, s.other, null, await commitOf({ 'a.txt': 'one' }));
  expect(await heard(other, third)).toEqual([[], [project(s.other)]]);
  expect(other.closed).toBe(4401);
}));

test('a Mac that is removed has its line closed, and the others hear of it', () => withData(async (data) => {
  const { s, open, heard, again } = await scene(data), laptop = await again(s.owner), key = await mac();
  const [here, lost] = [await open(s.owner), await open(laptop)];
  const added = await (await laptop.request('POST', '/v2/person/keys', { name: 'Laptop', publicKey: key.publicKey, syncKey: key.syncKey })).json() as { id: string; fingerprint: string };
  await data.db.update(personKeys).set({ usableAt: new Date(Date.now() - 1000) }).where(eq(personKeys.id, added.id));
  await heard(here, lost);
  expect((await s.owner.signed('remove_mac', { keyId: added.id, fingerprint: added.fingerprint }, 'DELETE', `/v2/person/keys/${added.id}`)).status).toBe(204);
  expect(await heard(here, lost)).toEqual([[you], []]);
  expect([here.closed, lost.closed]).toEqual([null, 4401]);
}));

test('a deleted account’s lines are closed, and whoever it worked with hears of it', () => withData(async (data) => {
  const { s, open, heard } = await scene(data), [owner, member] = [await open(s.owner), await open(s.member)];
  expect((await s.member.request('DELETE', '/v1/me')).status).toBe(204);
  expect(await heard(owner, member)).toEqual([[workspace(s.workspace)], []]);
  expect(member.closed).toBe(4401);
}));

test('an object that is gone stops nothing, and its apps are told again once they are back', () => withData(async (data) => {
  const { s, live, open, heard } = await scene(data), [owner, member] = [await open(s.owner), await open(s.member)];
  live.die(s.member.id);
  const first = await commitOf({ 'a.txt': 'one' });
  expect((await pushed(s.owner, s.film, null, first)).status).toBe(200);
  expect(await heard(owner, member)).toEqual([[project(s.film)], []]);
  live.dead.clear();
  const back = await open(s.member);
  expect((await pushed(s.owner, s.film, first.commit, await commitOf({ 'a.txt': 'two' }, [first.commit]))).status).toBe(200);
  expect(await heard(owner, back)).toEqual([[project(s.film)], [project(s.film)]]);
  // One line that broke keeps nothing from the account's others.
  const other = await open(s.member);
  back.broken = true;
  await s.owner.ask('PATCH', `/v2/projects/${s.film}`, { name: 'Film' });
  expect(await heard(other)).toEqual([[project(s.film), workspace(s.workspace)]]);
}));

test('an answer waits for none of it, and neither the database nor the objects can fail one', () => withData(async (data) => {
  const { s, live, open } = await scene(data);
  await open(s.member);
  let answered = false;
  const held = Promise.withResolvers<void>(), get = live.get.bind(live);
  live.get = (id) => ({ fetch: async (input: string, init?: RequestInit) => { await held.promise; expect(answered).toBe(true); return get(id).fetch(input, init); } });
  expect((await s.owner.ask('PATCH', `/v2/projects/${s.film}`, { name: 'Film' })).status).toBe(200);
  answered = true; held.resolve(); await s.done();
  const quiet = console.error; console.error = () => {};
  try {
    const waiting: Promise<unknown>[] = [], app = createApp({ data: (() => { let opened = 0; return () => ({ ...data, end: async () => {}, ...(opened++ && { db: null as never }) }); })() });
    const answer = await app.request(`/v2/projects/${s.film}`, { method: 'PATCH', headers: { ...s.owner.headers, 'content-type': 'application/json' }, body: '{"name":"Film 2"}' }, s.env, { waitUntil: (promise: Promise<unknown>) => { waiting.push(promise); } } as never);
    expect(answer.status).toBe(200);
    expect(waiting).toHaveLength(1);
    await Promise.all(waiting);
  } finally { console.error = quiet; }
}));

test('invites, renders and Macs are heard by whom they are about', () => withData(async (data) => {
  const { s, open, heard, again } = await scene(data), [owner, member, guest, stranger] = await Promise.all([s.owner, s.member, s.guest, s.stranger].map(open)) as [Line, Line, Line, Line];
  const invite = async (to: string) => (await s.owner.signed('invite', { projectId: s.film, to, extensions: [] }, 'POST', `/v2/projects/${s.film}/invites`, { to })).body.invite.id;
  const all = [project(s.film), workspace(s.workspace)];
  const id = await invite('stranger@example.com');
  expect(await heard(owner, member, guest, stranger)).toEqual([all, all, [project(s.film)], [you]]);
  await s.owner.ask('DELETE', `/v2/invites/${id}`);
  expect(await heard(owner, member, guest, stranger)).toEqual([[workspace(s.workspace), you], [workspace(s.workspace)], [], [you]]);
  await data.db.insert(publishers).values({ handle: 'somebody', userId: s.stranger.id });
  const second = await invite('@somebody');
  expect((await heard(owner, member, guest, stranger))[3]).toEqual([you]);
  expect((await s.stranger.signed('accept_invite', { inviteId: second }, 'POST', `/v2/invites/${second}/accept`)).status).toBe(200);
  expect(await heard(owner, member, guest, stranger)).toEqual([[...all, you], [...all, you], [project(s.film), you], [project(s.film), you]]);

  const made = await commitOf({ 'project.json': '{}' });
  await pushed(s.member, s.film, null, made);
  await heard(owner, member, guest, stranger);
  const render = await s.member.ask('POST', `/v2/projects/${s.film}/renders`, { id: crypto.randomUUID(), commit: made.commit, comp: 'main', to: s.owner.id, extensions: [], settings });
  expect(render.status).toBe(200);
  expect(await heard(owner, member, guest)).toEqual([[...all, you], all, [project(s.film)]]);
  expect((await s.owner.ask('POST', `/v2/projects/${s.film}/renders/${render.body.id}/decline`)).status).toBe(200);
  expect(await heard(owner, member, guest)).toEqual([[project(s.film)], [project(s.film), you], [project(s.film)]]);

  const other = await open(await again(s.owner)), key = await mac();
  expect((await s.owner.ask('POST', '/v2/person/keys', { name: 'Another', publicKey: key.publicKey, syncKey: key.syncKey })).status).toBe(201);
  expect(await heard(owner, other, member)).toEqual([[you], [you], []]);
}));

test('a plan that Stripe tells of is heard in its workspace', () => withData(async (data) => {
  const s = await stack(data), live = new FakeLive();
  try {
    s.env.LIVE = live as unknown as DurableObjectNamespace;
    expect((await s.app.request('/v1/live', { headers: { ...s.user.headers, Upgrade: 'websocket' } }, s.env)).status).toBe(101);
    await subscribe(s);
    const line = live.of(s.user.id)[0]!;
    for (let i = 0; i < 200 && !line.sent.length; i++) await Bun.sleep(10);
    expect(line.heard()).toContainEqual(workspace(s.user.workspaceId));
  } finally { await s.stop(); }
}));

test('who can be asked to render is there while their app is, whenever it last asked for anything', () => withData(async (data) => {
  const { s, live, open } = await scene(data);
  await pushed(s.owner, s.film, null, await commitOf({ 'a.txt': 'one' }));
  await data.db.execute(sql`insert into account_seen (user_id, at) values (${s.guest.id}, now() - interval '3 hours'), (${s.member.id}, now() - interval '1 hour')`);
  const people = async () => (await s.owner.ask('GET', `/v2/projects/${s.film}/renders/people`)).body.people.map((one: any) => [one.user.name, one.seen]);
  const before = await people();
  expect(before.every(([, seen]: [string, string]) => seen === 'day')).toBe(true);
  const guest = await open(s.guest);
  const after = await people();
  expect(after[0][1]).toBe('now');
  expect(after.filter(([, seen]: [string, string]) => seen === 'now')).toHaveLength(1);
  expect(guest.heard()).toEqual([]);
  live.die(s.guest.id);
  expect(await people()).toEqual(before);
}));

test('a Mac keeps its newest lines, and an account only so many', () => withData(async (data) => {
  const { s, live, open, again } = await scene(data), lines: Line[] = [];
  for (let i = 0; i < PER_SESSION + 2; i++) { lines.push(await open(s.owner)); await Bun.sleep(2); }
  expect(lines.map((line) => line.closed)).toEqual([4000, 4000, ...Array(PER_SESSION).fill(null)]);
  for (let i = PER_SESSION; i < PER_ACCOUNT; i++) await open(await again(s.owner));
  const over = await (await again(s.owner)).request('GET', '/v1/live', undefined, { Upgrade: 'websocket' });
  expect([over.status, over.headers.get('Retry-After')]).toEqual([429, '60']);
  // A Mac that is there already can still come back.
  await open(s.owner);
  expect(live.of(s.owner.id).filter((line) => line.closed === null)).toHaveLength(PER_ACCOUNT);
  expect((await s.owner.request('GET', '/v1/live')).status).toBe(426);
  s.env.LIVE = undefined;
  expect((await s.owner.request('GET', '/v1/live', undefined, { Upgrade: 'websocket' })).status).toBe(503);
}));

test('the scheduled run tells of what it did', () => withData(async (data) => {
  const { s, open } = await scene(data), owner = await open(s.owner), guest = await open(s.guest);
  await tellingAfter(s.env, () => ({ ...data, end: async () => {} }), async () => { changed({ workspace: s.workspace }); });
  expect([owner.heard(), guest.heard()]).toEqual([[workspace(s.workspace)], []]);
}));

test('every changing route tells of it, or is known not to', () => {
  const routes = [...new Set(createApp({ data: () => null as never }).routes.filter(({ method }) => !['GET', 'HEAD', 'ALL'].includes(method)).map(({ path }) => path))];
  expect(routes.length).toBeGreaterThan(80);
  // One listed here changes something and is under no path that says what: `changeAt` in src/live.ts says how to tell of it.
  expect(routes.filter((path) => changeAt(path, path, 'someone') === undefined)).toEqual([]);
  expect(changeAt('/v2/something/new', '/v2/something/new', 'someone')).toBeUndefined();
  expect(createApp({ data: () => null as never }).routes.some(({ handler }) => handler === telling)).toBe(true);
});

test('nothing in the object keeps it awake', async () => {
  const code = (await Bun.file(new URL('../src/live-object.ts', import.meta.url)).text()).replaceAll(/\/\*[\s\S]*?\*\/|\/\/.*/g, '');
  // Awake it is paid for by the second, for every account at once. It takes its lines with `acceptWebSocket` and waits for nothing.
  expect(code).toContain('this.ctx.acceptWebSocket(');
  expect(code.match(/\.accept\(|setTimeout|setInterval|scheduler|[aA]larm|waitUntil|storage|addEventListener|blockConcurrency|(?<!async )\bfetch\(|\bimport\b|\benv\b/g)).toBeNull();
  expect(code.match(/\bawait\b.*/g)).toHaveLength(1);
  expect(code).toContain("Pick<DurableObjectState, 'acceptWebSocket' | 'getWebSockets'>");
  // And whoever talks to it, which would wake it, is shown out.
  const { Live } = await import('../src/live-object'), said: number[] = [];
  new Live({} as never).webSocketMessage({ close: (code: number) => said.push(code) } as never);
  expect(said).toEqual([1008]);
});
