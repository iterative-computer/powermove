import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import { rowsOf } from '../src/db/list';
import { projectGuests, projects, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { sweepStorage } from '../src/sweep';
import { runGc } from '../src/gc';
import type { Data } from '../src/db/client';
import { withData } from './db';
import { avatarOf, bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, pushed, source, studio, type Files, type Made, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const refs = (who: Who, project: string) => who.ask('GET', `/v2/projects/${project}/refs`).then((r) => r.body);
const code = (answer: { status: number; body: any }) => [answer.status, answer.body?.error?.code];
const reads = async (who: Who, project: string, sha: string) => (await who.request('POST', `/v2/projects/${project}/objects/fetch`, { objects: [sha] })).status === 200;
const [glow, rig, fire] = [extensionId(1), extensionId(2), extensionId(3)];
const line = (id: string, extensionId: string, from: string | null, to: string) => ({ id, extensionId, from, to });
const expose = (who: Who, project: string, guests: string[], extensions: { id: string; tree: string }[]) =>
  who.signed('widen_guest_reading', { projectId: project, guests, extensions: extensions.map(({ id, tree }) => `${id} ${tree}`) }, 'POST', `/v2/projects/${project}/exposure`, { guests, extensions });
const accept = (who: Who, project: string, id: string, tree: string, guests: string[]) =>
  who.signed('accept_guest_change', { projectId: project, id, tree, guests }, 'POST', `/v2/projects/${project}/accept`, { id, tree, guests });

/** The film with Glow in it, which its guest may read. */
async function shared(data: Data) {
  const s = await studio(data), v1 = await lineOf(source('glow', 'one')), film = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) });
  const sent = await pushed(s.owner, s.film, null, film, { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true });
  if (sent.status !== 200) throw new Error(JSON.stringify(sent.body));
  const open = await expose(s.owner, s.film, [s.guest.id], [{ id: glow, tree: v1.tree }]);
  if (open.status !== 200) throw new Error(JSON.stringify(open.body));
  return { ...s, v1, film1: film };
}
/** The film's next version, with Glow held at `tree`. */
const holding = (tree: string, base: string | null, parent: Made, more: Files = {}) => commitOf({ a: '1', ...more, ...lock({ [glow]: { id: 'glow', tree, held: { base } } }) }, [parent.commit]);

test('a guest reads an extension only once a person said yes to it, and then as it changes', () => withData(async (data) => {
  const s = await studio(data), v1 = await lineOf(source('glow', 'one')), film = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) });
  const moves = { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)] };
  const asked = await pushed(s.member, s.film, null, film, moves);
  expect(asked).toEqual({ status: 409, body: { error: { code: 'needs_yes', exposures: [{ projectId: s.film, name: 'film', guests: [{ id: s.guest.id, name: 'Jude', avatar: await avatarOf(data, s.guest.id), invited: false }], extensions: [{ id: glow, extensionId: 'glow', tree: v1.tree }], open: [] }] } } });
  expect((await pushed(s.member, s.film, null, film, { ...moves, withhold: true })).body.project).toMatchObject({ commit: film.commit, waiting: false });
  // Until then the guest has nothing new, can't get at it, and can't push past it.
  expect(await refs(s.guest, s.film)).toMatchObject({ project: null, extensions: [] });
  for (const sha of [film.commit, v1.commit, v1.tree]) expect(await reads(s.guest, s.film, sha)).toBe(false);
  expect(code(await pushed(s.guest, s.film, null, await commitOf({ a: '2' })))).toEqual([409, 'waiting']);
  // The sign-in alone is no yes, nor is a guest's, nor one for other guests or another version.
  const yes = { guests: [s.guest.id], extensions: [{ id: glow, tree: v1.tree }] }, path = `/v2/projects/${s.film}/exposure`;
  expect((await s.member.ask('GET', path)).body).toMatchObject({ extensions: yes.extensions });
  expect(await s.member.ask('POST', path, yes)).toMatchObject({ status: 403, body: { error: { code: 'person_required', reason: 'missing' } } });
  expect(code(await s.guest.ask('GET', path))).toEqual([403, 'members_only']);
  expect(code(await expose(s.guest, s.film, yes.guests, yes.extensions))).toEqual([403, 'members_only']);
  expect(code(await expose(s.member, s.film, [s.guest.id, 'someone'], yes.extensions))).toEqual([409, 'changed']);
  expect(code(await expose(s.member, s.film, yes.guests, [{ id: glow, tree: film.tree }]))).toEqual([409, 'changed']);
  expect((await expose(s.member, s.film, yes.guests, yes.extensions)).status).toBe(200);
  expect(await refs(s.guest, s.film)).toMatchObject({ project: { commit: film.commit, waiting: false }, extensions: [{ id: glow, commit: v1.commit, tree: v1.tree, waiting: false }] });
  for (const sha of [film.commit, v1.commit, v1.tree]) expect(await reads(s.guest, s.film, sha)).toBe(true);

  // Later versions come by themselves, from another project too, and say nothing of who works there.
  const v2 = await lineOf(source('glow', 'two'), [v1.commit]), other = await commitOf(lock({ [glow]: { id: 'glow', tree: v2.tree } }));
  expect((await pushed(s.owner, s.other, null, other, { also: v2.objects, extensions: [line(glow, 'glow', v1.commit, v2.commit)] })).status).toBe(200);
  expect((await refs(s.guest, s.film)).extensions[0]).toMatchObject({ commit: v2.commit, by: { user: null, as: 'owner', at: null } });
  expect((await refs(s.member, s.film)).extensions[0].by).toMatchObject({ user: { id: s.owner.id }, at: expect.any(String) });
  expect((await s.guest.ask('GET', `/v2/projects/${s.film}/extensions/${glow}/history`)).body.commits.map((c: any) => [c.commit, c.by.user?.id ?? null])).toEqual([[v2.commit, null], [v1.commit, s.member.id]]);

  // Glow starts to need Rig, which no guest was given: they stay on what they have, the members move on.
  const r1 = await lineOf(source('rig', 'one')), v3 = await lineOf(source('glow', 'three', ['rig']), [v2.commit]);
  const next = await commitOf(lock({ [glow]: { id: 'glow', tree: v3.tree }, [rig]: { id: 'rig', tree: r1.tree } }), [other.commit]);
  const both = { also: [...r1.objects, ...v3.objects], extensions: [line(glow, 'glow', v2.commit, v3.commit), line(rig, 'rig', null, r1.commit)] };
  expect((await pushed(s.owner, s.other, other.commit, next, both)).body.error).toMatchObject({ code: 'needs_yes', exposures: [{ projectId: s.film, extensions: [{ id: rig, tree: r1.tree }] }] });
  expect((await pushed(s.owner, s.other, other.commit, next, { ...both, withhold: true })).status).toBe(200);
  expect((await refs(s.guest, s.film)).extensions).toMatchObject([{ id: glow, commit: v2.commit, waiting: true }]);
  expect((await refs(s.member, s.film)).extensions.map((e: any) => e.commit).sort()).toEqual([v3.commit, r1.commit].sort());
  for (const sha of [v3.commit, v3.tree, r1.tree]) expect(await reads(s.guest, s.film, sha)).toBe(false);
  // The project itself still goes on for them, and theirs is no way to learn what the library has.
  const mine = await pushed(s.guest, s.film, film.commit, await commitOf({ a: '2', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) }, [film.commit]));
  expect(mine).toMatchObject({ status: 200, body: { project: { waiting: false } } });
  await expose(s.owner, s.film, [s.guest.id], [{ id: rig, tree: r1.tree }]);
  expect((await refs(s.guest, s.film)).extensions.map((e: any) => [e.commit, e.waiting]).sort()).toEqual([[v3.commit, false], [r1.commit, false]].sort());
}));

