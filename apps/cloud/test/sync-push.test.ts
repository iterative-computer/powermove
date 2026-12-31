import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { encodeCommit, encodeTree, sha256Hex } from '@powermove/registry/git';
import { user } from '../src/db/auth-schema';
import { projectGuests, projects, workspaceMembers } from '../src/db/schema';
import { runGc } from '../src/gc';
import { versionOf } from '../src/sync/fetch';
import { withData, withQueries } from './db';
import type { FakeR2 } from './r2';
import { avatarOf, bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, object, pushed, source, studio, type Files, type Made, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const refs = (who: Who, project: string) => who.ask('GET', `/v2/projects/${project}/refs`).then((r) => r.body);
const code = (answer: { status: number; body: any }) => [answer.status, answer.body?.error?.code];
/** What a pull reads: the objects under `want`, whole. */
async function pull(who: Who, project: string, want: string[], have: string[] = []): Promise<Map<string, number>> {
  const { status, body } = await who.ask('POST', `/v2/projects/${project}/objects/list`, { want, have });
  if (status !== 200) throw new Error(JSON.stringify(body));
  const got = new Map<string, number>();
  for (let i = 0; i < body.objects.length; i += 500) {
    const response = await who.request('POST', `/v2/projects/${project}/objects/fetch`, { objects: body.objects.slice(i, i + 500).map((o: { sha: string }) => o.sha) });
    expect(response.status).toBe(200);
    const bytes = new Uint8Array(await response.arrayBuffer()), view = new DataView(bytes.buffer);
    for (let at = 0; at < bytes.length;) { const length = view.getUint32(at + 20); got.set(Buffer.from(bytes.subarray(at, at + 20)).toString('hex'), length); at += 24 + length; }
  }
  expect([...got.keys()]).toEqual(body.objects.map((o: { sha: string }) => o.sha));
  return got;
}
const shas = (...made: Made[]) => [...new Set(made.flatMap((m) => m.objects.map((o) => o.sha)))].sort();

test('a history says which versions somebody changed something in', () => withData(async (data) => {
  const s = await studio(data);
  const files = (x: number, extra: Record<string, string> = {}) => ({ 'project.json': '{"kind":"project"}', 'fonts.lock': '{"fonts":{}}', 'comps/a/layers/l.json': `{"kind":"layer","x":${x}}`, ...extra });
  const one = await commitOf(files(1)), theirs = await commitOf(files(2), [one.commit]);
  const noted = await commitOf(files(1, { 'fonts.lock': '{"fonts":{"Lilex":{}}}' }), [one.commit]), pulled = await commitOf(files(2, { 'fonts.lock': '{"fonts":{"Lilex":{}}}' }), [noted.commit, theirs.commit]);
  const renamed = await commitOf({ ...files(2, { 'fonts.lock': '{"fonts":{"Lilex":{}}}' }), 'project.json': '{"kind":"project","name":"New"}' }, [pulled.commit]);
  expect((await pushed(s.owner, s.film, null, one)).status).toBe(200);
  expect((await pushed(s.owner, s.film, one.commit, theirs)).status).toBe(200);
  expect((await pushed(s.member, s.film, theirs.commit, renamed, { also: [...noted.objects, ...pulled.objects] })).status).toBe(200);
  const made = (await s.owner.ask('GET', `/v2/projects/${s.film}/history`)).body.commits.map((c: any) => [c.commit, c.made]);
  expect(new Map(made)).toEqual(new Map([[one.commit, true], [theirs.commit, true], [noted.commit, false], [pulled.commit, false], [renamed.commit, true]]));
}));

test('a project goes up, comes down whole, and goes on from there', () => withData(async (data) => {
  const s = await studio(data), one = await commitOf({ 'project.json': '{"kind":"project"}', 'comps/a/layers/l.json': '{"kind":"layer","x":1}' });
  expect(await refs(s.member, s.film)).toMatchObject({ as: 'member', project: null, extensions: [], held: [], blocked: [] });
  const first = await pushed(s.owner, s.film, null, one);
  expect(first).toMatchObject({ status: 200, body: { as: 'owner', project: { commit: one.commit, by: { user: { id: s.owner.id }, as: 'owner' }, waiting: false } } });
  expect([...(await pull(s.guest, s.film, [one.commit])).keys()].sort()).toEqual(shas(one));
  const two = await commitOf({ 'project.json': '{"kind":"project"}', 'comps/a/layers/l.json': '{"kind":"layer","x":2}' }, [one.commit]);
  // The author a commit names is nobody's word but the pusher's; the server says who it was.
  expect((await pushed(s.guest, s.film, one.commit, two)).body.project).toMatchObject({ commit: two.commit, by: { user: { id: s.guest.id }, as: 'guest' } });
  const news = await pull(s.member, s.film, [two.commit], [one.commit]);
  expect([...news.keys()].sort()).toEqual(shas(two).filter((sha) => !shas(one).includes(sha)));
  expect((await s.member.ask('GET', `/v2/projects/${s.film}/history`)).body).toMatchObject({ commits: [{ commit: two.commit, made: true, by: { as: 'guest' } }, { commit: one.commit, made: true, by: { as: 'owner' } }], next: null });
  // The answer got lost: asked again it is the same, and nothing happens twice.
  expect(code(await s.guest.ask('POST', `/v2/projects/${s.film}/push`, { from: one.commit, to: two.commit }))).toEqual([200, undefined]);
  // Someone who never gave a name is still called something.
  await data.db.update(user).set({ name: '' });
  const avatar = await avatarOf(data, s.guest.id);
  expect((await refs(s.owner, s.film)).project.by.user).toEqual({ id: s.guest.id, name: 'guest', avatar });
  expect((await s.owner.ask('GET', `/v2/projects/${s.film}/exposure`)).body.guests).toEqual([{ id: s.guest.id, name: 'guest', avatar, invited: false }]);
  // Nobody else reads any of it.
  expect((await s.guest.ask('GET', `/v2/projects/${s.other}/refs`)).status).toBe(404);
  expect(code(await s.member.ask('POST', `/v2/projects/${s.other}/objects/list`, { want: ['a'.repeat(40)] }))).toEqual([422, 'objects_missing']);
}));

test('a ref only moves forward, from what was last seen', () => withData(async (data) => {
  const s = await studio(data), one = await commitOf({ a: '1' }), push = (to: string, from: string | null) => s.owner.ask('POST', `/v2/projects/${s.film}/push`, { from, to });
  const grown = await commitOf({ a: '0' }, [one.commit]);
  await s.owner.send(s.film, [...one.objects, ...grown.objects]);
  // A first push is one commit that comes from nowhere.
  expect((await push(grown.commit, null)).body.error).toMatchObject({ code: 'not_forward', reason: 'parents' });
  await push(one.commit, null);
  const two = await commitOf({ a: '2' }, [one.commit]), aside = await commitOf({ a: '3' }, [one.commit]), stray = await commitOf({ a: '4' });
  await pushed(s.owner, s.film, one.commit, two);
  const moved = await pushed(s.member, s.film, one.commit, aside);
  expect(moved).toMatchObject({ status: 409, body: { error: { code: 'moved', refs: { as: 'member', project: { commit: two.commit } } } } });
  // Not even from the right place: to one that leaves something out, goes back, or comes from nowhere.
  expect((await push(aside.commit, two.commit)).body.error).toMatchObject({ code: 'not_forward', reason: 'parents', commits: [aside.commit] });
  expect((await push(one.commit, two.commit)).body.project.commit).toBe(two.commit);
  expect((await pushed(s.member, s.film, two.commit, stray)).body.error).toMatchObject({ code: 'not_forward' });
  const merge = await commitOf({ a: '5' }, [two.commit, aside.commit]);
  expect((await pushed(s.member, s.film, two.commit, merge)).status).toBe(200);
}));

test('two pushes at the same moment: one lands, the other is told to pull', () => withData(async (data) => {
  const s = await studio(data), one = await commitOf({ a: '1' });
  await pushed(s.owner, s.film, null, one);
  const [mine, theirs] = [await commitOf({ a: '2' }, [one.commit]), await commitOf({ a: '3' }, [one.commit])];
  await s.owner.send(s.film, mine.objects); await s.member.send(s.film, theirs.objects);
  const both = await Promise.all([s.owner.ask('POST', `/v2/projects/${s.film}/push`, { from: one.commit, to: mine.commit }), s.member.ask('POST', `/v2/projects/${s.film}/push`, { from: one.commit, to: theirs.commit })]);
  expect(both.map((answer) => answer.status).sort()).toEqual([200, 409]);
  const lost = both.find((answer) => answer.status === 409)!, won = both.find((answer) => answer.status === 200)!;
  expect(lost.body.error.refs.project.commit).toBe(won.body.project.commit);
}));

test('two projects move one extension’s line: neither overwrites the other', () => withData(async (data) => {
  const s = await studio(data), glow = extensionId(1), v1 = await lineOf(source('glow', '1')), film = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } }));
  await data.db.delete(projectGuests);
  expect((await pushed(s.owner, s.film, null, film, { also: v1.objects, extensions: [{ id: glow, extensionId: 'glow', from: null, to: v1.commit }] })).body.extensions).toMatchObject([{ id: glow, extensionId: 'glow', commit: v1.commit, tree: v1.tree, waiting: false }]);
  const a = await lineOf(source('glow', '2a'), [v1.commit]), b = await lineOf(source('glow', '2b'), [v1.commit]);
  const next = await commitOf(lock({ [glow]: { id: 'glow', tree: a.tree } }), [film.commit]), other = await commitOf(lock({ [glow]: { id: 'glow', tree: b.tree } }));
  expect((await pushed(s.owner, s.film, film.commit, next, { also: a.objects, extensions: [{ id: glow, extensionId: 'glow', from: v1.commit, to: a.commit }] })).status).toBe(200);
  // Refused whole: the project's own ref stays too.
  expect(code(await pushed(s.member, s.other, null, other, { also: b.objects, extensions: [{ id: glow, extensionId: 'glow', from: v1.commit, to: b.commit }] }))).toEqual([409, 'moved']);
  expect((await refs(s.member, s.other)).project).toBeNull();
  const both = await lineOf(source('glow', '3'), [a.commit, b.commit]);
  expect((await pushed(s.member, s.other, null, other, { also: [...b.objects, ...both.objects], extensions: [{ id: glow, extensionId: 'glow', from: a.commit, to: both.commit }] })).status).toBe(200);
  // A change pushed from one project shows in the other's routine check.
  expect((await refs(s.owner, s.film)).extensions[0]).toMatchObject({ commit: both.commit, by: { user: { id: s.member.id }, as: 'member' } });
  // One extension per id, and a line's commits say nothing about who made them.
  const twin = await lineOf(source('glow', 'x')), again = await commitOf(lock({ [extensionId(2)]: { id: 'glow', tree: twin.tree } }), [other.commit]);
  expect((await pushed(s.owner, s.other, other.commit, again, { also: twin.objects, extensions: [{ id: extensionId(2), extensionId: 'glow', from: null, to: twin.commit }] })).body.error).toEqual({ code: 'extension_exists', extensionId: 'glow', existing: glow, newest: { commit: both.commit, tree: both.tree } });
  const signed = await commitOf(source('rig', 'x')), rig = await commitOf(lock({ [extensionId(3)]: { id: 'rig', tree: signed.tree } }), [other.commit]);
  expect((await pushed(s.owner, s.other, other.commit, rig, { also: signed.objects, extensions: [{ id: extensionId(3), extensionId: 'rig', from: null, to: signed.commit }] })).body.error).toEqual({ code: 'bad_extension', extensions: [extensionId(3)] });
}));

