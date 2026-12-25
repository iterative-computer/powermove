/* Ways a decision about a shared project could be made from the wrong record: what was fresh instead of what was there,
   the main version instead of the one guests are on, a yes for something else than what happens. */
import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { encodeLoose, sha256Hex } from '@powermove/registry/git';
import { projectGuests, projectInvites } from '../src/db/schema';
import { usage } from '../src/storage';
import { withData } from './db';
import type { FakeR2 } from './r2';
import { avatarOf, bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, object, pushed, source, studio, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const code = (answer: { status: number; body: any }) => [answer.status, answer.body?.error?.code];
const refs = (who: Who, project: string) => who.ask('GET', `/v2/projects/${project}/refs`).then((r) => r.body);
const reads = async (who: Who, project: string, sha: string) => (await who.request('POST', `/v2/projects/${project}/objects/fetch`, { objects: [sha] })).status === 200;
const download = (who: Who, project: string, sha: string) => who.ask('POST', `/v2/projects/${project}/downloads`, { media: [sha] }).then((r) => r.body.media[0]);
const asset = (sha256: string) => JSON.stringify({ kind: 'asset', id: 'a', sha256 });
const [glow, rig] = [extensionId(1), extensionId(2)];
const line = (id: string, name: string, from: string | null, to: string) => ({ id, extensionId: name, from, to });
const accept = (who: Who, project: string, id: string, tree: string, guests: string[]) =>
  who.signed('accept_guest_change', { projectId: project, id, tree, guests }, 'POST', `/v2/projects/${project}/accept`, { id, tree, guests });

test('a file a guest says is on a drive is never given to them by someone else’s edit', () => withData(async (data) => {
  const s = await studio(data), secret = bytesOf('private footage'), sha = await sha256Hex(secret);
  await s.owner.ask('POST', `/v2/projects/${s.other}/media`, await mediaForm([secret]));
  const start = await commitOf({ a: '1' }), named = await commitOf({ a: '1', 'assets/a.json': asset(sha) }, [start.commit]), edit = await commitOf({ a: '2', 'assets/a.json': asset(sha) }, [named.commit]);
  await pushed(s.owner, s.film, null, start);
  expect((await pushed(s.guest, s.film, start.commit, named, { driveMedia: [{ sha256: sha, size: 1 }] })).status).toBe(200);
  expect((await pushed(s.member, s.film, named.commit, edit)).status).toBe(200);
  for (const who of [s.guest, s.member]) expect(await download(who, s.film, sha)).toMatchObject({ state: 'drive', by: { as: 'guest' } });
  // Nor does a member's own word that it stays on their drive give it away.
  const kept = bytesOf('kept'), keep = await sha256Hex(kept);
  await s.owner.ask('POST', `/v2/projects/${s.other}/media`, await mediaForm([kept]));
  const next = await commitOf({ a: '2', 'assets/a.json': asset(keep) }, [edit.commit]);
  expect((await pushed(s.member, s.film, edit.commit, next, { driveMedia: [{ sha256: keep, size: 4 }] })).status).toBe(200);
  expect(await download(s.guest, s.film, keep)).toMatchObject({ state: 'drive' });
  // Only a member who says so gives it, and needs no new version to do it.
  const give = (who: Who) => who.ask('POST', `/v2/projects/${s.film}/push`, { from: next.commit, to: next.commit, giveMedia: [keep] });
  expect(code(await give(s.guest))).toEqual([403, 'members_only']);
  expect((await give(s.member)).status).toBe(200);
  expect(await download(s.guest, s.film, keep)).toMatchObject({ state: 'stored', size: 4 });
  expect(await download(s.guest, s.film, sha)).toMatchObject({ state: 'drive' });
}));

/** The film with Glow in it, which its guest may read. */
async function shared(s: Studio) {
  const v1 = await lineOf(source('glow', 'one')), film = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) });
  await pushed(s.owner, s.film, null, film, { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true });
  await s.owner.signed('widen_guest_reading', { projectId: s.film, guests: [s.guest.id], extensions: [`${glow} ${v1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, { guests: [s.guest.id], extensions: [{ id: glow, tree: v1.tree }] });
  return { v1, film };
}

test('a guest’s mark stays when all of their change was in the workspace already', () => withData(async (data) => {
  const s = await studio(data), { v1, film } = await shared(s);
  const theirs = await commitOf(source('glow', 'guest')), edited = await commitOf(source('glow', 'guest and member'));
  // The guest's files get there first as plain project files, so nothing is new when they hold them as an extension.
  const files = await commitOf({ a: '1', x: 'x', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) }, [film.commit]);
  await s.guest.send(s.film, theirs.objects);
  await data.db.execute(sql`update workspace_objects set leased_until = null`);
  await data.db.execute(sql`update project_objects set leased_until = null`);
  expect((await pushed(s.guest, s.film, film.commit, files)).status).toBe(200);
  const holding = (tree: string, parent: string) => commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree, held: { base: v1.commit } } }) }, [parent]);
  const held = await holding(theirs.tree, files.commit), more = await holding(edited.tree, held.commit);
  expect((await pushed(s.guest, s.film, files.commit, held)).body.held[0].guests).toMatchObject([{ user: { id: s.guest.id } }]);
  expect((await pushed(s.member, s.film, held.commit, more, { also: edited.objects })).body.held[0]).toMatchObject({ tree: edited.tree, guests: [{ user: { id: s.guest.id } }] });
  // Nor does a line take it, whole or in part, from another project where nothing says it is held.
  const v2 = await lineOf(source('glow', 'guest'), [v1.commit]), part = await lineOf({ ...source('rig', 'x'), 'glow.js': 'guest' });
  const push = async (id: string, name: string, made: typeof v2, from: string | null) => pushed(s.member, s.other, null, await commitOf(lock({ [id]: { id: name, tree: made.tree } })), { also: made.objects, extensions: [line(id, name, from, made.commit)] });
  expect((await push(glow, 'glow', v2, v1.commit)).body.error).toEqual({ code: 'guest_change', extensions: [{ id: glow, tree: theirs.tree }] });
  expect((await push(rig, 'rig', part, null)).body.error).toEqual({ code: 'guest_change', extensions: [{ id: rig, tree: part.tree }] });
}));

test('source guests never had needs a yes also when it is on no line', () => withData(async (data) => {
  const s = await studio(data), secret = await commitOf(source('rig', 'mine')), film = await commitOf({ a: '1', ...lock({ [rig]: { id: 'rig', tree: secret.tree, held: { base: null } } }) });
  const asked = await pushed(s.member, s.film, null, film, { also: secret.objects });
  expect(asked.body.error).toMatchObject({ code: 'needs_yes', exposures: [{ projectId: s.film, extensions: [{ id: rig, extensionId: 'rig', tree: secret.tree }] }] });
  expect((await pushed(s.member, s.film, null, film, { also: secret.objects, withhold: true })).status).toBe(200);
  expect(await reads(s.guest, s.film, secret.tree)).toBe(false);
  expect(await refs(s.guest, s.film)).toMatchObject({ project: null, held: [] });
  const yes = { guests: [s.guest.id], extensions: [{ id: rig, tree: secret.tree }] };
  expect((await s.member.signed('widen_guest_reading', { projectId: s.film, guests: yes.guests, extensions: [`${rig} ${secret.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, yes)).status).toBe(200);
  expect(await reads(s.guest, s.film, secret.tree)).toBe(true);
  expect((await refs(s.guest, s.film)).held).toMatchObject([{ id: rig }]);
}));