test('a guest’s change is held in the project, and stays theirs whoever pushes it on, until a person accepts it', () => withData(async (data) => {
  const s = await shared(data), theirs = await commitOf(source('glow', 'guest')), v2 = await lineOf(source('glow', 'guest'), [s.v1.commit]);
  // It moves no line, and is not taken for the library's.
  const unheld = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: theirs.tree } }) }, [s.film1.commit]);
  expect((await pushed(s.guest, s.film, s.film1.commit, unheld, { also: theirs.objects })).body.error).toEqual({ code: 'guest_extension', extensions: [glow] });
  expect((await pushed(s.guest, s.film, s.film1.commit, unheld, { also: v2.objects, extensions: [line(glow, 'glow', s.v1.commit, v2.commit)] })).body.error).toEqual({ code: 'guest_extension', extensions: [glow] });
  const held = await holding(theirs.tree, s.v1.commit, s.film1);
  expect((await pushed(s.guest, s.film, s.film1.commit, held, { also: theirs.objects })).body.held).toMatchObject([{ id: glow, extensionId: 'glow', tree: theirs.tree, base: s.v1.commit, by: { as: 'guest' }, guests: [{ user: { id: s.guest.id } }] }]);
  expect((await refs(s.member, s.film)).extensions[0]).toMatchObject({ commit: s.v1.commit });

  // A member who works on in it, or puts it in the library, or in another extension, only passes it on.
  const edited = await commitOf(source('glow', 'guest and member')), more = await holding(edited.tree, s.v1.commit, held);
  expect((await pushed(s.member, s.film, held.commit, more, { also: edited.objects })).body.held[0]).toMatchObject({ tree: edited.tree, by: { user: { id: s.member.id }, as: 'member' }, guests: [{ user: { id: s.guest.id }, as: 'guest' }] });
  const added = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: edited.tree } }) }, [more.commit]), v2b = await lineOf(source('glow', 'guest and member'), [s.v1.commit]);
  expect((await pushed(s.member, s.film, more.commit, added, { also: v2b.objects, extensions: [line(glow, 'glow', s.v1.commit, v2b.commit)] })).body.error).toEqual({ code: 'guest_change', extensions: [{ id: glow, tree: edited.tree }] });
  const copied = await lineOf({ ...source('fire', 'x'), 'glow.js': 'guest' }), fires = await commitOf(lock({ [fire]: { id: 'fire', tree: copied.tree } }));
  expect((await pushed(s.owner, s.other, null, fires, { also: copied.objects, extensions: [line(fire, 'fire', null, copied.commit)] })).body.error).toEqual({ code: 'guest_change', extensions: [{ id: fire, tree: copied.tree }] });
  // Undone and restored, it is still a guest's.
  const undone = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: s.v1.tree } }) }, [more.commit]);
  expect((await pushed(s.member, s.film, more.commit, undone)).body.held).toEqual([]);
  const restored = await holding(theirs.tree, s.v1.commit, undone);
  expect((await pushed(s.owner, s.film, undone.commit, restored)).body.held[0].guests).toMatchObject([{ user: { id: s.guest.id } }]);

  // A yes is a member's own, for the version and the people they saw.
  const path = `/v2/projects/${s.film}/accept`, who = [s.guest.id];
  expect(await s.member.ask('POST', path, { id: glow, tree: theirs.tree, guests: who })).toMatchObject({ status: 403, body: { error: { code: 'person_required', reason: 'missing' } } });
  expect(code(await accept(s.guest, s.film, glow, theirs.tree, who))).toEqual([403, 'members_only']);
  expect(code(await accept(s.member, s.film, glow, edited.tree, who))).toEqual([409, 'changed']);
  expect(code(await accept(s.member, s.film, glow, theirs.tree, []))).toEqual([409, 'changed']);
  expect((await accept(s.member, s.film, glow, theirs.tree, who)).body.held[0]).toMatchObject({ tree: theirs.tree, guests: [] });
  expect((await s.guest.ask('GET', '/v2/notices')).body.items.map((n: any) => n.kind)).toContain('guest_change_accepted');
  const library = await commitOf({ a: '1', ...lock({ [glow]: { id: 'glow', tree: theirs.tree } }) }, [restored.commit]);
  expect((await pushed(s.member, s.film, restored.commit, library, { also: v2.objects, extensions: [line(glow, 'glow', s.v1.commit, v2.commit)] })).body).toMatchObject({ held: [], extensions: [{ commit: v2.commit }] });
  // What was accepted is that version: the member's later edit of it was not.
  const later = await holding(edited.tree, s.v1.commit, library);
  expect((await pushed(s.member, s.film, library.commit, later)).body.held[0].guests).toHaveLength(1);
}));