test('a push that names what isn’t there says what, and takes nothing', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha = await sha256Hex(clip), asset = JSON.stringify({ kind: 'asset', id: 'a', sha256: sha });
  const one = await commitOf({ 'assets/a.json': asset, 'comps/a/comp.json': '{}' }), hole = one.objects.find((o) => new TextDecoder().decode(o.body) === '{}')!;
  await s.owner.send(s.film, one.objects.filter((o) => o !== hole));
  const push = (more = {}) => s.owner.ask('POST', `/v2/projects/${s.film}/push`, { from: null, to: one.commit, ...more });
  expect(await push()).toEqual({ status: 422, body: { error: { code: 'objects_missing', objects: [hole.sha], media: [sha] } } });
  expect((await refs(s.owner, s.film)).project).toBeNull();
  await s.owner.send(s.film, [hole]);
  // Kept on a drive: written down, and still nothing anyone can fetch.
  expect((await push({ driveMedia: [{ sha256: sha, size: 4 }] })).status).toBe(200);
  const links = (who: Who, media: string[]) => who.ask('POST', `/v2/projects/${s.film}/downloads`, { media }).then((r) => r.body.media);
  expect(await links(s.guest, [sha, 'f'.repeat(64)])).toEqual([{ sha256: sha, state: 'drive', kind: 'original', size: 4, by: expect.objectContaining({ as: 'owner' }) }, { sha256: 'f'.repeat(64), state: 'unknown' }]);
  // Sent after all, it is there for everyone in the project.
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  const two = await commitOf({ 'assets/a.json': asset, b: '' }, [one.commit]);
  await pushed(s.owner, s.film, one.commit, two);
  const [link] = await links(s.guest, [sha]);
  expect(link).toMatchObject({ state: 'stored', size: 4 });
  const get = (headers = {}) => s.app.request(link.url, { headers }, s.env);
  expect(await (await get()).text()).toBe('clip');
  const part = await get({ range: 'bytes=1-2' });
  expect([part.status, await part.text(), part.headers.get('content-range')]).toEqual([206, 'li', 'bytes 1-2/4']);
  expect((await get({ range: 'bytes=9-' })).status).toBe(416);
  // The link stops with the person's place in the project, and can't be made up.
  await data.db.delete(projectGuests);
  expect((await get()).status).toBe(404);
  expect((await s.app.request(`${link.url}x`, {}, s.env)).status).toBe(404);
}));