test('a held version of an extension guests can’t read is named with the library’s own', () => withData(async (data) => {
  const s = await studio(data), v1 = await lineOf(source('glow', 'one')), old = await commitOf(source('glow', 'held here'));
  const film = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: old.tree, held: { base: v1.commit } } }) });
  const asked = await pushed(s.owner, s.film, null, film, { also: [...v1.objects, ...old.objects], extensions: [line(glow, 'glow', null, v1.commit)], withhold: true });
  expect(asked.status).toBe(200);
  const expose = (trees: string[]) => s.owner.signed('widen_guest_reading', { projectId: s.film, guests: [s.guest.id], extensions: trees.map((tree) => `${glow} ${tree}`) }, 'POST', `/v2/projects/${s.film}/exposure`, { guests: [s.guest.id], extensions: trees.map((tree) => ({ id: glow, tree })) });
  expect((await s.owner.ask('GET', `/v2/projects/${s.film}/exposure`)).body.extensions.map((e: any) => e.tree).sort()).toEqual([v1.tree, old.tree].sort());
  expect(code(await expose([v1.tree]))).toEqual([409, 'changed']);
  expect((await expose([v1.tree, old.tree])).status).toBe(200);
  expect(await reads(s.guest, s.film, old.tree)).toBe(true);
}));