test('a guest can’t name their way into the library', () => withData(async (data) => {
  const s = await shared(data), secret = await lineOf(source('secret', 'one')), fires = await commitOf(lock({ [fire]: { id: 'secret', tree: secret.tree } }));
  await pushed(s.owner, s.other, null, fires, { also: secret.objects, extensions: [line(fire, 'secret', null, secret.commit)] });
  const push = async (entries: Parameters<typeof lock>[0], also: Made['objects'] = []) => pushed(s.guest, s.film, s.film1.commit, await commitOf({ a: '2', ...lock(entries) }, [s.film1.commit]), { also });
  const kept = { id: 'glow', tree: s.v1.tree };
  // By its version, by its id with a version they may read, by its history.
  expect((await push({ [glow]: kept, [fire]: { id: 'secret', tree: secret.tree } })).body.error).toEqual({ code: 'objects_missing', objects: [secret.tree], media: [] });
  expect((await push({ [glow]: kept, [fire]: { id: 'secret', tree: s.v1.tree } })).body.error).toEqual({ code: 'guest_extension', extensions: [fire] });
  expect((await push({ [glow]: { ...kept, held: { base: secret.commit } } })).body.error).toEqual({ code: 'bad_extension', extensions: [glow] });
  const own = await commitOf(source('mine', 'x', ['secret']));
  // One of their own may say it needs it. That is not a question anyone answers.
  expect((await push({ [glow]: kept, [rig]: { id: 'mine', tree: own.tree, held: { base: null } } }, own.objects)).body).toMatchObject({ extensions: [{ id: glow }], held: [{ id: rig, guests: [{ as: 'guest' }] }] });
  expect((await refs(s.member, s.film)).extensions.map((e: any) => e.id)).toEqual([glow]);
  expect(await reads(s.guest, s.film, secret.tree)).toBe(false);
}));

test('only an owner starts the history again; the old one can’t be read or come back, and is gone after 30 days', () => withData(async (data) => {
  const s = await shared(data), film2 = await commitOf({ a: '2', old: 'secret', ...lock({ [glow]: { id: 'glow', tree: s.v1.tree } }) }, [s.film1.commit]);
  await pushed(s.owner, s.film, s.film1.commit, film2);
  const root = await commitOf({ a: '3', ...lock({ [glow]: { id: 'glow', tree: s.v1.tree } }) }), glow2 = await lineOf({ ...source('glow', 'one') }, []), fresh = await lineOf(source('glow', 'anew'));
  await s.owner.send(s.film, [...root.objects, ...glow2.objects, ...fresh.objects]);
  const asked = { from: film2.commit, to: root.commit, extensions: [line(glow, 'glow', s.v1.commit, fresh.commit)] }, path = `/v2/projects/${s.film}/restart`;
  const again = (who: Who) => who.signed('start_history_again', { projectId: s.film, from: film2.commit, to: root.commit, extensions: [`${glow} ${s.v1.commit} ${fresh.commit}`] }, 'POST', path, asked);
  expect(code(await s.owner.ask('POST', path, asked))).toEqual([403, 'person_required']);
  expect(code(await again(s.member))).toEqual([403, 'owners_only']);
  expect(code(await s.owner.ask('POST', `/v2/projects/${s.film}/push`, { from: film2.commit, to: root.commit }))).toEqual([409, 'not_forward']);
  expect((await again(s.owner)).body).toMatchObject({ project: { commit: root.commit }, extensions: [{ commit: fresh.commit }] });
  expect((await again(s.owner)).status).toBe(200);
  expect((await s.owner.ask('GET', `/v2/projects/${s.film}/history`)).body.commits.map((c: any) => c.commit)).toEqual([root.commit]);
  for (const who of [s.owner, s.guest]) {
    for (const sha of [s.film1.commit, film2.commit, film2.tree, s.v1.commit]) expect(await reads(who, s.film, sha)).toBe(false);
    for (const sha of [root.commit, fresh.commit, s.v1.tree]) expect(await reads(who, s.film, sha)).toBe(true);
  }
  // A Mac that hasn't heard takes the new one first, whichever way it asks.
  const stale = await commitOf({ a: '4' }, [film2.commit]), merge = await commitOf({ a: '5' }, [root.commit, film2.commit]);
  expect((await pushed(s.member, s.film, film2.commit, stale)).body.error).toMatchObject({ code: 'not_forward', reason: 'restarted' });
  expect((await pushed(s.member, s.film, root.commit, merge)).body.error).toMatchObject({ code: 'not_forward', reason: 'restarted', commits: [film2.commit] });
  const held = () => data.db.execute(sql`select count(*)::int as n from objects where sha = ${film2.tree}`).then((r) => (r as unknown as { rows: { n: number }[] }).rows[0]!.n);
  const days = async (n: number) => { for (const [table, column] of [['workspace_objects', 'dropped_at'], ['objects', 'last_seen_at']]) await data.db.execute(sql.raw(`update ${table} set ${column} = ${column} - interval '${n} days'`)); await runGc(data, s.env); };
  await days(29);
  expect(await held()).toBe(1);
  await days(2);
  expect(await held()).toBe(0);
  expect(await reads(s.guest, s.film, root.tree)).toBe(true);
}));