test('naming another project’s file or commit gives a guest nothing', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('secret'), sha = await sha256Hex(clip), asset = JSON.stringify({ kind: 'asset', id: 'a', sha256: sha });
  const before = await commitOf({ old: 'secret' }), secret = await commitOf({ 'assets/a.json': asset, 'plan.json': '{"kind":"comp","name":"secret"}' }, [before.commit]);
  await s.owner.ask('POST', `/v2/projects/${s.other}/media`, await mediaForm([clip]));
  await pushed(s.owner, s.other, null, before);
  expect((await pushed(s.owner, s.other, before.commit, secret)).status).toBe(200);
  const one = await commitOf({ a: '1' });
  await pushed(s.owner, s.film, null, one);
  // Its folder, named by a commit of the guest's own; its media; the commit itself as a parent.
  const theirs = await commitOf({ a: '2', 'assets/a.json': asset }, [one.commit]), named = await pushed(s.guest, s.film, one.commit, theirs);
  expect(named.body.error).toEqual({ code: 'objects_missing', objects: [], media: [sha] });
  const tree = await object('tree', encodeTree([{ mode: '40000', name: 'x', sha: secret.tree }])), who = { name: 'a', email: 'a@example.com', time: 1, tz: '+0000' };
  const commit = await object('commit', encodeCommit({ tree: tree.sha, parents: [one.commit], author: who, committer: who, message: '' }));
  const graft = await pushed(s.guest, s.film, one.commit, { commit: commit.sha, tree: tree.sha, objects: [tree, commit] });
  // Told what they named, and not what is inside it.
  expect(graft.body.error).toEqual({ code: 'objects_missing', objects: [secret.tree], media: [] });
  const whole = await object('commit', encodeCommit({ tree: secret.tree, parents: [one.commit], author: who, committer: who, message: '' }));
  expect((await pushed(s.guest, s.film, one.commit, { commit: whole.sha, tree: secret.tree, objects: [whole] })).body.error).toEqual({ code: 'objects_missing', objects: [secret.tree], media: [] });
  const merge = await commitOf({ a: '3' }, [one.commit, secret.commit]);
  expect((await pushed(s.guest, s.film, one.commit, merge)).body.error).toEqual({ code: 'objects_missing', objects: [secret.commit], media: [] });
  for (const path of ['objects/list', 'objects/fetch']) expect(code(await s.guest.ask('POST', `/v2/projects/${s.film}/${path}`, path === 'objects/list' ? { want: [secret.commit] } : { objects: [secret.tree] }))).toEqual([422, 'objects_missing']);
  expect((await s.guest.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha] })).body.media).toEqual([{ sha256: sha, state: 'unknown' }]);
  // A member who can read both may bring it over, and then it is the project's.
  expect((await pushed(s.member, s.film, one.commit, await commitOf({ a: '2', 'assets/a.json': asset }, [one.commit]))).status).toBe(200);
  expect((await s.guest.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha] })).body.media[0].state).toBe('stored');
}));