/** A large file with every part sent, ready to finish. */
async function sent(who: Who, project: string, kind: 'media' | 'object', sha: string, bytes: Uint8Array) {
  const base = `/v2/projects/${project}/uploads`, { body } = await who.ask('POST', base, { kind, sha, size: bytes.length });
  await who.request('PUT', `${base}/${body.id}/parts/1`, bytes, { 'content-length': String(bytes.length) });
  return `${base}/${body.id}`;
}

test('an upload cancelled while it is finished leaves no file without its bytes', () => withData(async (data) => {
  const s = await studio(data), bucket = s.env.MEDIA as FakeR2, clip = bytesOf('clip'), sha = await sha256Hex(clip);
  const whole = async () => {
    const { media: [missing] } = (await s.owner.ask('POST', `/v2/projects/${s.film}/missing`, { media: [sha] })).body;
    expect((await bucket.list()).objects.length).toBe(missing ? 0 : 1);
    return !missing;
  };
  // Cancelled between the hash and the file's record.
  const first = await sent(s.member, s.film, 'media', sha, clip), get = bucket.get.bind(bucket);
  bucket.get = async (key: string, options?: R2GetOptions) => { bucket.get = get; const read = await get(key, options); expect((await s.member.ask('DELETE', first)).status).toBe(204); return read; };
  expect(code(await s.member.ask('POST', `${first}/finish`))).toEqual([409, 'try_again']);
  expect(await whole()).toBe(false);
  // Finished while the cancel is at it.
  const second = await sent(s.member, s.film, 'media', sha, clip), remove = bucket.delete.bind(bucket);
  let finish: Promise<unknown> = Promise.resolve();
  bucket.delete = async (keys: string | string[]) => { bucket.delete = remove; finish = s.member.ask('POST', `${second}/finish`); await Bun.sleep(50); await remove(keys); };
  await s.member.ask('DELETE', second); await finish;
  await whole();
}));

test('a large object that no longer fits when it is finished goes on counting', () => withData(async (data) => {
  const s = await studio(data), model = await object('blob', crypto.getRandomValues(new Uint8Array(20_000))), loose = await encodeLoose('blob', model.body), at = await sent(s.owner, s.film, 'object', model.sha, loose);
  await data.db.execute(sql`update subscriptions set status = 'canceled'`);
  expect(code(await s.owner.ask('POST', `${at}/finish`))).toEqual([402, 'plan_required']);
  expect(await usage(data.db, s.workspace)).toEqual({ used: loose.length, held: 0, uploading: loose.length });
  await data.db.execute(sql`update subscriptions set status = 'active'`);
  expect((await s.owner.ask('POST', `${at}/finish`)).body).toEqual({ state: 'stored' });
  const after = await usage(data.db, s.workspace);
  expect(after.uploading).toBe(0);
  expect(after.used).toBeGreaterThan(19_000);
}));

test('footage the version guests are on still uses is not old', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha = await sha256Hex(clip), v1 = await lineOf(source('glow', 'one'));
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  const one = await commitOf({ 'assets/a.json': asset(sha) }), two = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } }), [one.commit]);
  await pushed(s.owner, s.film, null, one);
  expect((await pushed(s.owner, s.film, one.commit, two, { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true })).body.project).toMatchObject({ commit: two.commit });
  expect((await refs(s.guest, s.film)).project).toMatchObject({ commit: one.commit, waiting: true });
  const base = `/v2/workspaces/${s.workspace}/storage`;
  expect((await s.owner.ask('GET', `${base}/old`)).body).toEqual({ media: [] });
  expect((await s.owner.ask('POST', `${base}/remove`, { media: [sha] })).body.error).toEqual({ code: 'in_use', media: [sha] });
}));