test('a project that moves to another workspace takes its history and footage along', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('a clip'), sha = await sha256Hex(clip);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  const one = await commitOf({ 'assets/a.json': JSON.stringify({ kind: 'asset', id: 'a', sha256: sha }) });
  await pushed(s.owner, s.film, null, one);
  const [to] = await data.db.insert(workspaces).values({ name: 'Next' }).returning();
  await data.db.insert(workspaceMembers).values([{ workspaceId: to!.id, userId: s.owner.id, role: 'owner' }, { workspaceId: to!.id, userId: s.stranger.id, role: 'member' }]);
  await data.db.insert(subscriptions).values({ id: 'sub2', userId: s.owner.id, workspaceId: to!.id, stripeCustomerId: 'cus2', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: new Date(Date.now() - 86_400_000), currentPeriodEnd: new Date(Date.now() + 86_400_000 * 90), stripeUpdatedAt: new Date() });
  const used = async (workspace: string) => (await s.owner.ask('GET', `/v2/workspaces/${workspace}/storage`)).body.used, had = await used(s.workspace);
  expect(had).toBeGreaterThan(clip.length);
  expect((await s.owner.ask('POST', `/v2/projects/${s.film}/move`, { workspaceId: to!.id })).status).toBe(200);
  expect(await used(to!.id)).toBe(had);
  // What nothing in the old one uses goes from there, and from nowhere else.
  for (let n = 0; n < 2; n++) {
    for (const [table, column] of [['workspace_objects', 'dropped_at'], ['workspace_media', 'removed_at'], ['objects', 'last_seen_at'], ['media_blobs', 'last_seen_at']]) await data.db.execute(sql.raw(`update ${table} set ${column} = ${column} - interval '31 days' where ${column} is not null`));
    await runGc(data, s.env);
  }
  expect(await used(s.workspace)).toBe(0);
  for (const who of [s.owner, s.stranger, s.guest]) {
    expect((await who.ask('GET', `/v2/projects/${s.film}/refs`)).body.workspaceId).toBe(to!.id);
    expect(await reads(who, s.film, one.tree)).toBe(true);
    expect((await who.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha] })).body.media[0].state).toBe('stored');
  }
  expect((await s.member.ask('GET', `/v2/projects/${s.film}/refs`)).status).toBe(404);
  // And it is worked on there.
  const two = await commitOf({ 'project.json': '{"a":2}' }, [one.commit]);
  expect((await pushed(s.stranger, s.film, one.commit, two)).status).toBe(200);
}));

test('footage only old versions use can be taken out, and put back for 30 days', () => withData(async (data) => {
  const s = await studio(data), [old, now] = [bytesOf('old clip'), bytesOf('new clip')], [a, b] = [await sha256Hex(old), await sha256Hex(now)];
  const asset = (sha256: string) => JSON.stringify({ kind: 'asset', id: 'a', sha256 });
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([old, now]));
  const one = await commitOf({ 'assets/a.json': asset(a) }), two = await commitOf({ 'assets/a.json': asset(b) }, [one.commit]);
  await pushed(s.owner, s.film, null, one);
  await pushed(s.owner, s.film, one.commit, two);
  const base = `/v2/workspaces/${s.workspace}/storage`, state = async (sha: string) => (await s.guest.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha] })).body.media[0].state;
  expect((await s.owner.ask('GET', `${base}/old`)).body).toEqual({ media: [{ sha256: a, size: 8, kind: 'original', projects: [{ id: s.film, name: 'film' }] }] });
  expect(code(await s.member.ask('GET', `${base}/old`))).toEqual([403, 'owners_only']);
  expect((await s.owner.ask('POST', `${base}/remove`, { media: [a, b] })).body.error).toEqual({ code: 'in_use', media: [b] });
  const before = (await s.member.ask('GET', base)).body;
  expect(before.limit).toBeGreaterThan(before.used);
  expect((await s.owner.ask('POST', `${base}/remove`, { media: [a] })).body).toMatchObject({ removed: [a], bytes: 8 });
  expect(await state(a)).toBe('removed');
  // It counts until it is really gone.
  expect((await s.member.ask('GET', base)).body).toEqual({ ...before, held: 8 });
  expect((await s.owner.ask('POST', `${base}/restore`, { media: [a] })).body).toEqual({ restored: [a] });
  expect(await state(a)).toBe('stored');
  await s.owner.ask('POST', `${base}/remove`, { media: [a] });
  await data.db.execute(sql`update workspace_media set removed_at = removed_at - interval '31 days'`);
  await runGc(data, s.env);
  expect((await s.owner.ask('POST', `${base}/restore`, { media: [a] })).body).toEqual({ restored: [] });
  expect([await state(a), await state(b)]).toEqual(['removed', 'stored']);
  expect((await s.member.ask('GET', base)).body).toEqual({ ...before, used: before.used - 8 });
}));