test('expired leases and cleanup never touch what was pushed; removed people read nothing', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha = await sha256Hex(clip), one = await commitOf({ 'assets/a.json': JSON.stringify({ kind: 'asset', sha256: sha }), 'comps/a/layers/b.json': '{}' });
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  await pushed(s.owner, s.film, null, one);
  const stray = await commitOf({ stray: 'x' });
  await s.owner.send(s.film, stray.objects);
  const later = async () => {
    for (const [table, column] of [['objects', 'last_seen_at'], ['media_blobs', 'last_seen_at'], ['workspace_objects', 'leased_until'], ['project_objects', 'leased_until'], ['workspace_media', 'leased_until'], ['project_media', 'leased_until'], ['workspace_objects', 'dropped_at'], ['workspace_media', 'removed_at'], ['projects', 'deleted_at']]) await data.db.execute(sql.raw(`update ${table} set ${column} = ${column} - interval '31 days' where ${column} is not null`));
    await runGc(data, s.env);
  };
  await later();
  expect([...(await pull(s.guest, s.film, [one.commit])).keys()].sort()).toEqual(shas(one));
  const [link] = (await s.member.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha] })).body.media;
  expect(await (await s.app.request(link.url, {}, s.env)).text()).toBe('clip');
  expect((await (s.env.OBJECTS as FakeR2).list()).objects.length).toBe(shas(one).length);

  await data.db.delete(projectGuests); await data.db.delete(workspaceMembers).where(sql`user_id = ${s.member.id}`);
  for (const who of [s.guest, s.member]) {
    for (const [method, path, body] of [['GET', 'refs'], ['GET', 'history'], ['POST', 'objects/list', { want: [one.commit] }], ['POST', 'objects/fetch', { objects: [one.tree] }], ['POST', 'downloads', { media: [sha] }], ['POST', 'push', { from: one.commit, to: one.commit }]] as const) expect((await who.ask(method, `/v2/projects/${s.film}/${path}`, body)).status).toBe(404);
  }
  // A project deleted 30 days ago is gone, bytes and all.
  await data.db.update(projects).set({ deletedAt: new Date() });
  await runGc(data, s.env);
  expect((await (s.env.OBJECTS as FakeR2).list()).objects.length).toBe(shas(one).length);
  await later(); await later();
  expect((await (s.env.OBJECTS as FakeR2).list()).objects).toEqual([]);
  expect((await (s.env.MEDIA as FakeR2).list()).objects).toEqual([]);
}));