test('a yes to starting again names what it replaces', () => withData(async (data) => {
  const s = await studio(data), { v1, film } = await shared(s);
  await data.db.delete(projectGuests);
  const v2 = await lineOf(source('glow', 'two'), [v1.commit]), film2 = await commitOf({ a: '2', ...lock({ [glow]: { id: 'glow', tree: v2.tree } }) }, [film.commit]);
  const root = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) }, [], undefined, 'Again'), fresh = await lineOf(source('glow', 'anew'));
  await s.owner.send(s.film, [...root.objects, ...fresh.objects]);
  const seen = { projectId: s.film, from: film.commit, to: root.commit, extensions: [`${glow} ${v1.commit} ${fresh.commit}`] }, path = `/v2/projects/${s.film}/restart`;
  const asked = (from: string, glowFrom: string) => ({ from, to: root.commit, extensions: [line(glow, 'glow', glowFrom, fresh.commit)] });
  // Someone pushes before the yes gets there. It was for losing the first version, not theirs.
  expect((await pushed(s.member, s.film, film.commit, film2, { also: v2.objects, extensions: [line(glow, 'glow', v1.commit, v2.commit)] })).status).toBe(200);
  expect(code(await s.owner.signed('start_history_again', seen, 'POST', path, asked(film.commit, v1.commit)))).toEqual([409, 'moved']);
  expect(code(await s.owner.signed('start_history_again', seen, 'POST', path, asked(film2.commit, v2.commit)))).toEqual([403, 'person_required']);
  expect((await refs(s.owner, s.film)).project.commit).toBe(film2.commit);
}));

test('a guest’s change that was taken back can’t be accepted any more', () => withData(async (data) => {
  const s = await studio(data), { v1, film } = await shared(s), theirs = await commitOf(source('glow', 'guest')), entry = (tree: string, base?: string) => lock({ [glow]: { id: 'glow', tree, ...(base && { held: { base } }) } });
  const held = await commitOf({ a: '1', ...entry(theirs.tree, v1.commit) }, [film.commit]), back = await commitOf({ a: '1', ...entry(v1.tree) }, [held.commit]), clean = await commitOf({ a: '1', ...entry(v1.tree, v1.commit) }, [back.commit]), again = await commitOf({ a: '1', ...entry(theirs.tree, v1.commit) }, [clean.commit]);
  await pushed(s.guest, s.film, film.commit, held, { also: theirs.objects });
  await pushed(s.guest, s.film, held.commit, back);
  expect(code(await accept(s.member, s.film, glow, theirs.tree, [s.guest.id]))).toEqual([409, 'changed']);
  expect((await pushed(s.member, s.film, back.commit, clean)).body.held).toMatchObject([{ tree: v1.tree, guests: [] }]);
  expect(code(await accept(s.member, s.film, glow, theirs.tree, [s.guest.id]))).toEqual([409, 'changed']);
  await pushed(s.member, s.film, clean.commit, again);
  expect((await accept(s.member, s.film, glow, theirs.tree, [s.guest.id])).body.held).toMatchObject([{ tree: theirs.tree, guests: [] }]);
}));