test('a blocked version is blocked whatever it is called, and only a person lifts it', () => withData(async (data) => {
  const s = await shared(data), path = (id: string) => `/v2/workspaces/${s.workspace}/blocked/${id}/${s.v1.tree}`;
  expect(code(await s.member.ask('PUT', path(glow)))).toEqual([403, 'owners_only']);
  expect((await s.owner.ask('PUT', path(glow))).status).toBe(204);
  for (const who of [s.owner, s.guest]) expect((await refs(who, s.film)).blocked).toEqual([{ id: glow, tree: s.v1.tree, derived: false }]);
  // On no line again: not on its own, by going back, nor under another id.
  const v2 = await lineOf(source('glow', 'two'), [s.v1.commit]), back = await lineOf(source('glow', 'one'), [v2.commit]);
  const push = async (id: string, from: string | null, made: Made, objects: Made['objects']) => pushed(s.owner, s.other, null, await commitOf(lock({ [id]: { id: 'glow', tree: made.tree } })), { also: objects, extensions: [line(id, 'glow', from, made.commit)] });
  expect((await push(glow, s.v1.commit, back, [...v2.objects, ...back.objects])).body.error).toEqual({ code: 'bad_extension', extensions: [glow] });
  expect(code(await push(rig, null, s.v1, []))).toEqual([409, 'extension_exists']);
  // A folder that doesn't say which extension it is could come as any.
  const plain = await lineOf({ 'index.js': 'plain' }), named = await commitOf(lock({ [rig]: { id: 'rig', tree: plain.tree } }));
  const asRig = () => pushed(s.owner, s.other, null, named, { also: plain.objects, extensions: [line(rig, 'rig', null, plain.commit)] });
  expect((await s.owner.ask('PUT', `/v2/workspaces/${s.workspace}/blocked/${glow}/${plain.tree}`)).status).toBe(204);
  expect((await asRig()).body.error).toEqual({ code: 'bad_extension', extensions: [rig] });
  expect((await s.owner.signed('unblock_extension', { workspaceId: s.workspace, id: rig, tree: plain.tree }, 'DELETE', `/v2/workspaces/${s.workspace}/blocked/${rig}/${plain.tree}`)).status).toBe(204);
  // Nor does what is made from it, until it is let go.
  expect((await push(glow, s.v1.commit, v2, v2.objects)).body.error).toEqual({ code: 'bad_extension', extensions: [glow] });
  expect(code(await s.owner.ask('DELETE', path(glow)))).toEqual([403, 'person_required']);
  expect((await s.owner.signed('unblock_extension', { workspaceId: s.workspace, id: glow, tree: s.v1.tree }, 'DELETE', path(glow))).status).toBe(204);
  expect((await refs(s.owner, s.film)).blocked).toEqual([]);
  expect((await push(glow, s.v1.commit, v2, v2.objects)).status).toBe(200);
}));

test('a guest who left takes their reading with them, and their change stays marked', () => withData(async (data) => {
  const s = await shared(data), theirs = await commitOf(source('glow', 'guest')), held = await holding(theirs.tree, s.v1.commit, s.film1);
  await pushed(s.guest, s.film, s.film1.commit, held, { also: theirs.objects });
  await data.db.delete(projectGuests);
  await data.db.execute(sql`delete from "user" where id = ${s.guest.id}`);
  expect((await refs(s.member, s.film)).held).toMatchObject([{ tree: theirs.tree, guests: [{ user: null, as: 'guest' }] }]);
  expect((await refs(s.member, s.film)).project).toMatchObject({ by: { user: null, as: 'guest' } });
}));

test('a version names every guest whose change is in it, and a yes to it names them all', () => withData(async (data) => {
  const s = await shared(data), second = s.stranger;
  await data.db.insert(projectGuests).values({ projectId: s.film, userId: second.id });
  const files = source('glow', 'one'), a = await commitOf({ ...files, 'a.js': 'theirs' }), b = await commitOf({ ...files, 'a.js': 'theirs, edited', 'b.js': 'more' }), c = await commitOf({ ...files, 'a.js': 'theirs, edited', 'b.js': 'more', 'c.js': 'a member’s' });
  const first = await holding(a.tree, s.v1.commit, s.film1), then = await holding(b.tree, s.v1.commit, first), last = await holding(c.tree, s.v1.commit, then);
  const names = (answer: { body: any }) => answer.body.held.flatMap((one: any) => one.guests.map(({ user }: any) => user?.id ?? null)).sort(), both = [s.guest.id, second.id].sort();
  expect(names(await pushed(s.guest, s.film, s.film1.commit, first, { also: a.objects }))).toEqual([s.guest.id]);
  // The other guest works on in it, and then a member: nobody's part is lost.
  expect(names(await pushed(second, s.film, first.commit, then, { also: b.objects }))).toEqual(both);
  expect(names(await pushed(s.member, s.film, then.commit, last, { also: c.objects }))).toEqual(both);
  for (const who of [s.guest, second, s.owner]) expect(names({ body: await refs(who, s.film) })).toEqual(both);
  // By its files alone it is the same in another project. What only one of them brought is only theirs.
  const elsewhere = async (made: Made, from: Made | null) => {
    const next = await commitOf(lock({ [glow]: { id: 'glow', tree: made.tree, held: { base: s.v1.commit } } }), from ? [from.commit] : []);
    return { next, names: names(await pushed(s.member, s.other, from?.commit ?? null, next, { also: made.objects })) };
  };
  const one = await elsewhere(await commitOf({ ...files, 'a.js': 'theirs', 'd.js': 'x' }), null);
  expect(one.names).toEqual([s.guest.id]);
  const undone = await commitOf(lock({ [glow]: { id: 'glow', tree: s.v1.tree } }), [one.next.commit]);
  expect((await pushed(s.member, s.other, one.next.commit, undone)).status).toBe(200);
  expect((await elsewhere(await commitOf({ ...files, 'a.js': 'theirs, edited', 'd.js': 'y' }), undone)).names).toEqual(both);

  // One of them closes their account: someone else's change is still in it.
  const readers = [s.guest.id, second.id];
  expect((await accept(s.member, s.film, glow, c.tree, readers)).body.held).toMatchObject([{ tree: c.tree, guests: [] }]);
  for (const who of [s.guest, second]) expect((await who.ask('GET', '/v2/notices')).body.items.filter((n: any) => n.kind === 'guest_change_accepted')).toHaveLength(1);
  const [said] = (await s.owner.ask('GET', `/v2/workspaces/${s.workspace}/activity`)).body.items.filter((n: any) => n.action === 'guest_change_accepted');
  expect(said.detail.guests.map((n: any) => n.id).sort()).toEqual(both);
  await data.db.execute(sql`delete from "user" where id = ${second.id}`);
  expect((await refs(s.owner, s.other)).held[0].guests.map(({ user }: any) => user?.id ?? null).sort()).toEqual([s.guest.id, null].sort());
}));

