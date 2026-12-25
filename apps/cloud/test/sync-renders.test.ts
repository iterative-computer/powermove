/* Asking someone to render: what is asked is locked, checked as a push would be for both people, and answered by a person. */
import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import type { RenderRequest } from '@powermove/registry/wire';
import { user } from '../src/db/auth-schema';
import { rowsOf } from '../src/db/list';
import { runGc } from '../src/gc';
import { withData } from './db';
import { bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, pushed, settings, source, studio, type Files, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const code = (answer: { status: number; body: any }) => [answer.status, answer.body?.error?.code];
const [glow, rig] = [extensionId(1), extensionId(2)];
const line = (id: string, name: string, from: string | null, to: string) => ({ id, extensionId: name, from, to });
const asset = (id: string, sha256: string, length = 1): Files => ({ [`assets/${id}.json`]: JSON.stringify({ kind: 'asset', id, media: { sha256, length }, value: { name: `${id}.mov` } }) });
const running = (id: string, extensionId: string, tree: string) => ({ id, extensionId, tree });
const notices = async (who: Who) => (await who.ask('GET', '/v2/notices')).body.items.filter((one: any) => one.kind.startsWith('render_')).map((one: any) => one.kind);
const digest = (files: string[]) => sha256Hex(bytesOf([...files].sort().join('\n')));

/** The film with Glow in it, which its guest may read, and a clip each of the owner and the guest keeps on a drive. */
async function scene(data: Parameters<typeof studio>[0]) {
  const s = await studio(data), v1 = await lineOf(source('glow', 'one')), at = `/v2/projects/${s.film}/renders`;
  const [mine, theirs] = [await sha256Hex(bytesOf('owner’s clip')), await sha256Hex(bytesOf('guest’s clip'))];
  const locked = lock({ [glow]: { id: 'glow', tree: v1.tree } }), first = await commitOf({ a: '1', ...asset('mine', mine), ...locked });
  await pushed(s.owner, s.film, null, first, { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true, driveMedia: [{ sha256: mine, size: 5 }] });
  await s.owner.signed('widen_guest_reading', { projectId: s.film, guests: [s.guest.id], extensions: [`${glow} ${v1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, { guests: [s.guest.id], extensions: [{ id: glow, tree: v1.tree }] });
  const film = await commitOf({ a: '2', ...asset('mine', mine), ...asset('theirs', theirs), ...locked }, [first.commit]);
  expect((await pushed(s.guest, s.film, first.commit, film, { driveMedia: [{ sha256: theirs, size: 6 }] })).status).toBe(200);
  const ask = (who: Who, to: string, more: object = {}) => who.ask('POST', at, { id: crypto.randomUUID(), commit: film.commit, comp: 'main', to, extensions: [running(glow, 'glow', v1.tree)], settings, ...more });
  const accept = async (who: Who, id: string, drive: string[] = [], signedFor = drive, commit = film.commit) =>
    who.signed('accept_render_request', { projectId: s.film, renderId: id, commit, drive: await digest(signedFor) }, 'POST', `${at}/${id}/accept`, { drive });
  const act = (who: Who, id: string, what: string, body: object = {}) => who.ask('POST', `${at}/${id}/${what}`, body);
  const read = async (who: Who, id: string) => who.ask('GET', `${at}/${id}`);
  const refuses = async (who: Who, to: string, more: object) => { const { status, body } = await ask(who, to, more); return [status, body.error?.code, body.error?.version, ...(body.error?.extensions ?? []).map((one: any) => `${one.id} ${one.why}`)]; };
  return { s, at, v1, first, film, locked, mine, theirs, ask, accept, act, read, refuses };
}

test('a render is asked for, said yes to by its person, and comes back as a file of the project', () => withData(async (data) => {
  const { s, v1, film, mine, theirs, ask, accept, act, read, at } = await scene(data), id = crypto.randomUUID();
  const asked = (await ask(s.guest, s.owner.id, { id })).body as RenderRequest;
  expect(asked).toMatchObject({ id, commit: film.commit, comp: 'main', settings, state: 'asked', from: { id: s.guest.id }, to: { id: s.owner.id }, video: null, drive: [], extensions: [{ id: glow, tree: v1.tree, guests: [], blocked: false }] });
  // The answer got lost: the same request, once.
  expect((await ask(s.guest, s.owner.id, { id })).body).toEqual(asked);
  expect(await notices(s.owner)).toEqual(['render_asked']);
  // What of the owner's own drive will appear, and what they can't know of.
  const { absent } = (await read(s.owner, id)).body;
  expect(absent.map((one: any) => [one.sha256, one.name, one.state, one.yours, one.by.user.id]).sort()).toEqual([[mine, 'mine.mov', 'drive', true, s.owner.id], [theirs, 'theirs.mov', 'drive', false, s.guest.id]].sort());

  // Only a person's yes, only the one who was asked, only for exactly this.
  expect(code(await act(s.owner, id, 'accept', { drive: [mine] }))).toEqual([403, 'person_required']);
  expect(code(await accept(s.owner, id, [mine], []))).toEqual([403, 'person_required']);
  expect(code(await accept(s.member, id))).toEqual([403, 'not_yours']);
  expect(code(await accept(s.owner, id, [await sha256Hex(bytesOf('private'))]))).toEqual([409, 'changed']);
  for (const what of ['decline', 'fail', 'finish']) expect(code(await act(s.guest, id, what, { reason: 'failed', sha256: mine }))).toEqual([403, 'not_yours']);
  expect(code(await act(s.owner, id, 'finish', { sha256: mine }))).toEqual([409, 'changed']);
  expect((await accept(s.owner, id, [mine])).body).toMatchObject({ state: 'accepted', drive: [mine] });
  expect(code(await act(s.owner, id, 'decline'))).toEqual([409, 'changed']);

  const video = bytesOf('the finished video'), sha256 = await sha256Hex(video);
  expect(code(await act(s.owner, id, 'finish', { sha256 }))).toEqual([422, 'objects_missing']);
  // A file that is only said to be somewhere is no video.
  expect(code(await act(s.owner, id, 'finish', { sha256: theirs }))).toEqual([422, 'objects_missing']);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([video]));
  const done = await act(s.owner, id, 'finish', { sha256 });
  expect(done.body).toMatchObject({ state: 'done', video: { sha256, size: video.length, state: 'stored' } });
  expect((await act(s.owner, id, 'finish', { sha256 })).body).toEqual(done.body);
  expect(await notices(s.guest)).toEqual(['render_finished']);
  // Everyone in the project watches it, nobody else, and the workspace counts it for as long as it is there.
  const [file] = (await s.guest.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha256] })).body.media;
  expect(file).toMatchObject({ state: 'stored', kind: 'render', size: video.length });
  expect(await (await s.guest.request('GET', file.url)).text()).toBe('the finished video');
  expect((await s.member.ask('GET', at)).body.items).toMatchObject([{ id, state: 'done' }]);
  expect((await s.stranger.ask('GET', at)).status).toBe(404);
  expect((await s.member.ask('POST', `/v2/projects/${s.other}/downloads`, { media: [sha256] })).body.media[0].state).toBe('unknown');
  await data.db.execute(sql`delete from workspace_media where leased_until is not null`);
  const storage = `/v2/workspaces/${s.workspace}/storage`;
  expect((await s.owner.ask('GET', `${storage}/old`)).body.media).toMatchObject([{ sha256, kind: 'render', projects: [{ id: s.film }] }]);
  expect((await s.owner.ask('POST', `${storage}/remove`, { media: [sha256] })).body.bytes).toBe(video.length);
  expect((await read(s.guest, id)).body.request.video).toMatchObject({ state: 'removed' });
}));

test('a request holds only what the asker could have pushed and the other may read', () => withData(async (data) => {
  const { s, v1, film, locked, ask, refuses } = await scene(data), secret = await lineOf(source('rig', 'private')), v2 = await lineOf(source('glow', 'two'), [v1.commit]);
  // Rig is another project's, Glow two is on its way there.
  await pushed(s.member, s.other, null, await commitOf(lock({ [rig]: { id: 'rig', tree: secret.tree } })), { also: secret.objects, extensions: [line(rig, 'rig', null, secret.commit)] });
  const made = await commitOf(source('glow', 'never pushed'));
  await s.member.send(s.film, made.objects);
  for (const [entry, name] of [[running(rig, 'rig', secret.tree), rig], [running(glow, 'glow', made.tree), glow], [running(glow, 'glow', film.tree), glow], [running(glow, 'rig', v1.tree), glow], [{ id: `store:${crypto.randomUUID()}`, extensionId: 'x', release: crypto.randomUUID() }, null]] as const)
    expect(await refuses(s.member, s.owner.id, { extensions: [entry] })).toEqual([409, 'render_refused', false, `${name ?? entry.id} unknown`]);
  expect(code(await ask(s.member, s.owner.id, { extensions: [running(glow, 'glow', v1.tree), running(glow, 'glow', v1.tree)] }))).toEqual([400, 'bad_request']);
  for (const [who, to, more] of [[s.member, s.stranger.id, {}], [s.member, 'nobody', {}], [s.guest, s.member.id, {}], [s.member, s.owner.id, { commit: 'a'.repeat(40) }], [s.stranger, s.owner.id, {}]] as const) expect((await ask(who, to, more)).status).toBe(404);
  expect((await ask(s.member, s.member.id)).status).toBe(400);
  expect((await ask(s.member, s.owner.id, { settings: { ...settings, destination: '/tmp/x' } })).status).toBe(400);

  // A new version is live here before its project was pushed again: what is on the asker's screen is what is asked for.
  const next = await commitOf({ a: '3', ...locked, ...lock({ [glow]: { id: 'glow', tree: v2.tree }, [rig]: { id: 'rig', tree: secret.tree } }) }, [film.commit]);
  expect((await pushed(s.member, s.film, film.commit, next, { also: v2.objects, extensions: [line(glow, 'glow', v1.commit, v2.commit)], withhold: true })).status).toBe(200);
  expect((await ask(s.member, s.owner.id, { extensions: [running(glow, 'glow', v2.tree), running(rig, 'rig', secret.tree)] })).status).toBe(200);
  // The guest isn't given Rig by being asked, nor the version that needs it, nor told more by asking.
  expect(await refuses(s.member, s.guest.id, { commit: next.commit, extensions: [running(rig, 'rig', secret.tree)] })).toEqual([409, 'render_refused', true, `${rig} not_theirs`]);
  expect(await refuses(s.guest, s.owner.id, { extensions: [running(rig, 'rig', secret.tree)] })).toEqual([409, 'render_refused', false, `${rig} unknown`]);
  expect((await ask(s.guest, s.owner.id, { commit: next.commit })).status).toBe(404);
  await s.owner.ask('PUT', `/v2/workspaces/${s.workspace}/blocked/${glow}/${v1.tree}`);
  expect(await refuses(s.guest, s.owner.id, {})).toEqual([409, 'render_refused', false, `${glow} blocked`]);
}));

test('a guest’s change is asked for as theirs, and stays so after a yes to it', () => withData(async (data) => {
  const { s, v1, film, mine, theirs, ask, accept } = await scene(data), own = await commitOf(source('glow', 'theirs'));
  const held = await commitOf({ a: '3', ...asset('mine', mine), ...asset('theirs', theirs), ...lock({ [glow]: { id: 'glow', tree: own.tree, held: { base: v1.commit } } }) }, [film.commit]);
  expect((await pushed(s.guest, s.film, film.commit, held, { also: own.objects })).status).toBe(200);
  const { body } = await ask(s.guest, s.owner.id, { commit: held.commit, extensions: [running(glow, 'glow', own.tree)] });
  expect(body.extensions).toMatchObject([{ tree: own.tree, guests: [{ as: 'guest', user: { id: s.guest.id } }] }]);
  expect((await s.member.signed('accept_guest_change', { projectId: s.film, id: glow, tree: own.tree, guests: [s.guest.id] }, 'POST', `/v2/projects/${s.film}/accept`, { id: glow, tree: own.tree, guests: [s.guest.id] })).status).toBe(200);
  expect((await accept(s.owner, body.id, [], [], held.commit)).body.extensions).toMatchObject([{ guests: [{ user: { id: s.guest.id } }] }]);
}));

test('a yes is to a request that still stands', () => withData(async (data) => {
  const { s, at, v1, first, film, mine, ask, accept, act, read } = await scene(data), fresh = async (who = s.member, to = s.owner) => (await ask(who, to.id)).body.id as string;
  const state = async (id: string) => (await read(s.owner, id)).body.request.state;
  const [declined, cancelled, late, stopped] = [await fresh(), await fresh(), await fresh(), await fresh()];
  expect((await act(s.owner, declined, 'decline')).body.state).toBe('declined');
  expect((await act(s.member, cancelled, 'cancel')).body.state).toBe('cancelled');
  await data.db.execute(sql`update render_requests set expires_at = now() - interval '1 second' where id = ${late}::uuid`);
  expect(await state(late)).toBe('expired');
  for (const id of [declined, cancelled, late]) expect(code(await accept(s.owner, id))).toEqual([409, 'changed']);
  await accept(s.owner, stopped);
  expect(code(await act(s.owner, stopped, 'fail', { reason: 'files_missing', media: ['a'.repeat(64)] }))).toEqual([400, 'bad_request']);
  expect((await act(s.owner, stopped, 'fail', { reason: 'files_missing', media: [mine] })).body).toMatchObject({ state: 'failed', failure: { reason: 'files_missing', media: [mine] } });
  expect(code(await act(s.owner, stopped, 'finish', { sha256: mine }))).toEqual([409, 'changed']);
  expect((await notices(s.member)).sort()).toEqual(['render_declined', 'render_failed']);

  // A version blocked since, a person gone since.
  const blocked = await fresh();
  await s.owner.ask('PUT', `/v2/workspaces/${s.workspace}/blocked/${glow}/${v1.tree}`);
  expect((await read(s.owner, blocked)).body.request.extensions).toMatchObject([{ blocked: true }]);
  expect(code(await accept(s.owner, blocked))).toEqual([409, 'changed']);
  await s.owner.signed('unblock_extension', { workspaceId: s.workspace, id: glow, tree: v1.tree }, 'DELETE', `/v2/workspaces/${s.workspace}/blocked/${glow}/${v1.tree}`);
  const gone = await fresh(s.guest);
  await s.owner.ask('DELETE', `/v2/projects/${s.film}/guests/${s.guest.id}`);
  expect(await state(gone)).toBe('cancelled');
  expect(code(await accept(s.owner, gone))).toEqual([409, 'changed']);
  expect((await s.guest.ask('GET', at)).status).toBe(404);

  // Footage an open request needs isn't old, though the newest version let go of it.
  const kept = bytesOf('kept'), sha256 = await sha256Hex(kept), using = await commitOf({ a: '3', ...asset('kept', sha256) }, [film.commit]), without = await commitOf({ a: '4' }, [using.commit]);
  await s.member.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([kept]));
  await pushed(s.member, s.film, film.commit, using);
  const needs = (await ask(s.member, s.owner.id, { commit: using.commit })).body.id;
  await pushed(s.member, s.film, using.commit, without);
  const remove = () => s.owner.ask('POST', `/v2/workspaces/${s.workspace}/storage/remove`, { media: [sha256] });
  expect(code(await remove())).toEqual([409, 'in_use']);
  await act(s.member, needs, 'cancel');
  expect((await remove()).status).toBe(200);

  // The history starts again: nothing of the old one is asked for, and its videos go with it.
  const again = await commitOf({ a: '5' }), last = await fresh();
  await s.owner.send(s.film, again.objects);
  expect((await s.owner.signed('start_history_again', { projectId: s.film, from: without.commit, to: again.commit, extensions: [] }, 'POST', `/v2/projects/${s.film}/restart`, { from: without.commit, to: again.commit })).status).toBe(200);
  expect(code(await accept(s.owner, last))).toEqual([404, 'not_found']);
  expect((await ask(s.member, s.owner.id, { commit: first.commit })).status).toBe(404);
}));

test('a guest who renders sends the video as a guest, and sees no more of others’ requests', () => withData(async (data) => {
  const { s, at, film, theirs, ask, accept, act, read } = await scene(data), id = (await ask(s.owner, s.guest.id)).body.id;
  // The member's own request is none of the guest's business until there is something to watch.
  const other = (await ask(s.member, s.owner.id)).body.id;
  expect((await s.guest.ask('GET', at)).body.items.map((one: any) => one.id)).toEqual([id]);
  expect((await read(s.guest, other)).status).toBe(404);
  expect((await accept(s.guest, id, [theirs])).body.state).toBe('accepted');
  const video = bytesOf('rendered by the guest'), sha256 = await sha256Hex(video);
  // Another project's file is no answer, though the workspace has it.
  const secret = bytesOf('another project’s'), hidden = await sha256Hex(secret);
  await s.owner.ask('POST', `/v2/projects/${s.other}/media`, await mediaForm([secret]));
  expect((await act(s.guest, id, 'finish', { sha256: hidden })).body.error).toEqual({ code: 'objects_missing', objects: [], media: [hidden] });
  await s.guest.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([video]));
  expect((await act(s.guest, id, 'finish', { sha256 })).body.state).toBe('done');
  const [held] = rowsOf(await data.db.execute(sql`select by_guest, leased_until from workspace_media where sha256 = ${sha256}`));
  expect(held).toEqual({ by_guest: true, leased_until: null });
  await accept(s.owner, other);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([bytesOf('second')]));
  await act(s.owner, other, 'finish', { sha256: await sha256Hex(bytesOf('second')) });
  // Finished, it is theirs to watch; who asked is a member they were never shown.
  const [seen] = (await s.guest.ask('GET', at)).body.items.filter((one: any) => one.id === other);
  expect(seen).toMatchObject({ state: 'done', commit: film.commit, from: null, to: { id: s.owner.id } });
}));

test('who can be asked: whoever reads the version, when their app was last there, and what is on whose drive', () => withData(async (data) => {
  const { s, at, film, mine, theirs, ask, accept, act, read } = await scene(data);
  const people = async (who: Who) => (await who.ask('GET', `${at}/people`)).body, shown = (answer: any) => answer.people.map((one: any) => [one.user.id, one.as, one.seen]);
  const seen = (who: Who, ago: string) => data.db.execute(sql`update account_seen set at = now() - ${ago}::interval where user_id = ${who.id}`);
  for (const who of [s.owner, s.guest]) await who.ask('GET', '/v2/notices');
  await seen(s.owner, '3 hours');
  const all = await people(s.member);
  expect(all.commit).toBe(film.commit);
  expect(shown(all)).toEqual([[s.guest.id, 'guest', 'now'], [s.owner.id, 'owner', 'day']]);
  expect(all.absent.map((one: any) => [one.sha256, one.by.user.id]).sort()).toEqual([[mine, s.owner.id], [theirs, s.guest.id]].sort());
  await seen(s.owner, '8 days');
  expect(shown(await people(s.member))[1]).toEqual([s.owner.id, 'owner', null]);
  // Asking for one's notices is what says so.
  await s.owner.ask('GET', '/v2/notices');
  expect(shown(await people(s.member))).toContainEqual([s.owner.id, 'owner', 'now']);
  // A guest finds the owner, and no member they were never shown.
  expect(shown(await people(s.guest))).toEqual([[s.owner.id, 'owner', 'now']]);
  expect((await s.stranger.ask('GET', `${at}/people`)).status).toBe(404);
  expect(shown(await (async () => (await s.member.ask('GET', `/v2/projects/${s.other}/renders/people`)).body)())).toEqual([]);
  // Someone who never gave a name is still called something.
  await data.db.update(user).set({ name: '' });
  expect((await people(s.guest)).people[0].user.name).toBe('owner');
  expect((await ask(s.guest, s.owner.id)).body).toMatchObject({ from: { name: 'guest' }, to: { name: 'owner' } });

  // How far it is, for whoever draws it to say and only while they do.
  const id = (await ask(s.member, s.owner.id)).body.id;
  expect(code(await act(s.owner, id, 'progress', { drawn: 10 }))).toEqual([409, 'changed']);
  await accept(s.owner, id);
  expect(code(await act(s.member, id, 'progress', { drawn: 10 }))).toEqual([403, 'not_yours']);
  expect((await act(s.owner, id, 'progress', { drawn: 412 })).status).toBe(204);
  expect((await read(s.member, id)).body.request.drawn).toBe(412);
}));

test('only so many requests of one person’s are open at once', () => withData(async (data) => {
  const { s, ask, act } = await scene(data), ids: string[] = [];
  for (let i = 0; i < 20; i++) ids.push((await ask(s.member, s.owner.id)).body.id);
  expect((await ask(s.member, s.owner.id)).body.error).toEqual({ code: 'limit_reached', reason: 'renders' });
  await act(s.member, ids[0]!, 'cancel');
  expect((await ask(s.member, s.owner.id)).status).toBe(200);
}));

test('a finished request tells a guest of no extension, and no version, they weren’t given', () => withData(async (data) => {
  const { s, at, v1, film, ask, accept, act } = await scene(data), secret = await lineOf(source('rig', 'private')), v2 = await lineOf(source('glow', 'two', ['rig']), [v1.commit]), video = bytesOf('video');
  const next = await commitOf({ a: '3', ...lock({ [glow]: { id: 'glow', tree: v2.tree }, [rig]: { id: 'rig', tree: secret.tree } }) }, [film.commit]);
  expect((await pushed(s.member, s.film, film.commit, next, { also: [...secret.objects, ...v2.objects], extensions: [line(rig, 'rig', null, secret.commit), line(glow, 'glow', v1.commit, v2.commit)], withhold: true })).status).toBe(200);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([video]));
  // One with the version they are on, and one with what still waits for a yes.
  for (const glowing of [v1.tree, v2.tree]) {
    const id = crypto.randomUUID();
    expect((await ask(s.member, s.owner.id, { id, extensions: [running(glow, 'glow', glowing), running(rig, 'rig', secret.tree)] })).status).toBeLessThan(300);
    expect((await accept(s.owner, id)).status).toBe(200);
    expect((await act(s.owner, id, 'finish', { sha256: await sha256Hex(video) })).status).toBe(200);
  }
  const seen = async (who: Who) => (await who.ask('GET', at)).body.items.map((one: RenderRequest) => one.extensions.map((each) => 'tree' in each && each.tree)).sort((a: string[], b: string[]) => a.length - b.length);
  expect(await seen(s.guest)).toEqual([[], [v1.tree]]);
  expect((await seen(s.member)).flat().sort()).toEqual([v1.tree, v2.tree, secret.tree, secret.tree].sort());
  for (const tree of [v2.tree, secret.tree]) expect((await s.guest.request('POST', `/v2/projects/${s.film}/objects/fetch`, { objects: [tree] })).status).not.toBe(200);
}));

test('a video made of a removed branch goes from a guest’s list with it, and comes back with it', () => withData(async (data) => {
  const { s, at, first, film, locked, ask, accept, act, read } = await scene(data), branches = `/v2/projects/${s.film}/branches`, video = bytesOf('video'), sha256 = await sha256Hex(video);
  const cut = await commitOf({ a: 'cut', ...locked }, [film.commit]), [id, main, branch] = [crypto.randomUUID(), crypto.randomUUID(), crypto.randomUUID()];
  await s.owner.ask('POST', branches, { id: branch, name: 'Cut', from: film.commit }); await s.owner.send(s.film, cut.objects);
  expect((await s.owner.ask('POST', `${branches}/${branch}/push`, { from: film.commit, to: cut.commit })).status).toBe(200);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([video]));
  for (const [one, commit] of [[id, cut.commit], [main, first.commit]] as const) {
    expect((await ask(s.member, s.owner.id, { id: one, commit })).status).toBeLessThan(300);
    expect((await accept(s.owner, one, [], [], commit)).status).toBe(200);
    expect((await act(s.owner, one, 'finish', { sha256 })).status).toBe(200);
  }
  const seen = async (who: Who) => (await who.ask('GET', at)).body.items.map((one: RenderRequest) => one.id).sort(), both = [id, main].sort();
  expect(await seen(s.guest)).toEqual(both);
  expect((await s.owner.ask('DELETE', `${branches}/${branch}?commit=${cut.commit}`)).status).toBe(204);
  expect([await seen(s.guest), (await read(s.guest, id)).status]).toEqual([[main], 404]);
  expect([await seen(s.member), (await read(s.member, id)).status]).toEqual([both, 200]);
  expect((await s.owner.ask('POST', `${branches}/${branch}/restore`, {})).status).toBe(200);
  expect(await seen(s.guest)).toEqual(both);
}));

test('a request is one line in Notices, which moves on and says where it is', () => withData(async (data) => {
  const { s, at, mine, ask, accept, act } = await scene(data), fresh = async () => (await ask(s.member, s.owner.id)).body.id as string;
  const lines = async (who: Who) => (await who.ask('GET', '/v2/notices')).body.items.filter((one: any) => one.detail.render), of = async (who: Who, id: string) => (await lines(who)).filter((one: any) => one.detail.render.id === id);
  const id = await fresh(), other = await fresh();
  await accept(s.owner, id);
  const [first] = await of(s.member, id);
  expect(first).toMatchObject({ kind: 'render_accepted', detail: { render: { id, state: 'accepted' } }, readAt: null });
  await s.member.ask('POST', '/v2/notices/read', { ids: [first.id] });
  await act(s.owner, id, 'fail', { reason: 'files_missing', media: [mine] });
  const after = await of(s.member, id);
  expect(after).toMatchObject([{ kind: 'render_failed', detail: { render: { id, state: 'failed' } }, readAt: null }]);
  expect(Date.parse(after[0].createdAt)).toBeGreaterThan(Date.parse(first.createdAt));
  // The one who was asked has theirs still, and it says how it ended. The other request has its own line.
  expect(await of(s.owner, id)).toMatchObject([{ kind: 'render_asked', detail: { render: { id, state: 'failed' } } }]);
  expect(await of(s.owner, other)).toMatchObject([{ kind: 'render_asked', detail: { render: { id: other, state: 'asked' } } }]);
  await data.db.execute(sql`update render_requests set expires_at = now() - interval '1 second' where id = ${other}::uuid`);
  expect(await of(s.owner, other)).toMatchObject([{ detail: { render: { state: 'expired' } } }]);
  await s.member.ask('POST', `${at}/${await fresh()}/cancel`, {});
  expect((await lines(s.owner)).map((one: any) => [one.kind, one.detail.render.state])[0]).toEqual(['render_cancelled', 'cancelled']);
  expect(await lines(s.owner)).toHaveLength(3);
  // Nothing is known of one that is gone.
  await data.db.execute(sql`delete from render_requests`);
  expect((await of(s.owner, id))[0].detail.render).toEqual({ id });
}));

test('a branch whose time is over takes no video people rendered, nor what a render still under way needs', () => withData(async (data) => {
  const { s, v1, film, ask, accept, act, read } = await scene(data), project = `/v2/projects/${s.film}`, cut = crypto.randomUUID(), at = `${project}/branches/${cut}`;
  const reads = async (sha: string) => (await s.owner.request('POST', `${project}/objects/fetch`, { objects: [sha] })).status === 200;
  const over = async () => {
    await data.db.execute(sql`update project_branches set removed_at = removed_at - interval '31 days'`);
    await data.db.execute(sql`update media_blobs set last_seen_at = now() - interval '31 days'`);
    await runGc(data, s.env);
  };
  // A video of Main, brought into another cut as footage.
  const done = (await ask(s.owner, s.member.id)).body.id, video = bytesOf('the video of Main'), sha256 = await sha256Hex(video);
  await accept(s.member, done);
  await s.member.ask('POST', `${project}/media`, await mediaForm([video]));
  await act(s.member, done, 'finish', { sha256 });
  await s.owner.ask('POST', `${project}/branches`, { id: cut, name: 'Cut', from: film.commit });
  // The cut has a version of Glow of its own, which someone asks to have Main rendered with later. First one asks for the cut itself.
  const v2 = await lineOf(source('glow', 'two')), own = await commitOf({ a: '3', ...asset('video', sha256, video.length), ...lock({ [glow]: { id: 'glow', tree: v2.tree, held: { base: v1.commit } } }) }, [film.commit]);
  await s.owner.send(s.film, [...own.objects, ...v2.objects]);
  expect((await s.owner.ask('POST', `${at}/push`, { from: film.commit, to: own.commit })).status).toBe(200);
  expect((await s.owner.ask('DELETE', `${at}?commit=${own.commit}`)).status).toBe(204);
  const ofCut = (await ask(s.owner, s.member.id, { commit: own.commit })).body.id;
  expect((await accept(s.member, ofCut, [], [], own.commit)).body.state).toBe('accepted');
  await over();
  expect([await reads(own.commit), (await read(s.member, ofCut)).body.request.state]).toEqual([true, 'accepted']);
  const withCuts = (await ask(s.owner, s.member.id, { extensions: [running(glow, 'glow', v2.tree)] })).body.id;
  await act(s.owner, ofCut, 'cancel');
  await over();
  expect(await reads(v2.tree)).toBe(true);
  expect((await accept(s.member, withCuts)).body.state).toBe('accepted');
  // Over, all that was only the cut's goes. The video is the project's.
  await act(s.owner, withCuts, 'cancel');
  await over();
  expect([await reads(own.commit), await reads(v2.tree), await reads(film.commit)]).toEqual([false, false, true]);
  expect((await read(s.owner, done)).body.request).toMatchObject({ state: 'done', video: { sha256, state: 'stored' } });
  const [file] = (await s.guest.ask('POST', `${project}/downloads`, { media: [sha256] })).body.media;
  expect(await (await s.guest.request('GET', file.url)).text()).toBe('the video of Main');
}));

test('a guest can ask a member only once they read something that member pushed', () => withData(async (data) => {
  const s = await studio(data), at = `/v2/projects/${s.film}/renders/people`, one = await commitOf({ a: '1' }), two = await commitOf({ a: '2' }, [one.commit]), r1 = await lineOf(source('rig', 'secret')), waits = await commitOf(lock({ [rig]: { id: 'rig', tree: r1.tree } }), [two.commit]);
  const asked = async () => (await s.guest.ask('GET', at)).body.people.map((person: any) => person.user.id).sort();
  await pushed(s.owner, s.film, null, one); await pushed(s.owner, s.film, one.commit, two);
  expect((await pushed(s.member, s.film, two.commit, waits, { also: r1.objects, extensions: [line(rig, 'rig', null, r1.commit)], withhold: true })).status).toBe(200);
  expect(await asked()).toEqual([s.owner.id]);
  expect((await s.owner.signed('widen_guest_reading', { projectId: s.film, guests: [s.guest.id], extensions: [`${rig} ${r1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, { guests: [s.guest.id], extensions: [{ id: rig, tree: r1.tree }] })).status).toBe(200);
  expect(await asked()).toEqual([s.member.id, s.owner.id].sort());
  await data.db.execute(sql`update project_commits set retired_at = now() where by = ${s.member.id}`);
  expect(await asked()).toEqual([s.owner.id]);
}));