test('one version read by itself is all it needs, and nothing of the versions around it', () => withData(async (data) => {
  const s = await studio(data), glow = extensionId(1), clips = ['first', 'second'].map(bytesOf), [first, second] = await Promise.all(clips.map((clip) => sha256Hex(clip))) as [string, string];
  const v1 = await lineOf(source('glow', 'one')), v2 = await lineOf(source('glow', 'two'), [v1.commit]);
  const film = (clip: string, version: Made, parents: string[] = []) => commitOf({ 'assets/a.json': JSON.stringify({ kind: 'asset', sha256: clip }), ...lock({ [glow]: { id: 'glow', tree: version.tree } }) }, parents);
  const one = await film(first, v1), two = await film(second, v2, [one.commit]);
  expect((await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm(clips))).status).toBe(200);
  for (const [from, made, line, base] of [[null, one, v1, null], [one.commit, two, v2, v1.commit]] as const)
    expect((await pushed(s.owner, s.film, from, made, { also: line.objects, extensions: [{ id: glow, extensionId: 'glow', from: base, to: line.commit }], withhold: true })).status).toBe(200);
  for (const [made, line, sha256, size] of [[one, v1, first, 5], [two, v2, second, 6]] as const) {
    const version = (await versionOf(data.db, s.film, made.commit))!;
    expect(version.objects.sort()).toEqual(shas(made, line).filter((sha) => sha !== line.commit));
    expect(version.extensions).toMatchObject([{ id: glow, extensionId: 'glow', tree: line.tree }]);
    expect(version.media).toEqual([{ sha256, size, state: 'stored', kind: 'original' }]);
  }
  // Only of the project it is a version of.
  expect(await versionOf(data.db, s.other, one.commit)).toBeNull();
}));

test('a first push of thousands of files fits: its cost grows with requests, not files', () => withQueries(async (data, queries) => {
  const s = await studio(data), files: Files = {};
  for (let i = 0; i < 4000; i++) files[`comps/c${i % 20}/layers/l${i}.json`] = `{"kind":"layer","id":"l${i}"}`;
  const one = await commitOf(files);
  for (let i = 0; i < one.objects.length; i += 500) expect((await s.owner.send(s.film, one.objects.slice(i, i + 500))).body.rejected).toEqual([]);
  queries.length = 0;
  const started = performance.now();
  expect((await s.owner.ask('POST', `/v2/projects/${s.film}/push`, { from: null, to: one.commit })).status).toBe(200);
  expect(queries.length).toBeLessThan(80);
  expect(performance.now() - started).toBeLessThan(20_000);
  expect((await pull(s.guest, s.film, [one.commit])).size).toBe(shas(one).length);
}), 60_000);

test('a guest’s drive clip is known to the project’s guests before and after it is uploaded', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha256 = await sha256Hex(clip);
  const film = await commitOf({ 'assets/a.json': JSON.stringify({ kind: 'asset', id: 'a', sha256 }) });
  expect((await pushed(s.guest, s.film, null, film, { driveMedia: [{ sha256, size: clip.length }] })).status).toBe(200);
  const read = async (who: Who) => (await who.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha256] })).body.media;
  for (const who of [s.owner, s.guest]) expect(await read(who)).toMatchObject([{ state: 'drive', by: { as: 'guest' } }]);
  await s.member.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  expect(await read(s.guest)).toMatchObject([{ state: 'stored' }]);
}));