test('what is made from a blocked version is blocked with it, until an owner clears it', () => withData(async (data) => {
  const s = await shared(data), at = (tree: string) => `/v2/workspaces/${s.workspace}/blocked/${glow}/${tree}`, files = source('glow', 'one');
  const block = (tree: string) => s.owner.ask('PUT', at(tree)), clear = (tree: string, who = s.owner) => who.signed('unblock_extension', { workspaceId: s.workspace, id: glow, tree }, 'DELETE', at(tree));
  const v2 = await lineOf({ ...files, 'bad.js': 'bad' }, [s.v1.commit]), film2 = await commitOf({ a: '2', ...lock({ [glow]: { id: 'glow', tree: v2.tree } }) }, [s.film1.commit]);
  expect((await pushed(s.member, s.film, s.film1.commit, film2, { also: v2.objects, extensions: [line(glow, 'glow', s.v1.commit, v2.commit)] })).status).toBe(200);
  expect((await block(v2.tree)).status).toBe(204);
  const direct = { id: glow, tree: v2.tree, derived: false }, derived = (tree: string) => ({ id: glow, tree, derived: true }), lists = async (who = s.member) => { const { blocked, cleared } = await refs(who, s.film); return { blocked, cleared }; };
  expect(await lists()).toEqual({ blocked: [direct], cleared: [] });

  // An edit on top can be held, so that nobody's work is lost. It doesn't run, nor does the next, and no line takes one.
  const edit = await lineOf({ ...files, 'bad.js': 'bad', 'mine.js': '1' }, [v2.commit]), more = await lineOf({ ...files, 'bad.js': 'bad ', 'mine.js': '2' }, [v2.commit]);
  const held = await holding(edit.tree, v2.commit, film2), again = await holding(more.tree, v2.commit, held);
  expect((await pushed(s.member, s.film, film2.commit, held, { also: edit.objects })).body.blocked).toEqual([direct, derived(edit.tree)]);
  expect((await pushed(s.guest, s.film, held.commit, again, { also: more.objects.filter(({ sha }) => sha !== more.commit) })).body.blocked.map((one: any) => one.tree).sort()).toEqual([v2.tree, edit.tree, more.tree].sort());
  const other = await commitOf(lock({ [glow]: { id: 'glow', tree: edit.tree } })), asLine = () => pushed(s.member, s.other, null, other, { extensions: [line(glow, 'glow', v2.commit, edit.commit)] });
  expect((await asLine()).body.error).toEqual({ code: 'bad_extension', extensions: [glow] });
  // An owner lets that one go, and with it what comes from it. The blocked one stays.
  expect(code(await clear(edit.tree, s.member))).toEqual([403, 'owners_only']);
  expect((await clear(edit.tree)).status).toBe(204);
  expect(await lists()).toEqual({ blocked: [direct], cleared: [{ id: glow, tree: edit.tree }] });
  expect((await asLine()).status).toBe(200);
  // A block from after that yes is news to it.
  expect((await block(s.v1.tree)).status).toBe(204);
  expect((await lists()).cleared).toEqual([]);
  expect((await lists()).blocked.map((one: any) => one.tree).sort()).toEqual([s.v1.tree, v2.tree, edit.tree, more.tree].sort());
  expect((await clear(s.v1.tree)).status).toBe(204);
  expect((await lists()).blocked).toEqual([direct]);
}));

test('an older version comes back past a blocked one, and a fix can be cleared before it is sent', () => withData(async (data) => {
  const s = await shared(data), at = (tree: string) => `/v2/workspaces/${s.workspace}/blocked/${glow}/${tree}`, files = source('glow', 'one');
  const v2 = await lineOf({ ...files, 'bad.js': 'bad' }, [s.v1.commit]), fix = await lineOf({ ...files, 'bad.js': 'good' }, [v2.commit]);
  let last: Made | null = null;
  const push = async (from: Made, to: Made) => { const next: Made = await commitOf({ [to.commit]: 'x', ...lock({ [glow]: { id: 'glow', tree: to.tree } }) }, last ? [last.commit] : []), answer = await pushed(s.member, s.other, last?.commit ?? null, next, { also: to.objects, extensions: [line(glow, 'glow', from.commit, to.commit)] }); if (answer.status === 200) last = next; return answer; };
  expect((await push(s.v1, v2)).status).toBe(200);
  await s.owner.ask('PUT', at(v2.tree));
  expect(code(await push(v2, fix))).toEqual([422, 'bad_extension']);
  expect((await s.owner.signed('unblock_extension', { workspaceId: s.workspace, id: glow, tree: fix.tree }, 'DELETE', at(fix.tree))).status).toBe(204);
  expect((await refs(s.member, s.other)).cleared).toEqual([{ id: glow, tree: fix.tree }]);
  expect((await push(v2, fix)).status).toBe(200);
  // Put back as it was, and worked on from there, it has nothing of the blocked one.
  const back = await lineOf(files, [fix.commit]), on = await lineOf({ ...files, 'new.js': '1' }, [back.commit]);
  expect((await push(fix, back)).status).toBe(200);
  expect((await push(back, on)).body.blocked).toEqual([{ id: glow, tree: v2.tree, derived: false }]);
}));