test('whoever is invited counts as a reader', () => withData(async (data) => {
  const s = await studio(data), v1 = await lineOf(source('glow', 'one')), film = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } }));
  await pushed(s.owner, s.film, null, film, { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true });
  const [invite] = await data.db.insert(projectInvites).values({ projectId: s.film, email: 'late@example.com', invitedBy: s.owner.id, expiresAt: new Date(Date.now() + 60_000) }).returning();
  const expose = (guests: string[]) => s.member.signed('widen_guest_reading', { projectId: s.film, guests, extensions: [`${glow} ${v1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, { guests, extensions: [{ id: glow, tree: v1.tree }] });
  expect((await s.member.ask('GET', `/v2/projects/${s.film}/exposure`)).body.guests).toEqual([{ id: s.guest.id, name: 'Jude', avatar: await avatarOf(data, s.guest.id), invited: false }, { id: `invite:${invite!.id}`, name: 'late@example.com', invited: true }]);
  expect(code(await expose([s.guest.id]))).toEqual([409, 'changed']);
  expect((await expose([s.guest.id, `invite:${invite!.id}`])).status).toBe(200);
  // And who is invited next is invited to read it: the owner's yes says so.
  const ask = (extensions: string[]) => s.owner.signed('invite', { projectId: s.film, to: 'next@example.com', extensions }, 'POST', `/v2/projects/${s.film}/invites`, { to: 'next@example.com', extensions });
  expect((await s.owner.ask('GET', `/v2/projects/${s.film}/exposure`)).body).toMatchObject({ extensions: [], open: [{ id: glow, extensionId: 'glow' }] });
  expect(code(await ask([]))).toEqual([409, 'changed']);
  expect((await ask([glow])).status).toBe(201);
}));

test('guests who wait keep the extensions their version uses', () => withData(async (data) => {
  const s = await studio(data), { v1, film } = await shared(s), r1 = await lineOf(source('rig', 'one')), next = await commitOf(lock({ [rig]: { id: 'rig', tree: r1.tree } }), [film.commit]);
  expect((await pushed(s.owner, s.film, film.commit, next, { also: r1.objects, extensions: [line(rig, 'rig', null, r1.commit)], withhold: true })).body.extensions).toMatchObject([{ id: rig }]);
  expect(await refs(s.guest, s.film)).toMatchObject({ project: { commit: film.commit, waiting: true }, extensions: [{ id: glow, commit: v1.commit }] });
}));

test('a file a guest had in common with others marks nothing once their change is undone', () => withData(async (data) => {
  const s = await studio(data), { v1, film } = await shared(s), LICENSE = 'a common licence', locked = lock({ [glow]: { id: 'glow', tree: v1.tree } });
  const old = await lineOf({ ...source('fire', '1'), LICENSE }), [fire, third] = [extensionId(3), extensionId(4)];
  const lines = await commitOf(lock({ [fire]: { id: 'fire', tree: old.tree } }));
  expect((await pushed(s.member, s.other, null, lines, { also: old.objects, extensions: [line(fire, 'fire', null, old.commit)] })).status).toBe(200);
  const theirs = await commitOf({ ...source('glow', 'one'), LICENSE, 'more.js': 'theirs' }), held = await commitOf({ a: '2', ...lock({ [glow]: { id: 'glow', tree: theirs.tree, held: { base: v1.commit } } }) }, [film.commit]);
  expect((await pushed(s.guest, s.film, film.commit, held, { also: theirs.objects.filter(({ sha }) => sha !== theirs.commit) })).status).toBe(200);
  // While it stands, what came with it is theirs in any extension that didn't have it before.
  const more = await lineOf({ ...source('fire', '2'), LICENSE }, [old.commit]), taken = await lineOf({ ...source('rig', '1'), 'more.js': 'theirs' }), rigged = await commitOf(lock({ [fire]: { id: 'fire', tree: more.tree }, [rig]: { id: 'rig', tree: taken.tree } }), [lines.commit]);
  expect((await pushed(s.member, s.other, lines.commit, rigged, { also: [...more.objects, ...taken.objects], extensions: [line(fire, 'fire', old.commit, more.commit), line(rig, 'rig', null, taken.commit)] })).body.error).toEqual({ code: 'guest_change', extensions: [{ id: rig, tree: taken.tree }] });
  // Undone, a member's own extension with the same licence goes in.
  const undone = await commitOf({ a: '3', ...locked }, [held.commit]);
  expect((await pushed(s.member, s.film, held.commit, undone)).status).toBe(200);
  const mine = await lineOf({ ...source('mine', '1'), LICENSE }), next = await commitOf(lock({ [third]: { id: 'mine', tree: mine.tree } }), [lines.commit]);
  expect((await pushed(s.member, s.other, lines.commit, next, { also: mine.objects, extensions: [line(third, 'mine', null, mine.commit)] })).status).toBe(200);
  // In the extension it was brought to it stays a guest's.
  const again = await lineOf({ ...source('glow', 'two'), 'more.js': 'theirs' }, [v1.commit]);
  expect(code(await pushed(s.member, s.film, undone.commit, await commitOf({ a: '4', ...lock({ [glow]: { id: 'glow', tree: again.tree } }) }, [undone.commit]), { also: again.objects, extensions: [line(glow, 'glow', v1.commit, again.commit)] }))).toEqual([409, 'guest_change']);
}));