test('an extension’s id is the workspace’s that made it', () => withData(async (data) => {
  const s = await shared(data), [own] = rowsOf<{ id: string }>(await data.db.execute(sql`select id from workspaces where personal_of = ${s.stranger.id}`));
  await data.db.insert(subscriptions).values({ id: 'theirs', userId: s.stranger.id, workspaceId: own!.id, stripeCustomerId: 'theirs', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: new Date(Date.now() - 1000), currentPeriodEnd: new Date(Date.now() + 86_400_000), stripeUpdatedAt: new Date() });
  const [home] = await data.db.insert(projects).values({ documentId: 'home', name: 'home', workspaceId: own!.id, createdBy: s.stranger.id }).returning();
  const mine = await commitOf(source('mine', 'held')), kept = await commitOf({ a: '2', ...lock({ [glow]: { id: 'glow', tree: s.v1.tree }, [rig]: { id: 'mine', tree: mine.tree, held: { base: null } } }) }, [s.film1.commit]);
  expect((await pushed(s.member, s.film, s.film1.commit, kept, { also: mine.objects, withhold: true })).status).toBe(200);
  // Someone who isn't in it can't start one of its ids in theirs: not one on a line, nor one only held.
  const v = await lineOf(source('other', '1'));
  for (const id of [glow, rig]) {
    expect((await pushed(s.stranger, home!.id, null, await commitOf(lock({ [id]: { id: 'other', tree: v.tree } })), { also: v.objects, extensions: [line(id, 'other', null, v.commit)] })).body.error).toEqual({ code: 'bad_extension', extensions: [id] });
    expect((await pushed(s.stranger, home!.id, null, await commitOf(lock({ [id]: { id: 'other', tree: v.tree, held: { base: null } } })), { also: v.objects })).body.error).toEqual({ code: 'bad_extension', extensions: [id] });
  }
  expect((await pushed(s.stranger, home!.id, null, await commitOf(lock({ [fire]: { id: 'other', tree: v.tree } })), { also: v.objects, extensions: [line(fire, 'other', null, v.commit)] })).status).toBe(200);
  // Nor does a guest bring one under the id it has at home.
  await data.db.insert(projectGuests).values({ projectId: s.other, userId: s.stranger.id });
  const bring = async (id: string) => pushed(s.stranger, s.other, null, await commitOf(lock({ [id]: { id: 'other', tree: v.tree, held: { base: null } } })), { also: v.objects.filter(({ sha }) => sha !== v.commit) });
  expect((await bring(fire)).body.error).toEqual({ code: 'bad_extension', extensions: [fire] });
  expect((await bring(extensionId(4))).status).toBe(200);
}));

test('an extension a guest was given in one project is for a member to say yes to in another; their own never is', () => withData(async (data) => {
  const s = await studio(data), second = await s.person('second'), one = await commitOf({ a: '1' }), v1 = await lineOf(source('rig', 'one')), v2 = await lineOf(source('rig', 'two'));
  await data.db.insert(projectGuests).values([{ projectId: s.other, userId: s.guest.id }, { projectId: s.film, userId: second.id }]);
  const holds = (text: string, held: Record<string, { extensionId: string; tree: string }>, parent?: Made) => commitOf({ a: text, ...lock(Object.fromEntries(Object.entries(held).map(([id, { extensionId, tree }]) => [id, { id: extensionId, tree, held: { base: null } }]))) }, parent && [parent.commit]);
  const theirs = { [rig]: { extensionId: 'rig', tree: v1.tree } }, there = await holds('1', theirs);
  expect((await pushed(s.member, s.other, null, there, { also: v1.objects, withhold: true })).status).toBe(200);
  await pushed(s.owner, s.film, null, one);
  const named = await holds('2', theirs, one), next = await holds('3', { [rig]: { extensionId: 'rig', tree: v2.tree } }, named);
  expect((await pushed(s.guest, s.film, one.commit, named, { also: v1.objects })).status).toBe(200);
  expect((await refs(second, s.film)).project).toMatchObject({ commit: one.commit, waiting: true });
  expect(code(await pushed(s.member, s.film, named.commit, next, { also: v2.objects }))).toEqual([409, 'needs_yes']);
  expect((await pushed(s.member, s.film, named.commit, next, { also: v2.objects, withhold: true })).status).toBe(200);
  expect(await reads(second, s.film, v2.tree)).toBe(false);

  // What they made themselves asks nobody, here or in the next project they bring it to, until someone else's work is in it.
  const m1 = await commitOf(source('mine', 'one')), m2 = await commitOf(source('mine', 'two')), m3 = await commitOf(source('mine', 'three')), f1 = await commitOf(source('fire', 'one')), f2 = await commitOf(source('fire', 'two')), s1 = await commitOf(source('spark', 'one')), spark = extensionId(4), sparks = { extensionId: 'spark', tree: s1.tree }, mine = { extensionId: 'mine', tree: m1.tree }, fires = { extensionId: 'fire', tree: f1.tree };
  const first = await holds('2', { ...theirs, [glow]: mine }, there), again = await holds('3', { ...theirs, [glow]: { ...mine, tree: m2.tree }, [fire]: fires, [spark]: sparks }, first), third = await s.person('third');
  await data.db.insert(projectGuests).values({ projectId: s.other, userId: third.id });
  await expose(s.owner, s.other, [s.guest.id, third.id], [{ id: rig, tree: v1.tree }]);
  expect((await pushed(s.guest, s.other, there.commit, first, { also: m1.objects })).status).toBe(200);
  expect(await reads(third, s.other, m1.tree)).toBe(true);
  expect((await pushed(s.guest, s.other, first.commit, again, { also: [...m2.objects, ...f1.objects, ...s1.objects] })).status).toBe(200);
  const [project] = await data.db.insert(projects).values({ workspaceId: s.workspace, documentId: 'last', name: 'last' }).returning(), last = project!.id, start = await commitOf({ a: '1' });
  await data.db.insert(projectGuests).values([{ projectId: last, userId: s.guest.id }, { projectId: last, userId: third.id }]);
  await pushed(s.owner, last, null, start);
  const brought = await holds('2', { [glow]: mine }, start), edited = await holds('3', { [glow]: { ...mine, tree: m3.tree } }, brought);
  expect((await pushed(s.guest, last, start.commit, brought, { also: m1.objects })).status).toBe(200);
  expect((await pushed(s.member, last, brought.commit, edited, { also: m3.objects })).status).toBe(200);
  expect(await reads(third, last, m3.tree)).toBe(true);
  const after = await holds('4', { ...theirs, [glow]: { ...mine, tree: m2.tree }, [fire]: { ...fires, tree: f2.tree } }, again);
  expect((await pushed(s.member, s.other, again.commit, after, { also: f2.objects })).status).toBe(200);
  const both = await holds('4', { [glow]: { ...mine, tree: m3.tree }, [fire]: fires }, edited);
  expect((await pushed(s.guest, last, edited.commit, both, { also: f1.objects })).status).toBe(200);
  expect((await s.owner.ask('GET', `/v2/projects/${last}/exposure`)).body).toMatchObject({ open: [{ id: glow }], extensions: [{ id: fire }] });
  // Nor does a guest bring what another one made.
  const all = await holds('5', { [glow]: { ...mine, tree: m3.tree }, [fire]: fires, [spark]: sparks }, both);
  await expose(s.owner, last, [s.guest.id, third.id].sort(), [{ id: fire, tree: f1.tree }]);
  expect((await pushed(third, last, both.commit, all, { also: s1.objects })).status).toBe(200);
  expect((await s.owner.ask('GET', `/v2/projects/${last}/exposure`)).body.extensions).toMatchObject([{ id: spark }]);
}));

test('restoring a project picks up library changes made while it was deleted', () => withData(async (data) => {
  const s = await shared(data), path = `/v2/projects/${s.film}`;
  expect((await s.owner.ask('DELETE', path)).status).toBe(204);
  const next = await lineOf(source('glow', 'two'), [s.v1.commit]);
  const other = await commitOf(lock({ [glow]: { id: 'glow', tree: next.tree } }));
  expect((await pushed(s.owner, s.other, null, other, { also: next.objects, extensions: [line(glow, 'glow', s.v1.commit, next.commit)] })).status).toBe(200);
  expect((await s.owner.ask('POST', `${path}/restore`)).status).toBe(200);
  for (const who of [s.member, s.guest]) {
    expect((await refs(who, s.film)).extensions).toMatchObject([{ commit: next.commit, waiting: false }]);
    expect(await reads(who, s.film, next.tree)).toBe(true);
  }
}));

test('a clip uploaded before a move and pushed after it survives cleanup of an older copy', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha256 = await sha256Hex(clip);
  const [team] = await data.db.insert(workspaces).values({ name: 'Second studio' }).returning();
  await data.db.insert(workspaceMembers).values({ workspaceId: team!.id, userId: s.owner.id, role: 'owner' });
  await data.db.insert(subscriptions).values({ id: 'second', userId: s.owner.id, workspaceId: team!.id, stripeCustomerId: 'second', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: new Date(), currentPeriodEnd: new Date(Date.now() + 86400000), stripeUpdatedAt: new Date() });
  const move = async (workspaceId: string) => expect((await s.owner.ask('POST', `/v2/projects/${s.film}/move`, { workspaceId })).status).toBe(200);
  const send = async (project: string) => expect((await s.owner.ask('POST', `/v2/projects/${project}/media`, await mediaForm([clip]))).body.stored).toEqual([sha256]);
  await move(team!.id);
  const film = await commitOf({ 'assets/a.json': JSON.stringify({ kind: 'asset', id: 'a', sha256 }) });
  await send(s.other);
  expect((await pushed(s.owner, s.other, null, film)).status).toBe(200);
  expect((await s.owner.ask('POST', `/v2/projects/${s.other}/finish`)).body.removed).toEqual([sha256]);
  await send(s.film);
  await move(s.workspace);
  expect((await pushed(s.owner, s.film, null, film)).status).toBe(200);
  await data.db.execute(sql`update workspace_media set removed_at = removed_at - interval '31 days', leased_until = leased_until - interval '31 days'`);
  await data.db.execute(sql`update media_blobs set last_seen_at = last_seen_at - interval '31 days'`);
  await sweepStorage(data, s.env.MEDIA);
  const [file] = (await s.member.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha256] })).body.media;
  const response = await s.member.request('GET', file.url);
  expect(response.status).toBe(200);
  expect(await response.text()).toBe('clip');
}));
